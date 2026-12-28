//! Single-shot, explicitly opted-in ComfyUI live GPU HTTP/1.1 adapter over pure
//! `std::net::TcpStream`, supporting multipart `/upload/image`, server-assigned `prompt_id`
//! tracking, resumable polling, and targeted `/queue` + `/interrupt` cancellation.

use crate::comfyui_guards::{
    check_workspace_catalog_and_cluster, validate_approved_live_endpoint,
    validate_downloaded_media, validate_no_forbidden_episode, validate_no_reserved_gpu,
    validate_payload_no_forbidden_episode, ExpectedMediaKind, LiveGpuTimeouts,
    VerifiedMediaOutput,
};
use crate::comfyui_http::{
    build_multipart_upload_body, check_cancel, fetch_queue_raw,
    http_request_cancellable_classified, http_request_cancellable_with_ct, parse_queue_info,
    parse_single_history_entry, post_queue_delete, post_targeted_interrupt,
    sanitize_upload_filename, select_output_file, sleep_cancellable, HttpRequestError,
};
use crate::http::{percent_encode, ComfyOutputFile, HistoryEntry, HistoryStatus, ParsedUrl};
use crate::{JobError, JobResult};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::BTreeSet;
use std::fmt;
use std::fs;
use std::net::{IpAddr, Ipv4Addr, SocketAddr};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};
use vcue_model::{ComputeClusterConfig, GpuRole};

/// Request payload for a single live ComfyUI execution via [`LiveComfyAdapter::execute_single`].
#[derive(Debug, Clone)]
pub struct LiveComfySubmitRequest {
    pub endpoint_url: String,
    pub approved_endpoint: String,
    pub allow_live_gpu: bool,
    pub explicit_user_confirmed: bool,
    pub target_node_id: String,
    pub target_gpu_index: u32,
    pub target_gpu_role: GpuRole,
    pub episode_or_chapter_id: String,
    pub project_title: String,
    pub workspace_path: PathBuf,
    pub guidance_path: Option<PathBuf>,
    pub extra_paths: Vec<PathBuf>,
    pub extra_tags: Vec<String>,
    pub prompt_id: String,
    pub workflow: Value,
    pub expected_media: ExpectedMediaKind,
    pub timeouts: LiveGpuTimeouts,
}

/// Successful output from a single live ComfyUI submission.
#[derive(Debug, Clone)]
pub struct LiveComfyOutput {
    pub prompt_id: String,
    pub remote_file: ComfyOutputFile,
    pub bytes: Vec<u8>,
    pub verified: VerifiedMediaOutput,
    pub elapsed_seconds: Option<f64>,
}

/// Metadata returned by `POST /upload/image`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct UploadedComfyFile {
    pub name: String,
    pub subfolder: String,
    pub file_type: String,
}

/// Parsed `/queue` status returned by ComfyUI.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct LiveQueueInfo {
    pub has_queue_fields: bool,
    pub running: BTreeSet<String>,
    pub pending: BTreeSet<String>,
}

impl LiveQueueInfo {
    pub fn is_running(&self, prompt_id: &str) -> bool {
        self.running.contains(prompt_id)
    }

    pub fn is_pending(&self, prompt_id: &str) -> bool {
        self.pending.contains(prompt_id)
    }

    pub fn contains(&self, prompt_id: &str) -> bool {
        self.is_running(prompt_id) || self.is_pending(prompt_id)
    }
}

/// Result of a targeted cancellation attempt against ComfyUI `/queue` and `/interrupt`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum LiveCancelOutcome {
    DeletedFromPending,
    InterruptedRunning,
    NotInQueue,
}

/// Classified error from `POST /prompt` so callers ONLY delete `work/live_gpu_active.json`
/// on explicit HTTP 4xx rejection, pre-send refusal, or pre-send TCP connect failure, NEVER on
/// uncertain post-send outcomes.
#[derive(Debug)]
pub enum LivePromptSubmitError {
    /// Refused by pre-flight guards BEFORE sending any HTTP request bytes.
    RefusedBeforeSend(JobError),
    /// TCP connection failed BEFORE sending any HTTP request bytes (e.g., server offline / refused).
    ConnectFailed(String),
    /// Server explicitly rejected `POST /prompt` with HTTP 4xx (`400..=499`).
    ClientRejected { status: u16, message: String },
    /// User cancelled while waiting for `POST /prompt` reply; server may have queued it.
    CancelledInFlight(String),
    /// Uncertain failure (HTTP 5xx, write/read timeout, disconnect, I/O error, bad JSON reply):
    /// server may have queued the job -> MUST keep `work/live_gpu_active.json`.
    Uncertain(JobError),
}

impl fmt::Display for LivePromptSubmitError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::RefusedBeforeSend(e) | Self::Uncertain(e) => write!(f, "{e}"),
            Self::ConnectFailed(message)
            | Self::ClientRejected { message, .. }
            | Self::CancelledInFlight(message) => {
                write!(f, "{message}")
            }
        }
    }
}

/// Classified error from polling `GET /history/{id}` and downloading `GET /view`.
#[derive(Debug)]
pub enum LivePollError {
    /// Server `/history` explicitly reported an execution error.
    ExecutionError(String),
    /// User cancelled during poll/download; `confirmed_cleared` is true ONLY when server
    /// confirmed the job is no longer running or pending (or had already finished).
    Cancelled {
        message: String,
        confirmed_cleared: bool,
    },
    /// Server confirmed completion in `/history`, but output was absent or failed verification.
    OutputInvalid(String),
    /// Uncertain failure (poll timeout, persistent 5xx, transport/I/O error):
    /// MUST keep `work/live_gpu_active.json`.
    Uncertain(String),
}

impl fmt::Display for LivePollError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::ExecutionError(m)
            | Self::Cancelled { message: m, .. }
            | Self::OutputInvalid(m)
            | Self::Uncertain(m) => write!(f, "{m}"),
        }
    }
}

/// Pure-std single-shot ComfyUI HTTP/1.1 adapter with strict pre-flight safety guards,
/// zero automatic retries, multipart `/upload/image`, server-assigned `prompt_id` tracking,
/// and targeted cancellation.
pub struct LiveComfyAdapter;

impl LiveComfyAdapter {
    /// Pre-flight check enforced before opening any socket.
    pub fn validate_request(req: &LiveComfySubmitRequest) -> JobResult<ParsedUrl> {
        if !req.allow_live_gpu {
            return Err(JobError::ServerRefused(
                "live GPU submission refused: allow_live_gpu=false".to_string(),
            ));
        }
        if !req.explicit_user_confirmed {
            return Err(JobError::ServerRefused(
                "live GPU submission refused: explicit single-click user confirmation required"
                    .to_string(),
            ));
        }
        let gpu_key = ComputeClusterConfig::gpu_key(&req.target_node_id, req.target_gpu_index);
        validate_no_reserved_gpu(
            &req.target_node_id,
            req.target_gpu_index,
            &gpu_key,
            req.target_gpu_role,
        )?;
        let mut paths: Vec<&Path> = vec![req.workspace_path.as_path()];
        if let Some(ref gp) = req.guidance_path {
            paths.push(gp.as_path());
        }
        for p in &req.extra_paths {
            paths.push(p.as_path());
        }
        let mut tags: Vec<&str> = vec![req.prompt_id.as_str()];
        for t in &req.extra_tags {
            tags.push(t.as_str());
        }
        validate_no_forbidden_episode(
            &req.episode_or_chapter_id,
            &req.project_title,
            &paths,
            &tags,
        )?;
        check_workspace_catalog_and_cluster(
            &req.workspace_path,
            &req.target_node_id,
            req.target_gpu_index,
        )?;
        let parsed = validate_approved_live_endpoint(&req.endpoint_url, &req.approved_endpoint)?;
        if req.prompt_id.trim().is_empty() || !req.workflow.is_object() {
            return Err(JobError::Task(
                "prompt_id must be non-empty and workflow must be an object".to_string(),
            ));
        }
        Ok(parsed)
    }

    /// Uploads a local file via pure-std `multipart/form-data` `POST /upload/image`
    /// (`overwrite=true`, `type=input`, `image` file field).
    pub fn upload_image(
        endpoint_url: &str,
        approved_endpoint: &str,
        file_path: &Path,
        target_filename: &str,
        content_type: &str,
        timeouts: LiveGpuTimeouts,
        cancel: &AtomicBool,
    ) -> JobResult<UploadedComfyFile> {
        check_cancel(cancel)?;
        validate_no_forbidden_episode("", "", &[file_path], &[target_filename])?;
        let parsed = validate_approved_live_endpoint(endpoint_url, approved_endpoint)?;
        let file_bytes = fs::read(file_path).map_err(|source| JobError::Io {
            path: file_path.display().to_string(),
            source,
        })?;
        if file_bytes.is_empty() {
            return Err(JobError::OutputVerification(format!(
                "refusing to upload empty file '{}'",
                file_path.display()
            )));
        }
        let safe_name = sanitize_upload_filename(target_filename);
        let boundary = "----vcueComfyMultipartBoundary9f8e7d6c";
        let body = build_multipart_upload_body(boundary, &safe_name, content_type, &file_bytes);
        let ct = format!("multipart/form-data; boundary={boundary}");
        let sock_addr = SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), parsed.port);
        let (status, resp_body) = http_request_cancellable_with_ct(
            sock_addr,
            &parsed,
            "POST",
            "/upload/image",
            Some((&ct, &body)),
            timeouts,
            cancel,
        )?;
        if status != 200 && status != 201 {
            return Err(JobError::Http(format!(
                "POST /upload/image failed with HTTP {status}"
            )));
        }
        let val: Value = serde_json::from_slice(&resp_body)
            .map_err(|e| JobError::Http(format!("POST /upload/image invalid JSON: {e}")))?;
        let name = val
            .get("name")
            .and_then(|v| v.as_str())
            .filter(|s| !s.trim().is_empty())
            .unwrap_or(&safe_name)
            .to_string();
        let subfolder = val
            .get("subfolder")
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .to_string();
        let file_type = val
            .get("type")
            .and_then(|v| v.as_str())
            .unwrap_or("input")
            .to_string();
        Ok(UploadedComfyFile {
            name,
            subfolder,
            file_type,
        })
    }

    /// Submits strictly ONE workflow via `POST /prompt` with explicit error classification
    /// distinguishing pre-send refusals, explicit HTTP 4xx rejections, in-flight cancellation,
    /// and uncertain failures (5xx / timeout / I/O).
    pub fn submit_prompt_classified(
        req: &LiveComfySubmitRequest,
        cancel: &AtomicBool,
    ) -> Result<String, LivePromptSubmitError> {
        check_cancel(cancel).map_err(LivePromptSubmitError::RefusedBeforeSend)?;
        let parsed =
            Self::validate_request(req).map_err(LivePromptSubmitError::RefusedBeforeSend)?;
        let payload = json!({
            "prompt": req.workflow,
            "prompt_id": req.prompt_id,
            "client_id": "vcue_live_gpu"
        });
        let post_str = serde_json::to_string(&payload)
            .map_err(|e| LivePromptSubmitError::RefusedBeforeSend(JobError::Json(e)))?;
        validate_payload_no_forbidden_episode(&post_str)
            .map_err(LivePromptSubmitError::RefusedBeforeSend)?;

        let sock_addr = SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), parsed.port);
        let (status, resp_body) = match http_request_cancellable_classified(
            sock_addr,
            &parsed,
            "POST",
            "/prompt",
            Some(("application/json", post_str.as_bytes())),
            req.timeouts,
            cancel,
        ) {
            Ok(v) => v,
            Err(HttpRequestError::ConnectFailed(e)) => {
                if cancel.load(Ordering::SeqCst) {
                    return Err(LivePromptSubmitError::RefusedBeforeSend(e));
                }
                return Err(LivePromptSubmitError::ConnectFailed(e.to_string()));
            }
            Err(HttpRequestError::AfterSend(e)) => {
                if cancel.load(Ordering::SeqCst) {
                    return Err(LivePromptSubmitError::CancelledInFlight(e.to_string()));
                }
                return Err(LivePromptSubmitError::Uncertain(e));
            }
        };
        if (400..=499).contains(&status) {
            let detail = String::from_utf8_lossy(&resp_body);
            let snippet: String = detail.chars().take(240).collect();
            return Err(LivePromptSubmitError::ClientRejected {
                status,
                message: format!("POST /prompt failed with HTTP {status}: {snippet}"),
            });
        }
        if status != 200 && status != 201 {
            let detail = String::from_utf8_lossy(&resp_body);
            let snippet: String = detail.chars().take(240).collect();
            return Err(LivePromptSubmitError::Uncertain(JobError::Http(format!(
                "POST /prompt failed with HTTP {status}: {snippet}"
            ))));
        }
        let post_val: Value = serde_json::from_slice(&resp_body).map_err(|e| {
            LivePromptSubmitError::Uncertain(JobError::Http(format!(
                "POST /prompt invalid JSON: {e}"
            )))
        })?;
        let server_id = post_val
            .get("prompt_id")
            .and_then(|v| v.as_str())
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or(&req.prompt_id)
            .to_string();
        Ok(server_id)
    }

    /// Submits strictly ONE workflow via `POST /prompt` after re-scanning the final serialized
    /// JSON payload for forbidden `gen_08` references. Returns the server-assigned `prompt_id`.
    pub fn submit_prompt(req: &LiveComfySubmitRequest, cancel: &AtomicBool) -> JobResult<String> {
        Self::submit_prompt_classified(req, cancel).map_err(|e| match e {
            LivePromptSubmitError::RefusedBeforeSend(err)
            | LivePromptSubmitError::Uncertain(err) => err,
            LivePromptSubmitError::ConnectFailed(message)
            | LivePromptSubmitError::ClientRejected { message, .. }
            | LivePromptSubmitError::CancelledInFlight(message) => JobError::Http(message),
        })
    }

    /// Queries `GET /queue` on the approved loopback endpoint.
    pub fn get_queue(
        endpoint_url: &str,
        approved_endpoint: &str,
        timeouts: LiveGpuTimeouts,
        cancel: &AtomicBool,
    ) -> JobResult<LiveQueueInfo> {
        let parsed = validate_approved_live_endpoint(endpoint_url, approved_endpoint)?;
        let sock_addr = SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), parsed.port);
        let (status, body) = http_request_cancellable_with_ct(
            sock_addr,
            &parsed,
            "GET",
            "/queue",
            None,
            timeouts,
            cancel,
        )?;
        if status != 200 {
            return Err(JobError::Http(format!("GET /queue failed with HTTP {status}")));
        }
        parse_queue_info(&body)
    }

    /// Queries `GET /history/{prompt_id}` once.
    pub fn get_history_once(
        endpoint_url: &str,
        approved_endpoint: &str,
        prompt_id: &str,
        timeouts: LiveGpuTimeouts,
        cancel: &AtomicBool,
    ) -> JobResult<Option<HistoryEntry>> {
        let parsed = validate_approved_live_endpoint(endpoint_url, approved_endpoint)?;
        let sock_addr = SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), parsed.port);
        let history_path = format!("/history/{}", percent_encode(prompt_id));
        let (status, body) = http_request_cancellable_with_ct(
            sock_addr,
            &parsed,
            "GET",
            &history_path,
            None,
            timeouts,
            cancel,
        )?;
        if status == 404 {
            return Ok(None);
        }
        if status != 200 {
            return Err(JobError::Http(format!(
                "GET {history_path} failed with HTTP {status}"
            )));
        }
        parse_single_history_entry(prompt_id, &body)
    }

    /// Targeted cancellation:
    /// - Checks `GET /queue`.
    /// - If `prompt_id` is in `queue_pending`: calls `POST /queue` with `{"delete": [prompt_id]}`.
    /// - ONLY if `prompt_id` is in `queue_running`: calls `POST /interrupt` with
    ///   `{"prompt_id": prompt_id}` so ComfyUI ONLY interrupts our exact prompt_id and NEVER
    ///   kills another user's job even under a TOCTOU race!
    pub fn cancel_prompt_targeted(
        endpoint_url: &str,
        approved_endpoint: &str,
        prompt_id: &str,
        timeouts: LiveGpuTimeouts,
    ) -> JobResult<LiveCancelOutcome> {
        let (outcome, _) = Self::cancel_prompt_and_verify_cleared(
            endpoint_url,
            approved_endpoint,
            prompt_id,
            timeouts,
        )?;
        Ok(outcome)
    }

    /// Targeted cancellation followed by a confirmation `GET /queue` check.
    /// Returns `(outcome, confirmed_gone)` where `confirmed_gone` is `true` ONLY when the server
    /// confirms `prompt_id` is no longer in `queue_running` or `queue_pending`.
    pub fn cancel_prompt_and_verify_cleared(
        endpoint_url: &str,
        approved_endpoint: &str,
        prompt_id: &str,
        timeouts: LiveGpuTimeouts,
    ) -> JobResult<(LiveCancelOutcome, bool)> {
        let parsed = validate_approved_live_endpoint(endpoint_url, approved_endpoint)?;
        let sock_addr = SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), parsed.port);
        let never_cancel = AtomicBool::new(false);
        let mut cancel_to = timeouts;
        cancel_to.connect_timeout = cancel_to.connect_timeout.min(Duration::from_secs(3));
        cancel_to.read_timeout = cancel_to.read_timeout.min(Duration::from_secs(5));

        let info = fetch_queue_raw(sock_addr, &parsed, cancel_to, &never_cancel)?;
        if !info.has_queue_fields {
            return Ok((LiveCancelOutcome::NotInQueue, false));
        }
        if info.is_pending(prompt_id) {
            post_queue_delete(sock_addr, &parsed, prompt_id, cancel_to, &never_cancel)?;
            let confirmed = fetch_queue_raw(sock_addr, &parsed, cancel_to, &never_cancel)
                .map(|after| after.has_queue_fields && !after.contains(prompt_id))
                .unwrap_or(false);
            return Ok((LiveCancelOutcome::DeletedFromPending, confirmed));
        }
        if info.is_running(prompt_id) {
            post_targeted_interrupt(sock_addr, &parsed, prompt_id, cancel_to, &never_cancel)?;
            let confirmed = fetch_queue_raw(sock_addr, &parsed, cancel_to, &never_cancel)
                .map(|after| after.has_queue_fields && !after.contains(prompt_id))
                .unwrap_or(false);
            return Ok((LiveCancelOutcome::InterruptedRunning, confirmed));
        }
        Ok((LiveCancelOutcome::NotInQueue, true))
    }

    /// Targeted cancellation specifically for cancellation while `POST /prompt` was still awaiting
    /// its reply (`f6`). If `GET /queue` shows our pre-generated `prompt_id`, cancels and verifies
    /// removal; if not yet visible in `/queue`, still sends targeted `/queue` delete +
    /// `/interrupt {"prompt_id": ...}` and returns `confirmed_gone = false` so callers preserve
    /// `work/live_gpu_active.json` until server state is certain.
    pub fn cancel_prompt_after_inflight_post(
        endpoint_url: &str,
        approved_endpoint: &str,
        prompt_id: &str,
        timeouts: LiveGpuTimeouts,
    ) -> JobResult<(LiveCancelOutcome, bool)> {
        let parsed = validate_approved_live_endpoint(endpoint_url, approved_endpoint)?;
        let sock_addr = SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), parsed.port);
        let never_cancel = AtomicBool::new(false);
        let mut cancel_to = timeouts;
        cancel_to.connect_timeout = cancel_to.connect_timeout.min(Duration::from_secs(3));
        cancel_to.read_timeout = cancel_to.read_timeout.min(Duration::from_secs(5));

        if let Ok(info) = fetch_queue_raw(sock_addr, &parsed, cancel_to, &never_cancel) {
            if info.has_queue_fields && info.is_pending(prompt_id) {
                post_queue_delete(sock_addr, &parsed, prompt_id, cancel_to, &never_cancel)?;
                let confirmed = fetch_queue_raw(sock_addr, &parsed, cancel_to, &never_cancel)
                    .map(|after| after.has_queue_fields && !after.contains(prompt_id))
                    .unwrap_or(false);
                return Ok((LiveCancelOutcome::DeletedFromPending, confirmed));
            }
            if info.has_queue_fields && info.is_running(prompt_id) {
                post_targeted_interrupt(sock_addr, &parsed, prompt_id, cancel_to, &never_cancel)?;
                let confirmed = fetch_queue_raw(sock_addr, &parsed, cancel_to, &never_cancel)
                    .map(|after| after.has_queue_fields && !after.contains(prompt_id))
                    .unwrap_or(false);
                return Ok((LiveCancelOutcome::InterruptedRunning, confirmed));
            }
        }
        // Job not yet confirmed in /queue while POST /prompt was in flight: send strictly targeted
        // delete + targeted interrupt with our exact prompt_id, and report confirmed_gone=false!
        let _ = post_queue_delete(sock_addr, &parsed, prompt_id, cancel_to, &never_cancel);
        let _ = post_targeted_interrupt(sock_addr, &parsed, prompt_id, cancel_to, &never_cancel);
        Ok((LiveCancelOutcome::NotInQueue, false))
    }

    /// Polls `GET /history/{prompt_id}` until completion, then downloads and validates media,
    /// returning classified [`LivePollError`] so callers NEVER delete `work/live_gpu_active.json`
    /// on transient 5xx, transport errors, timeouts, or unconfirmed cancellations.
    pub fn poll_and_download_classified(
        endpoint_url: &str,
        approved_endpoint: &str,
        prompt_id: &str,
        expected_media: ExpectedMediaKind,
        timeouts: LiveGpuTimeouts,
        cancel: &AtomicBool,
    ) -> Result<LiveComfyOutput, LivePollError> {
        let parsed = validate_approved_live_endpoint(endpoint_url, approved_endpoint)
            .map_err(|e| LivePollError::Uncertain(e.to_string()))?;
        let sock_addr = SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), parsed.port);
        let deadline = Instant::now() + timeouts.max_wait;
        let history_path = format!("/history/{}", percent_encode(prompt_id));
        let mut last_transient_err: Option<String> = None;

        let entry = loop {
            if cancel.load(Ordering::SeqCst) {
                let confirmed = Self::cancel_prompt_and_verify_cleared(
                    endpoint_url,
                    approved_endpoint,
                    prompt_id,
                    timeouts,
                )
                .map(|(_, ok)| ok)
                .unwrap_or(false);
                return Err(LivePollError::Cancelled {
                    message: "live GPU request cancelled by user".to_string(),
                    confirmed_cleared: confirmed,
                });
            }
            if Instant::now() >= deadline {
                let extra = last_transient_err
                    .as_deref()
                    .map(|e| format!(" (last poll error: {e})"))
                    .unwrap_or_default();
                return Err(LivePollError::Uncertain(format!(
                    "live GPU poll timeout after {:?} waiting for '{}'{}",
                    timeouts.max_wait, prompt_id, extra
                )));
            }
            let rem = deadline.saturating_duration_since(Instant::now());
            let mut poll_to = timeouts;
            poll_to.read_timeout = poll_to.read_timeout.min(rem);
            poll_to.connect_timeout = poll_to.connect_timeout.min(rem);
            let res = http_request_cancellable_with_ct(
                sock_addr,
                &parsed,
                "GET",
                &history_path,
                None,
                poll_to,
                cancel,
            );
            match res {
                Err(e) if cancel.load(Ordering::SeqCst) => {
                    let confirmed = Self::cancel_prompt_and_verify_cleared(
                        endpoint_url,
                        approved_endpoint,
                        prompt_id,
                        timeouts,
                    )
                    .map(|(_, ok)| ok)
                    .unwrap_or(false);
                    return Err(LivePollError::Cancelled {
                        message: e.to_string(),
                        confirmed_cleared: confirmed,
                    });
                }
                Err(e) => {
                    // Transient transport/read timeout on GET /history -> retry within max_wait
                    last_transient_err = Some(e.to_string());
                }
                Ok((404, _)) => {}
                Ok((h_status, _)) if h_status >= 500 => {
                    // Transient HTTP 5xx on GET /history -> retry within max_wait, NEVER clear active!
                    last_transient_err =
                        Some(format!("GET {history_path} failed with HTTP {h_status}"));
                }
                Ok((h_status, _)) if h_status != 200 => {
                    return Err(LivePollError::Uncertain(format!(
                        "GET {history_path} failed with HTTP {h_status}"
                    )));
                }
                Ok((_, h_body)) => match parse_single_history_entry(prompt_id, &h_body) {
                    Ok(Some(found)) => match &found.status {
                        HistoryStatus::Pending => {}
                        HistoryStatus::Error(msg) => {
                            return Err(LivePollError::ExecutionError(format!(
                                "ComfyUI execution error: {msg}"
                            )));
                        }
                        HistoryStatus::Success => break found,
                    },
                    Ok(None) => {}
                    Err(e) => {
                        last_transient_err = Some(e.to_string());
                    }
                },
            }
            if let Err(e) = sleep_cancellable(timeouts.poll_interval, deadline, cancel) {
                if cancel.load(Ordering::SeqCst) {
                    let confirmed = Self::cancel_prompt_and_verify_cleared(
                        endpoint_url,
                        approved_endpoint,
                        prompt_id,
                        timeouts,
                    )
                    .map(|(_, ok)| ok)
                    .unwrap_or(false);
                    return Err(LivePollError::Cancelled {
                        message: e.to_string(),
                        confirmed_cleared: confirmed,
                    });
                }
                return Err(LivePollError::Uncertain(e.to_string()));
            }
        };

        let remote_file = select_output_file(&entry.outputs, expected_media).ok_or_else(|| {
            LivePollError::OutputInvalid(format!(
                "ComfyUI reported success for '{}' with no output files",
                prompt_id
            ))
        })?;
        let view_path = format!(
            "/view?filename={}&subfolder={}&type={}",
            percent_encode(&remote_file.filename),
            percent_encode(&remote_file.subfolder),
            percent_encode(&remote_file.output_type)
        );
        let (v_status, bytes) = match http_request_cancellable_with_ct(
            sock_addr, &parsed, "GET", &view_path, None, timeouts, cancel,
        ) {
            Ok(v) => v,
            Err(e) if cancel.load(Ordering::SeqCst) => {
                return Err(LivePollError::Cancelled {
                    message: e.to_string(),
                    confirmed_cleared: true,
                });
            }
            Err(e) => return Err(LivePollError::Uncertain(e.to_string())),
        };
        if v_status != 200 {
            return Err(LivePollError::Uncertain(format!(
                "GET {view_path} failed with HTTP {v_status}"
            )));
        }
        if cancel.load(Ordering::SeqCst) {
            return Err(LivePollError::Cancelled {
                message: "live GPU request cancelled by user".to_string(),
                confirmed_cleared: true,
            });
        }
        let verified = validate_downloaded_media(&bytes, expected_media)
            .map_err(|e| LivePollError::OutputInvalid(e.to_string()))?;
        Ok(LiveComfyOutput {
            prompt_id: prompt_id.to_string(),
            remote_file,
            bytes,
            verified,
            elapsed_seconds: entry.elapsed_seconds,
        })
    }

    /// Polls `GET /history/{prompt_id}` until completion, then downloads and validates media.
    /// On user cancellation, automatically performs targeted server cancellation via `/queue` or `/interrupt`.
    pub fn poll_and_download(
        endpoint_url: &str,
        approved_endpoint: &str,
        prompt_id: &str,
        expected_media: ExpectedMediaKind,
        timeouts: LiveGpuTimeouts,
        cancel: &AtomicBool,
    ) -> JobResult<LiveComfyOutput> {
        Self::poll_and_download_classified(
            endpoint_url,
            approved_endpoint,
            prompt_id,
            expected_media,
            timeouts,
            cancel,
        )
        .map_err(|e| match e {
            LivePollError::OutputInvalid(m) => JobError::OutputVerification(m),
            other => JobError::Http(other.to_string()),
        })
    }

    /// Executes strictly ONE ComfyUI prompt submission (`POST /prompt` -> poll
    /// `GET /history/{server_prompt_id}` -> download `GET /view?...` -> verify media bytes).
    /// Never retries automatically and refuses unapproved/forbidden targets before socket open.
    pub fn execute_single(
        req: &LiveComfySubmitRequest,
        cancel: &AtomicBool,
    ) -> JobResult<LiveComfyOutput> {
        let server_prompt_id = Self::submit_prompt(req, cancel)?;
        Self::poll_and_download(
            &req.endpoint_url,
            &req.approved_endpoint,
            &server_prompt_id,
            req.expected_media,
            req.timeouts,
            cancel,
        )
    }
}
