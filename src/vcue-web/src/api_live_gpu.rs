//! REST API handlers for single-shot explicit user-confirmed live ComfyUI GPU execution:
//! - `GET  /api/live-gpu/status`
//! - `POST /api/live-gpu/submit`
//! - `POST /api/live-gpu/cancel`
//! - `POST /api/live-gpu/discard-active`
//!
//! Releases the `WebStudioState` mutex during HTTP execution so concurrent UI edits survive
//! intact (P0-1) and reloads/merges `vcue_project.json` + `vcue_history.json` on completion.

use crate::http::{HttpRequest, HttpResponse};
use crate::state::{parse_tier, WebStudioState};
use serde_json::{json, Value};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;
use vcue_core::{
    cancel_active_live_gpu_job, discard_active_live_gpu_record, inspect_active_live_gpu_job,
    submit_single_live_gpu_job, LiveGpuRenderMode, LiveGpuSubmitReport, SingleLiveGpuJobRequest,
};
use vcue_job::{
    resolve_live_gpu_endpoint, LiveGpuTimeouts, ModelCatalog, MODELS_V1_FILENAME,
};
use vcue_model::load_approved_live_endpoint_from_policy;

#[derive(Default)]
struct LiveGpuWebInner {
    in_flight: bool,
    active_shot_id: Option<String>,
    active_cancel: Option<Arc<AtomicBool>>,
    last_report: Option<LiveGpuSubmitReport>,
    last_error: Option<String>,
    #[cfg(feature = "test-loopback")]
    endpoint_override: Option<String>,
}

/// Shared non-blocking runtime coordinator for live GPU requests within a Web Studio instance.
#[derive(Default)]
pub struct LiveGpuWebRuntime {
    inner: Mutex<LiveGpuWebInner>,
}

impl LiveGpuWebRuntime {
    pub fn new() -> Self {
        Self::default()
    }

    /// Test-only helper to point the Web Studio live GPU route at an ephemeral loopback fake server.
    #[cfg(feature = "test-loopback")]
    pub fn set_test_endpoint_override(&self, endpoint: Option<String>) {
        if let Ok(mut g) = self.inner.lock() {
            g.endpoint_override = endpoint;
        }
    }

    fn effective_endpoint(&self) -> Result<String, String> {
        #[cfg(feature = "test-loopback")]
        if let Ok(g) = self.inner.lock() {
            if let Some(ref ep) = g.endpoint_override {
                return resolve_live_gpu_endpoint(ep, ep).map_err(|e| e.to_string());
            }
        }
        let policy_ep = load_approved_live_endpoint_from_policy()?;
        resolve_live_gpu_endpoint(&policy_ep, &policy_ep).map_err(|e| e.to_string())
    }
}

pub fn try_route(
    method: &str,
    req: &HttpRequest,
    state: &Arc<Mutex<WebStudioState>>,
) -> Option<HttpResponse> {
    match (method, req.path.as_str()) {
        ("GET", "/api/live-gpu/status") => Some(handle_status(state)),
        ("POST", "/api/live-gpu/submit") => Some(handle_submit(req, state)),
        ("POST", "/api/live-gpu/cancel") => Some(handle_cancel(state)),
        ("POST", "/api/live-gpu/discard-active") => Some(handle_discard_active(req, state)),
        _ => None,
    }
}

fn read_disk_allow_live_gpu(workspace_dir: &std::path::Path, is_demo: bool) -> bool {
    if is_demo {
        return false;
    }
    let path = workspace_dir.join(MODELS_V1_FILENAME);
    if !path.is_file() {
        return false;
    }
    ModelCatalog::load(&path)
        .map(|c| c.allow_live_gpu)
        .unwrap_or(false)
}

fn handle_status(state: &Arc<Mutex<WebStudioState>>) -> HttpResponse {
    let (workspace_dir, is_demo, project_loaded, runtime) = {
        let Ok(st) = state.lock() else {
            return HttpResponse::err_json(500, "Internal Server Error", "WebStudioState lock poisoned");
        };
        (
            st.workspace_dir.clone(),
            st.is_demo,
            st.project_loaded,
            Arc::clone(&st.live_gpu),
        )
    };
    let allow_live_gpu = read_disk_allow_live_gpu(&workspace_dir, is_demo);
    let active_job = inspect_active_live_gpu_job(&workspace_dir).ok().flatten();
    let endpoint = runtime.effective_endpoint().ok();
    let (in_flight, active_shot_id, last_report, last_error) = match runtime.inner.lock() {
        Ok(g) => (
            g.in_flight,
            g.active_shot_id.clone(),
            g.last_report.clone(),
            g.last_error.clone(),
        ),
        Err(_) => (false, None, None, Some("live GPU runtime lock poisoned".into())),
    };
    HttpResponse::ok_json(&json!({
        "ok": true,
        "allow_live_gpu": allow_live_gpu,
        "is_demo": is_demo,
        "project_loaded": project_loaded,
        "in_flight": in_flight,
        "active_shot_id": active_shot_id,
        "active_job": active_job,
        "endpoint": endpoint,
        "last_report": last_report,
        "last_error": last_error,
    }))
}

fn handle_submit(req: &HttpRequest, state: &Arc<Mutex<WebStudioState>>) -> HttpResponse {
    let body: Value = match req.json_body() {
        Ok(v) => v,
        Err(msg) => return HttpResponse::bad_request(msg),
    };
    let confirmed = body
        .get("explicit_user_confirmed")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    if !confirmed {
        return HttpResponse::forbidden(
            "live GPU submission refused: explicit_user_confirmed=true is required",
        );
    }
    let Some(shot_id) = body
        .get("shot_id")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string)
    else {
        return HttpResponse::bad_request("missing required field 'shot_id'");
    };

    let (workspace_dir, is_demo, project_loaded, default_tier, runtime) = {
        let Ok(st) = state.lock() else {
            return HttpResponse::err_json(500, "Internal Server Error", "WebStudioState lock poisoned");
        };
        let default_tier = st
            .project
            .shot(&shot_id)
            .map(|s| s.quality_tier)
            .unwrap_or(vcue_model::QualityTier::Draft);
        (
            st.workspace_dir.clone(),
            st.is_demo,
            st.project_loaded,
            default_tier,
            Arc::clone(&st.live_gpu),
        )
    };

    if is_demo || !project_loaded {
        return HttpResponse::forbidden(
            "live GPU submission refused: real loaded project required (disabled in demo mode)",
        );
    }
    if !read_disk_allow_live_gpu(&workspace_dir, false) {
        return HttpResponse::forbidden(
            "live GPU submission refused: ModelCatalog.allow_live_gpu is false",
        );
    }

    let tier = match body.get("tier").and_then(Value::as_str) {
        Some(raw) => match parse_tier(raw) {
            Some(t) => t,
            None => return HttpResponse::bad_request(format!("invalid tier '{raw}'")),
        },
        None => default_tier,
    };

    let approved_endpoint = match runtime.effective_endpoint() {
        Ok(ep) => ep,
        Err(msg) => return HttpResponse::forbidden(msg),
    };
    let mut job_req = SingleLiveGpuJobRequest::draft_shot(&shot_id)
        .with_explicit_user_click()
        .with_approved_endpoint(&approved_endpoint);
    if let Some(req_ep) = body
        .get("endpoint")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        job_req.target_endpoint = req_ep.to_string();
    }
    job_req.tier = tier;
    if let Some(g) = body
        .get("guidance_path")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        job_req.mode = LiveGpuRenderMode::GuidedI2vOrV2v {
            guidance_path: PathBuf::from(g),
        };
    }
    if let Some(tpl) = body
        .get("workflow_template_path")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        job_req.workflow_template_path = Some(PathBuf::from(tpl));
    }
    if let Some(secs) = body.get("max_wait_secs").and_then(Value::as_u64) {
        job_req.timeouts.max_wait = Duration::from_secs(secs.clamp(1, 86_400));
    }

    let cancel_flag = Arc::new(AtomicBool::new(false));
    {
        let Ok(mut g) = runtime.inner.lock() else {
            return HttpResponse::err_json(500, "Internal Server Error", "live GPU runtime lock poisoned");
        };
        if g.in_flight {
            return HttpResponse::err_json(
                409,
                "Conflict",
                "active live GPU job already running in Web Studio",
            );
        }
        g.in_flight = true;
        g.active_shot_id = Some(shot_id.clone());
        g.active_cancel = Some(Arc::clone(&cancel_flag));
        g.last_error = None;
    }

    // Run outside WebStudioState lock so concurrent edits work and survive intact!
    let result = submit_single_live_gpu_job(&workspace_dir, &job_req, cancel_flag);

    {
        if let Ok(mut g) = runtime.inner.lock() {
            g.in_flight = false;
            g.active_shot_id = None;
            g.active_cancel = None;
            match &result {
                Ok(rep) => {
                    g.last_report = Some(rep.clone());
                    g.last_error = None;
                }
                Err(err) => {
                    g.last_error = Some(err.clone());
                }
            }
        }
    }

    match result {
        Ok(report) => {
            let Ok(mut st) = state.lock() else {
                return HttpResponse::err_json(500, "Internal Server Error", "WebStudioState lock poisoned after render");
            };
            if let Err(err) = st.reload_project_and_history_from_disk() {
                return HttpResponse::err_json(
                    500,
                    "Internal Server Error",
                    format!(
                        "live GPU render succeeded ({}) but reload failed: {err}",
                        report.take_id
                    ),
                );
            }
            st.status_message = match &report.warning {
                Some(w) => format!("Live GPU candidate {} saved (warning: {w})", report.take_id),
                None => format!("Live GPU render complete: {}", report.take_id),
            };
            HttpResponse::ok_json(&json!({
                "ok": true,
                "message": st.status_message,
                "report": report,
                "state": st.to_state_json(),
            }))
        }
        Err(msg) => {
            let status_code = if msg.contains("already running") {
                (409, "Conflict")
            } else if msg.contains("refused") || msg.contains("forbidden") {
                (403, "Forbidden")
            } else {
                (400, "Bad Request")
            };
            HttpResponse::err_json(status_code.0, status_code.1, msg)
        }
    }
}

fn handle_cancel(state: &Arc<Mutex<WebStudioState>>) -> HttpResponse {
    let (workspace_dir, runtime) = {
        let Ok(st) = state.lock() else {
            return HttpResponse::err_json(500, "Internal Server Error", "WebStudioState lock poisoned");
        };
        (st.workspace_dir.clone(), Arc::clone(&st.live_gpu))
    };

    let mut signaled_in_flight = false;
    if let Ok(g) = runtime.inner.lock() {
        if let Some(ref flag) = g.active_cancel {
            flag.store(true, Ordering::SeqCst);
            signaled_in_flight = true;
        }
    }
    let approved_endpoint = match runtime.effective_endpoint() {
        Ok(ep) => ep,
        Err(err) => {
            return HttpResponse::ok_json(&json!({
                "ok": true,
                "signaled_in_flight": signaled_in_flight,
                "cancel_warning": err,
            }));
        }
    };
    let cancel_report = cancel_active_live_gpu_job(
        &workspace_dir,
        &approved_endpoint,
        LiveGpuTimeouts::from_env(),
    );
    match cancel_report {
        Ok(rep) => HttpResponse::ok_json(&json!({
            "ok": true,
            "signaled_in_flight": signaled_in_flight,
            "cancel_report": rep,
        })),
        Err(err) => HttpResponse::ok_json(&json!({
            "ok": true,
            "signaled_in_flight": signaled_in_flight,
            "cancel_warning": err,
        })),
    }
}

fn handle_discard_active(req: &HttpRequest, state: &Arc<Mutex<WebStudioState>>) -> HttpResponse {
    let body: Value = match req.json_body() {
        Ok(v) => v,
        Err(msg) => return HttpResponse::bad_request(msg),
    };
    let confirmed = body
        .get("explicit_user_confirmed")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    if !confirmed {
        return HttpResponse::forbidden(
            "discard active live GPU record refused: explicit_user_confirmed=true is required",
        );
    }
    let (workspace_dir, is_demo, project_loaded, runtime) = {
        let Ok(st) = state.lock() else {
            return HttpResponse::err_json(500, "Internal Server Error", "WebStudioState lock poisoned");
        };
        (
            st.workspace_dir.clone(),
            st.is_demo,
            st.project_loaded,
            Arc::clone(&st.live_gpu),
        )
    };
    if is_demo || !project_loaded {
        return HttpResponse::forbidden(
            "discard active live GPU record refused: real loaded project required",
        );
    }
    if let Ok(g) = runtime.inner.lock() {
        if g.in_flight {
            return HttpResponse::err_json(
                409,
                "Conflict",
                "cannot discard active live GPU record while a job is in flight in Web Studio",
            );
        }
    }
    match discard_active_live_gpu_record(&workspace_dir, true) {
        Ok(discarded) => HttpResponse::ok_json(&json!({
            "ok": true,
            "discarded": discarded,
        })),
        Err(msg) => {
            if msg.contains("already running") {
                HttpResponse::err_json(409, "Conflict", msg)
            } else {
                HttpResponse::bad_request(msg)
            }
        }
    }
}
