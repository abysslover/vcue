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
    build_multipart_upload_body, check_cancel, http_request_cancellable_with_ct, parse_queue_info,
    parse_single_history_entry, sanitize_upload_filename, select_output_file, sleep_cancellable,
};
use crate::http::{percent_encode, ComfyOutputFile, HistoryEntry, HistoryStatus, ParsedUrl};
use crate::{JobError, JobResult};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::BTreeSet;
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

    /// Submits strictly ONE workflow via `POST /prompt` after re-scanning the final serialized
    /// JSON payload for forbidden `gen_08` references. Returns the server-assigned `prompt_id`.
    pub fn submit_prompt(req: &LiveComfySubmitRequest, cancel: &AtomicBool) -> JobResult<String> {
        check_cancel(cancel)?;
        let parsed = Self::validate_request(req)?;
        let payload = json!({
            "prompt": req.workflow,
            "prompt_id": req.prompt_id,
            "client_id": "vcue_live_gpu"
        });
        let post_str = serde_json::to_string(&payload)?;
        validate_payload_no_forbidden_episode(&post_str)?;

        let sock_addr = SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), parsed.port);
        let (status, resp_body) = http_request_cancellable_with_ct(
            sock_addr,
            &parsed,
            "POST",
            "/prompt",
            Some(("application/json", post_str.as_bytes())),
            req.timeouts,
            cancel,
        )?;
        if status != 200 && status != 201 {
            let detail = String::from_utf8_lossy(&resp_body);
            let snippet: String = detail.chars().take(240).collect();
            return Err(JobError::Http(format!(
                "POST /prompt failed with HTTP {status}: {snippet}"
            )));
        }
        let post_val: Value = serde_json::from_slice(&resp_body)
            .map_err(|e| JobError::Http(format!("POST /prompt invalid JSON: {e}")))?;
        let server_id = post_val
            .get("prompt_id")
            .and_then(|v| v.as_str())
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or(&req.prompt_id)
            .to_string();
        Ok(server_id)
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
    /// - ONLY if `prompt_id` is in `queue_running`: calls `POST /interrupt` (NEVER interrupts another job!).
    pub fn cancel_prompt_targeted(
        endpoint_url: &str,
        approved_endpoint: &str,
        prompt_id: &str,
        timeouts: LiveGpuTimeouts,
    ) -> JobResult<LiveCancelOutcome> {
        let parsed = validate_approved_live_endpoint(endpoint_url, approved_endpoint)?;
        let sock_addr = SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), parsed.port);
        let never_cancel = AtomicBool::new(false);
        let mut cancel_to = timeouts;
        cancel_to.connect_timeout = cancel_to.connect_timeout.min(Duration::from_secs(3));
        cancel_to.read_timeout = cancel_to.read_timeout.min(Duration::from_secs(5));

        let (q_status, q_body) = http_request_cancellable_with_ct(
            sock_addr,
            &parsed,
            "GET",
            "/queue",
            None,
            cancel_to,
            &never_cancel,
        )?;
        if q_status != 200 {
            return Err(JobError::Http(format!(
                "GET /queue during cancel failed with HTTP {q_status}"
            )));
        }
        let info = parse_queue_info(&q_body)?;
        if info.is_pending(prompt_id) {
            let del_body = serde_json::to_vec(&json!({ "delete": [prompt_id] }))?;
            let (d_status, _) = http_request_cancellable_with_ct(
                sock_addr,
                &parsed,
                "POST",
                "/queue",
                Some(("application/json", &del_body)),
                cancel_to,
                &never_cancel,
            )?;
            if d_status != 200 && d_status != 201 && d_status != 204 {
                return Err(JobError::Http(format!(
                    "POST /queue delete failed with HTTP {d_status}"
                )));
            }
            return Ok(LiveCancelOutcome::DeletedFromPending);
        }
        if info.is_running(prompt_id) {
            let (i_status, _) = http_request_cancellable_with_ct(
                sock_addr,
                &parsed,
                "POST",
                "/interrupt",
                Some(("application/json", b"{}")),
                cancel_to,
                &never_cancel,
            )?;
            if i_status != 200 && i_status != 201 && i_status != 204 {
                return Err(JobError::Http(format!(
                    "POST /interrupt failed with HTTP {i_status}"
                )));
            }
            return Ok(LiveCancelOutcome::InterruptedRunning);
        }
        Ok(LiveCancelOutcome::NotInQueue)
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
        let parsed = validate_approved_live_endpoint(endpoint_url, approved_endpoint)?;
        let sock_addr = SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), parsed.port);
        let deadline = Instant::now() + timeouts.max_wait;
        let history_path = format!("/history/{}", percent_encode(prompt_id));

        let entry = loop {
            if cancel.load(Ordering::SeqCst) {
                let _ = Self::cancel_prompt_targeted(
                    endpoint_url,
                    approved_endpoint,
                    prompt_id,
                    timeouts,
                );
                return Err(JobError::Http("live GPU request cancelled by user".to_string()));
            }
            if Instant::now() >= deadline {
                return Err(JobError::Http(format!(
                    "live GPU poll timeout after {:?} waiting for '{}'",
                    timeouts.max_wait, prompt_id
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
            let (h_status, h_body) = match res {
                Ok(v) => v,
                Err(e) if cancel.load(Ordering::SeqCst) => {
                    let _ = Self::cancel_prompt_targeted(
                        endpoint_url,
                        approved_endpoint,
                        prompt_id,
                        timeouts,
                    );
                    return Err(e);
                }
                Err(e) => return Err(e),
            };
            if h_status != 404 {
                if h_status != 200 {
                    return Err(JobError::Http(format!(
                        "GET {history_path} failed with HTTP {h_status}"
                    )));
                }
                if let Some(found) = parse_single_history_entry(prompt_id, &h_body)? {
                    match &found.status {
                        HistoryStatus::Pending => {}
                        HistoryStatus::Error(msg) => {
                            return Err(JobError::Http(format!("ComfyUI execution error: {msg}")));
                        }
                        HistoryStatus::Success => break found,
                    }
                }
            }
            if let Err(e) = sleep_cancellable(timeouts.poll_interval, deadline, cancel) {
                if cancel.load(Ordering::SeqCst) {
                    let _ = Self::cancel_prompt_targeted(
                        endpoint_url,
                        approved_endpoint,
                        prompt_id,
                        timeouts,
                    );
                }
                return Err(e);
            }
        };

        let remote_file = select_output_file(&entry.outputs, expected_media).ok_or_else(|| {
            JobError::OutputVerification(format!(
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
        let (v_status, bytes) = http_request_cancellable_with_ct(
            sock_addr,
            &parsed,
            "GET",
            &view_path,
            None,
            timeouts,
            cancel,
        )?;
        if v_status != 200 {
            return Err(JobError::Http(format!(
                "GET {view_path} failed with HTTP {v_status}"
            )));
        }
        check_cancel(cancel)?;
        let verified = validate_downloaded_media(&bytes, expected_media)?;
        Ok(LiveComfyOutput {
            prompt_id: prompt_id.to_string(),
            remote_file,
            bytes,
            verified,
            elapsed_seconds: entry.elapsed_seconds,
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
