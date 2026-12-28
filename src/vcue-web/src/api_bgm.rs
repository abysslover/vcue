//! REST API endpoints for V-BGM1 Chapter BGM candidate drafts (non-destructive import,
//! listen, and selection with Undo snapshots).

use crate::http::{HttpRequest, HttpResponse};
use crate::state::{resolve_workspace_path, WebStudioState};
use serde_json::{json, Value};
use std::sync::{Arc, Mutex};
use vcue_core::{
    apply_bgm_plan_to_project, import_chapter_bgm_candidate, rename_chapter_bgm_candidate,
    select_chapter_bgm_candidate, BgmPlanFile,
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
        "/api/audio/bgm-candidate/import" => Some(handle_bgm_candidate_import(req, state)),
        "/api/audio/bgm-candidate/select" => Some(handle_bgm_candidate_select(req, state)),
        "/api/audio/bgm-candidates/rename" | "/api/audio/bgm-candidate/rename" => {
            Some(handle_bgm_candidate_rename(req, state))
        }
        "/api/audio/bgm-regions/set" => Some(handle_bgm_regions_set(req, state)),
        _ => None,
    }
}

fn lock_state(state: &Arc<Mutex<WebStudioState>>) -> std::sync::MutexGuard<'_, WebStudioState> {
    state.lock().unwrap_or_else(|e| e.into_inner())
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

fn handle_bgm_candidate_import(
    req: &HttpRequest,
    state: &Arc<Mutex<WebStudioState>>,
) -> HttpResponse {
    let body = match req.json_body() {
        Ok(b) => b,
        Err(e) => return HttpResponse::bad_request(e),
    };
    let src_path = match req_str(&body, &["src_path", "path"]) {
        Ok(s) => s.to_string(),
        Err(e) => return HttpResponse::bad_request(e),
    };
    let label = body
        .get("label")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_string();
    let seed = body.get("seed").and_then(Value::as_u64).unwrap_or(0);
    let prompt = body
        .get("prompt")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_string();
    let structure = body
        .get("structure")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_string();
    let duration_sec = body
        .get("duration_sec")
        .and_then(Value::as_u64)
        .map(|v| v.min(u32::MAX as u64) as u32)
        .unwrap_or(0);

    let mut st = lock_state(state);
    if !st.project_loaded {
        return HttpResponse::bad_request("no loaded project");
    }
    if st.is_demo {
        return HttpResponse::bad_request("cannot import BGM candidate files in demo mode");
    }

    st.record_media_file_dir(&src_path);
    let src_abs = resolve_workspace_path(&st.workspace_dir, &src_path);
    let ws = st.workspace_dir.clone();
    let cand = {
        let WebStudioState {
            ref mut project,
            ref mut history,
            ..
        } = *st;
        match import_chapter_bgm_candidate(
            &ws,
            project,
            history,
            &src_abs,
            &label,
            seed,
            &prompt,
            &structure,
            duration_sec,
        ) {
            Ok(c) => c,
            Err(e) => return HttpResponse::bad_request(e),
        }
    };

    if let Err(e) = st.persist_workspace() {
        return HttpResponse::bad_request(e);
    }
    st.refresh_derived();
    let msg = format!(
        "Imported Chapter BGM candidate '{}' ({})",
        cand.label, cand.id
    );
    st.status_message = msg.clone();
    HttpResponse::ok_json(&json!({
        "ok": true,
        "message": msg,
        "candidate": cand,
        "state": st.to_state_json(),
    }))
}

fn handle_bgm_candidate_select(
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

    {
        let WebStudioState {
            ref mut project,
            ref mut history,
            ..
        } = *st;
        if let Err(e) = select_chapter_bgm_candidate(project, history, &candidate_id) {
            return HttpResponse::bad_request(e);
        }
    }

    if let Err(e) = st.persist_workspace() {
        return HttpResponse::bad_request(e);
    }
    st.refresh_derived();
    let msg = format!("Selected Chapter BGM candidate '{candidate_id}'");
    st.status_message = msg.clone();
    HttpResponse::ok_json(&st.ok_response_json(msg))
}

fn handle_bgm_candidate_rename(
    req: &HttpRequest,
    state: &Arc<Mutex<WebStudioState>>,
) -> HttpResponse {
    let body = match req.json_body() {
        Ok(b) => b,
        Err(e) => return HttpResponse::bad_request(e),
    };
    let candidate_id = match req_str(&body, &["candidate_id", "id"]) {
        Ok(s) => s.to_string(),
        Err(e) => return HttpResponse::bad_request(e),
    };
    let new_label = match req_str(&body, &["label", "new_label"]) {
        Ok(s) => s.to_string(),
        Err(e) => return HttpResponse::bad_request(e),
    };

    let mut st = lock_state(state);
    if !st.project_loaded {
        return HttpResponse::bad_request("no loaded project");
    }

    let clean_label = {
        let WebStudioState {
            ref mut project,
            ref mut history,
            ..
        } = *st;
        match rename_chapter_bgm_candidate(project, history, &candidate_id, &new_label) {
            Ok(lbl) => lbl,
            Err(e) => return HttpResponse::bad_request(e),
        }
    };

    if let Err(e) = st.persist_workspace() {
        return HttpResponse::bad_request(e);
    }
    st.sync_disk_markers(true);
    st.refresh_derived();
    let msg = format!("Renamed Chapter BGM candidate '{candidate_id}' to '{clean_label}'");
    st.status_message = msg.clone();
    HttpResponse::ok_json(&json!({
        "ok": true,
        "message": msg,
        "candidate_id": candidate_id,
        "label": clean_label,
        "state": st.to_state_json(),
    }))
}

fn handle_bgm_regions_set(
    req: &HttpRequest,
    state: &Arc<Mutex<WebStudioState>>,
) -> HttpResponse {
    let body = match req.json_body() {
        Ok(b) => b,
        Err(e) => return HttpResponse::bad_request(e),
    };
    let plan: BgmPlanFile = match serde_json::from_value(body) {
        Ok(p) => p,
        Err(e) => return HttpResponse::bad_request(format!("invalid BGM regions plan JSON: {e}")),
    };

    let mut st = lock_state(state);
    if !st.project_loaded {
        return HttpResponse::bad_request("no loaded project");
    }
    if st.is_demo {
        return HttpResponse::bad_request("cannot apply BGM regions plan in demo mode");
    }

    let ws = st.workspace_dir.clone();
    let region_count = {
        let WebStudioState {
            ref mut project,
            ref mut history,
            ..
        } = *st;
        match apply_bgm_plan_to_project(&ws, project, history, &plan) {
            Ok(n) => n,
            Err(e) => return HttpResponse::bad_request(e),
        }
    };

    if let Err(e) = st.persist_workspace() {
        return HttpResponse::bad_request(e);
    }
    st.refresh_derived();
    let msg = format!("Applied multi-piece BGM plan ({region_count} region(s))");
    st.status_message = msg.clone();
    HttpResponse::ok_json(&json!({
        "ok": true,
        "message": msg,
        "region_count": region_count,
        "bgm_regions": st.project.chapter.bgm_regions,
        "state": st.to_state_json(),
    }))
}
