//! REST API endpoints for V2 Shot "First Frame" (keyframe) candidates, selection,
//! human approval gate, and text-only (`no_first_frame`) mode.

use crate::http::{HttpRequest, HttpResponse};
use crate::state::{resolve_workspace_path, WebStudioState};
use serde_json::{json, Value};
use std::sync::{Arc, Mutex};
use vcue_core::{
    approve_shot_first_frame, attach_shot_first_frame, select_shot_first_frame,
    set_shot_no_first_frame,
};

pub fn try_route(
    method: &str,
    req: &HttpRequest,
    state: &Arc<Mutex<WebStudioState>>,
) -> Option<HttpResponse> {
    if method != "POST" {
        return None;
    }
    match req.path.as_str() {
        "/api/shots/first-frame/import" => Some(handle_first_frame_import(req, state)),
        "/api/shots/first-frame/select" => Some(handle_first_frame_select(req, state)),
        "/api/shots/first-frame/approve" => Some(handle_first_frame_approve(req, state)),
        "/api/shots/first-frame/mode" => Some(handle_first_frame_mode(req, state)),
        _ => None,
    }
}

fn lock_state(state: &Arc<Mutex<WebStudioState>>) -> std::sync::MutexGuard<'_, WebStudioState> {
    state.lock().unwrap_or_else(|e| e.into_inner())
}

fn resolve_shot_id_from_body(st: &WebStudioState, body: &Value) -> Result<String, String> {
    if let Some(raw) = body.get("shot_id").filter(|v| !v.is_null()) {
        let sid = raw
            .as_str()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .ok_or_else(|| "invalid or empty 'shot_id'".to_string())?;
        if !st.project.chapter.shot_ids.iter().any(|id| id == sid) {
            return Err(format!("unknown shot_id '{sid}'"));
        }
        return Ok(sid.to_string());
    }
    if let Some(idx) = body.get("shot_idx").and_then(Value::as_u64) {
        return st
            .project
            .chapter
            .shot_ids
            .get(idx as usize)
            .cloned()
            .ok_or_else(|| format!("shot_idx {idx} out of bounds"));
    }
    Err("missing required field 'shot_id'".to_string())
}

fn req_str<'a>(body: &'a Value, keys: &[&str]) -> Result<&'a str, String> {
    for key in keys {
        if let Some(v) = body
            .get(*key)
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            return Ok(v);
        }
    }
    Err(format!("missing required string field '{}'", keys[0]))
}

fn handle_first_frame_import(
    req: &HttpRequest,
    state: &Arc<Mutex<WebStudioState>>,
) -> HttpResponse {
    let body = match req.json_body() {
        Ok(b) => b,
        Err(e) => return HttpResponse::bad_request(e),
    };
    let path_str = match req_str(&body, &["path", "src_path"]) {
        Ok(s) => s.to_string(),
        Err(e) => return HttpResponse::bad_request(e),
    };

    let mut st = lock_state(state);
    if !st.project_loaded {
        return HttpResponse::bad_request("no loaded project");
    }
    if st.is_demo {
        return HttpResponse::bad_request("cannot import first-frame files in demo mode");
    }
    let shot_id = match resolve_shot_id_from_body(&st, &body) {
        Ok(id) => id,
        Err(e) => return HttpResponse::bad_request(e),
    };
    st.record_media_file_dir(&path_str);
    let src_abs = resolve_workspace_path(&st.workspace_dir, &path_str);

    let ws = st.workspace_dir.clone();
    let cand = {
        let WebStudioState {
            ref mut project,
            ref mut history,
            ..
        } = *st;
        match attach_shot_first_frame(&ws, project, history, &shot_id, &src_abs, None) {
            Ok(c) => c,
            Err(e) => return HttpResponse::bad_request(e),
        }
    };
    if let Err(e) = st.persist_workspace() {
        return HttpResponse::bad_request(e);
    }
    st.refresh_derived();
    let msg = format!(
        "Attached first-frame candidate '{}' to shot '{}' (pending approval)",
        cand.id, shot_id
    );
    st.status_message = msg.clone();
    HttpResponse::ok_json(&json!({
        "ok": true,
        "message": msg,
        "candidate": cand,
        "state": st.to_state_json(),
    }))
}

fn handle_first_frame_select(
    req: &HttpRequest,
    state: &Arc<Mutex<WebStudioState>>,
) -> HttpResponse {
    let body = match req.json_body() {
        Ok(b) => b,
        Err(e) => return HttpResponse::bad_request(e),
    };
    let candidate_id = match req_str(&body, &["candidate_id"]) {
        Ok(s) => s.to_string(),
        Err(e) => return HttpResponse::bad_request(e),
    };

    let mut st = lock_state(state);
    if !st.project_loaded {
        return HttpResponse::bad_request("no loaded project");
    }
    let shot_id = match resolve_shot_id_from_body(&st, &body) {
        Ok(id) => id,
        Err(e) => return HttpResponse::bad_request(e),
    };
    {
        let WebStudioState {
            ref mut project,
            ref mut history,
            ..
        } = *st;
        if let Err(e) = select_shot_first_frame(project, history, &shot_id, &candidate_id) {
            return HttpResponse::bad_request(e);
        }
    }
    if let Err(e) = st.persist_workspace() {
        return HttpResponse::bad_request(e);
    }
    st.refresh_derived();
    let msg = format!("Selected first frame '{candidate_id}' for shot '{shot_id}'");
    st.status_message = msg.clone();
    HttpResponse::ok_json(&st.ok_response_json(msg))
}

fn handle_first_frame_approve(
    req: &HttpRequest,
    state: &Arc<Mutex<WebStudioState>>,
) -> HttpResponse {
    let body = match req.json_body() {
        Ok(b) => b,
        Err(e) => return HttpResponse::bad_request(e),
    };
    let candidate_id = match req_str(&body, &["candidate_id"]) {
        Ok(s) => s.to_string(),
        Err(e) => return HttpResponse::bad_request(e),
    };

    let mut st = lock_state(state);
    if !st.project_loaded {
        return HttpResponse::bad_request("no loaded project");
    }
    let shot_id = match resolve_shot_id_from_body(&st, &body) {
        Ok(id) => id,
        Err(e) => return HttpResponse::bad_request(e),
    };
    {
        let WebStudioState {
            ref mut project,
            ref mut history,
            ..
        } = *st;
        if let Err(e) = approve_shot_first_frame(project, history, &shot_id, &candidate_id) {
            return HttpResponse::bad_request(e);
        }
    }
    if let Err(e) = st.persist_workspace() {
        return HttpResponse::bad_request(e);
    }
    st.refresh_derived();
    let msg = format!("Approved first frame '{candidate_id}' for shot '{shot_id}'");
    st.status_message = msg.clone();
    HttpResponse::ok_json(&st.ok_response_json(msg))
}

fn handle_first_frame_mode(
    req: &HttpRequest,
    state: &Arc<Mutex<WebStudioState>>,
) -> HttpResponse {
    let body = match req.json_body() {
        Ok(b) => b,
        Err(e) => return HttpResponse::bad_request(e),
    };
    let Some(no_first_frame) = body.get("no_first_frame").and_then(Value::as_bool) else {
        return HttpResponse::bad_request("missing or invalid boolean field 'no_first_frame'");
    };

    let mut st = lock_state(state);
    if !st.project_loaded {
        return HttpResponse::bad_request("no loaded project");
    }
    let shot_id = match resolve_shot_id_from_body(&st, &body) {
        Ok(id) => id,
        Err(e) => return HttpResponse::bad_request(e),
    };
    {
        let WebStudioState {
            ref mut project,
            ref mut history,
            ..
        } = *st;
        if let Err(e) = set_shot_no_first_frame(project, history, &shot_id, no_first_frame) {
            return HttpResponse::bad_request(e);
        }
    }
    if let Err(e) = st.persist_workspace() {
        return HttpResponse::bad_request(e);
    }
    st.refresh_derived();
    let msg = format!(
        "Updated shot '{shot_id}' first-frame mode (no_first_frame={no_first_frame})"
    );
    st.status_message = msg.clone();
    HttpResponse::ok_json(&st.ok_response_json(msg))
}
