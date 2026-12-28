//! REST API endpoints for progressive 2D/3D spatial blocking, shared sets, 2D animatics,
//! and headless/GUI Blender 4.x/5.x bridge (`/api/blocking/*`).

use crate::api_edit::{lock_state, req_usize};
use crate::http::{HttpRequest, HttpResponse};
use crate::state::WebStudioState;
use serde_json::{json, Value};
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use vcue_core::{
    add_2d_keyframe, delete_spatial_set, import_2d_clip, open_shot_in_blender_gui,
    parse_guidance_mode, reimport_blender_passes_for_shot, remove_2d_keyframe, render_2d_animatic,
    render_blender_passes_for_shot, set_shot_guidance_mode, update_shot_blocking,
    upsert_spatial_set,
};
use vcue_model::{ShotBlocking, SpatialSet};

pub fn try_route(
    method: &str,
    req: &HttpRequest,
    state: &Arc<Mutex<WebStudioState>>,
) -> Option<HttpResponse> {
    if method != "POST" {
        return None;
    }
    match req.path.as_str() {
        "/api/blocking/set-blender-bin" => Some(handle_set_blender_bin(req, state)),
        "/api/blocking/mode" => Some(handle_set_mode(req, state)),
        "/api/blocking/set/upsert" => Some(handle_set_upsert(req, state)),
        "/api/blocking/set/delete" => Some(handle_set_delete(req, state)),
        "/api/blocking/shot/update" => Some(handle_shot_update(req, state)),
        "/api/blocking/2d/add-keyframe" => Some(handle_2d_add_keyframe(req, state)),
        "/api/blocking/2d/remove-keyframe" => Some(handle_2d_remove_keyframe(req, state)),
        "/api/blocking/2d/import-clip" => Some(handle_2d_import_clip(req, state)),
        "/api/blocking/2d/render" => Some(handle_2d_render(req, state)),
        "/api/blocking/blender/render" => Some(handle_blender_render(req, state)),
        "/api/blocking/blender/open" => Some(handle_blender_open(req, state)),
        "/api/blocking/blender/reimport" => Some(handle_blender_reimport(req, state)),
        _ => None,
    }
}

fn handle_set_blender_bin(req: &HttpRequest, state: &Arc<Mutex<WebStudioState>>) -> HttpResponse {
    let body = match req.json_body() {
        Ok(b) => b,
        Err(e) => return HttpResponse::bad_request(e),
    };
    let path_opt = match body.get("path") {
        None | Some(Value::Null) => None,
        Some(Value::String(s)) => {
            let trimmed = s.trim();
            if trimmed.is_empty() {
                None
            } else {
                Some(trimmed.to_string())
            }
        }
        Some(_) => return HttpResponse::bad_request("field 'path' must be a string or null"),
    };

    let mut st = lock_state(state);
    st.prefs.set_blender_bin(path_opt.as_deref());
    st.save_prefs_best_effort();
    st.refresh_blender_info();

    let msg = match (&st.prefs.blender_bin, st.blender_info.found) {
        (Some(p), true) => format!(
            "Configured Blender binary: {p} (v{})",
            st.blender_info.version.as_deref().unwrap_or("unknown")
        ),
        (Some(p), false) => format!("Saved Blender path '{p}' (executable not found or invalid)"),
        (None, true) => format!(
            "Cleared custom Blender path; auto-detected {}",
            st.blender_info.path.as_deref().unwrap_or("blender")
        ),
        (None, false) => "Cleared custom Blender path (no local Blender found)".to_string(),
    };
    st.status_message = msg.clone();
    HttpResponse::ok_json(&st.ok_response_json(msg))
}

fn handle_set_mode(req: &HttpRequest, state: &Arc<Mutex<WebStudioState>>) -> HttpResponse {
    let body = match req.json_body() {
        Ok(b) => b,
        Err(e) => return HttpResponse::bad_request(e),
    };
    let shot_idx = match req_usize(&body, "shot_idx") {
        Ok(i) => i,
        Err(e) => return HttpResponse::bad_request(e),
    };
    let Some(mode_raw) = body.get("mode").and_then(Value::as_str) else {
        return HttpResponse::bad_request("missing required string field 'mode'");
    };
    let mode = match parse_guidance_mode(mode_raw) {
        Ok(m) => m,
        Err(e) => return HttpResponse::bad_request(e),
    };

    let mut st = lock_state(state);
    if !st.project_loaded {
        return HttpResponse::bad_request("no loaded project");
    }
    let shot_id = {
        let WebStudioState {
            ref mut project,
            ref mut history,
            ..
        } = *st;
        match set_shot_guidance_mode(project, history, shot_idx, mode) {
            Ok(id) => id,
            Err(e) => return HttpResponse::bad_request(e),
        }
    };
    if let Err(e) = st.persist_workspace() {
        return HttpResponse::bad_request(e);
    }
    st.refresh_derived();
    let msg = format!("Set blocking mode for '{shot_id}' to {}", mode.as_str());
    st.status_message = msg.clone();
    HttpResponse::ok_json(&st.ok_response_json(msg))
}

fn handle_set_upsert(req: &HttpRequest, state: &Arc<Mutex<WebStudioState>>) -> HttpResponse {
    let body = match req.json_body() {
        Ok(b) => b,
        Err(e) => return HttpResponse::bad_request(e),
    };
    let Some(set_val) = body.get("set") else {
        return HttpResponse::bad_request("missing required object field 'set'");
    };
    let set: SpatialSet = match serde_json::from_value(set_val.clone()) {
        Ok(s) => s,
        Err(e) => return HttpResponse::bad_request(format!("invalid 'set' payload: {e}")),
    };

    let mut st = lock_state(state);
    if !st.project_loaded {
        return HttpResponse::bad_request("no loaded project");
    }
    let set_id = {
        let WebStudioState {
            ref mut project,
            ref mut history,
            ..
        } = *st;
        match upsert_spatial_set(project, history, set) {
            Ok(id) => id,
            Err(e) => return HttpResponse::bad_request(e),
        }
    };
    if let Err(e) = st.persist_workspace() {
        return HttpResponse::bad_request(e);
    }
    st.refresh_derived();
    let msg = format!("Saved spatial set '{set_id}'");
    st.status_message = msg.clone();
    HttpResponse::ok_json(&st.ok_response_json(msg))
}

fn handle_set_delete(req: &HttpRequest, state: &Arc<Mutex<WebStudioState>>) -> HttpResponse {
    let body = match req.json_body() {
        Ok(b) => b,
        Err(e) => return HttpResponse::bad_request(e),
    };
    let Some(set_id) = body
        .get("set_id")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
    else {
        return HttpResponse::bad_request("missing required field 'set_id'");
    };

    let mut st = lock_state(state);
    if !st.project_loaded {
        return HttpResponse::bad_request("no loaded project");
    }
    let cleared = {
        let WebStudioState {
            ref mut project,
            ref mut history,
            ..
        } = *st;
        match delete_spatial_set(project, history, set_id) {
            Ok(n) => n,
            Err(e) => return HttpResponse::bad_request(e),
        }
    };
    if let Err(e) = st.persist_workspace() {
        return HttpResponse::bad_request(e);
    }
    st.refresh_derived();
    let msg = format!("Deleted spatial set '{set_id}' (cleared {cleared} shot link(s))");
    st.status_message = msg.clone();
    HttpResponse::ok_json(&st.ok_response_json(msg))
}

fn handle_shot_update(req: &HttpRequest, state: &Arc<Mutex<WebStudioState>>) -> HttpResponse {
    let body = match req.json_body() {
        Ok(b) => b,
        Err(e) => return HttpResponse::bad_request(e),
    };
    let shot_idx = match req_usize(&body, "shot_idx") {
        Ok(i) => i,
        Err(e) => return HttpResponse::bad_request(e),
    };
    let Some(blk_val) = body.get("blocking") else {
        return HttpResponse::bad_request("missing required object field 'blocking'");
    };
    let blocking: ShotBlocking = match serde_json::from_value(blk_val.clone()) {
        Ok(b) => b,
        Err(e) => return HttpResponse::bad_request(format!("invalid 'blocking' payload: {e}")),
    };

    let mut st = lock_state(state);
    if !st.project_loaded {
        return HttpResponse::bad_request("no loaded project");
    }
    let shot_id = {
        let WebStudioState {
            ref mut project,
            ref mut history,
            ..
        } = *st;
        match update_shot_blocking(project, history, shot_idx, blocking) {
            Ok(id) => id,
            Err(e) => return HttpResponse::bad_request(e),
        }
    };
    if let Err(e) = st.persist_workspace() {
        return HttpResponse::bad_request(e);
    }
    st.refresh_derived();
    let msg = format!("Updated blocking for shot '{shot_id}'");
    st.status_message = msg.clone();
    HttpResponse::ok_json(&st.ok_response_json(msg))
}

fn handle_2d_add_keyframe(req: &HttpRequest, state: &Arc<Mutex<WebStudioState>>) -> HttpResponse {
    let body = match req.json_body() {
        Ok(b) => b,
        Err(e) => return HttpResponse::bad_request(e),
    };
    let shot_idx = match req_usize(&body, "shot_idx") {
        Ok(i) => i,
        Err(e) => return HttpResponse::bad_request(e),
    };
    let Some(src_str) = body
        .get("src_path")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
    else {
        return HttpResponse::bad_request("missing required field 'src_path'");
    };

    let mut st = lock_state(state);
    if !st.project_loaded {
        return HttpResponse::bad_request("no loaded project");
    }
    if st.is_demo {
        return HttpResponse::bad_request("cannot import external keyframes in demo mode");
    }
    st.record_media_file_dir(src_str);
    let ws = st.workspace_dir.clone();
    let fref = {
        let WebStudioState {
            ref mut project,
            ref mut history,
            ..
        } = *st;
        match add_2d_keyframe(&ws, project, history, shot_idx, &PathBuf::from(src_str)) {
            Ok(f) => f,
            Err(e) => return HttpResponse::bad_request(e),
        }
    };
    if let Err(e) = st.persist_workspace() {
        return HttpResponse::bad_request(e);
    }
    st.refresh_derived();
    let msg = format!("Added 2D keyframe: {}", fref.path);
    st.status_message = msg.clone();
    HttpResponse::ok_json(&st.ok_response_json(msg))
}

fn handle_2d_remove_keyframe(
    req: &HttpRequest,
    state: &Arc<Mutex<WebStudioState>>,
) -> HttpResponse {
    let body = match req.json_body() {
        Ok(b) => b,
        Err(e) => return HttpResponse::bad_request(e),
    };
    let shot_idx = match req_usize(&body, "shot_idx") {
        Ok(i) => i,
        Err(e) => return HttpResponse::bad_request(e),
    };
    let index = match req_usize(&body, "index") {
        Ok(i) => i,
        Err(e) => return HttpResponse::bad_request(e),
    };

    let mut st = lock_state(state);
    if !st.project_loaded {
        return HttpResponse::bad_request("no loaded project");
    }
    let removed = {
        let WebStudioState {
            ref mut project,
            ref mut history,
            ..
        } = *st;
        match remove_2d_keyframe(project, history, shot_idx, index) {
            Ok(f) => f,
            Err(e) => return HttpResponse::bad_request(e),
        }
    };
    if let Err(e) = st.persist_workspace() {
        return HttpResponse::bad_request(e);
    }
    st.refresh_derived();
    let msg = format!("Removed 2D keyframe: {}", removed.path);
    st.status_message = msg.clone();
    HttpResponse::ok_json(&st.ok_response_json(msg))
}

fn handle_2d_import_clip(req: &HttpRequest, state: &Arc<Mutex<WebStudioState>>) -> HttpResponse {
    let body = match req.json_body() {
        Ok(b) => b,
        Err(e) => return HttpResponse::bad_request(e),
    };
    let shot_idx = match req_usize(&body, "shot_idx") {
        Ok(i) => i,
        Err(e) => return HttpResponse::bad_request(e),
    };
    let Some(src_str) = body
        .get("src_path")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
    else {
        return HttpResponse::bad_request("missing required field 'src_path'");
    };

    let mut st = lock_state(state);
    if !st.project_loaded {
        return HttpResponse::bad_request("no loaded project");
    }
    if st.is_demo {
        return HttpResponse::bad_request("cannot import external 2D clips in demo mode");
    }
    st.record_media_file_dir(src_str);
    let ws = st.workspace_dir.clone();
    let result = {
        let WebStudioState {
            ref mut project,
            ref mut history,
            ..
        } = *st;
        match import_2d_clip(&ws, project, history, shot_idx, &PathBuf::from(src_str)) {
            Ok(r) => r,
            Err(e) => return HttpResponse::bad_request(e),
        }
    };
    if let Err(e) = st.persist_workspace() {
        return HttpResponse::bad_request(e);
    }
    st.refresh_derived();
    let msg = format!(
        "Normalized 2D V2V clip ({}x{} @ {}fps, {} frames)",
        result.width, result.height, result.fps, result.frame_count
    );
    st.status_message = msg.clone();
    HttpResponse::ok_json(&json!({
        "ok": true,
        "message": msg,
        "result": result,
        "state": st.to_state_json(),
    }))
}

fn handle_2d_render(req: &HttpRequest, state: &Arc<Mutex<WebStudioState>>) -> HttpResponse {
    let body = match req.json_body() {
        Ok(b) => b,
        Err(e) => return HttpResponse::bad_request(e),
    };
    let shot_idx = match req_usize(&body, "shot_idx") {
        Ok(i) => i,
        Err(e) => return HttpResponse::bad_request(e),
    };
    let motion_pan_zoom = body.get("motion_pan_zoom").and_then(Value::as_bool);

    let mut st = lock_state(state);
    if !st.project_loaded {
        return HttpResponse::bad_request("no loaded project");
    }
    if st.is_demo {
        return HttpResponse::bad_request("cannot render 2D animatic files in demo mode");
    }
    let ws = st.workspace_dir.clone();
    let result = {
        let WebStudioState {
            ref mut project,
            ref mut history,
            ..
        } = *st;
        match render_2d_animatic(&ws, project, history, shot_idx, motion_pan_zoom) {
            Ok(r) => r,
            Err(e) => return HttpResponse::bad_request(e),
        }
    };
    if let Err(e) = st.persist_workspace() {
        return HttpResponse::bad_request(e);
    }
    st.refresh_derived();
    let msg = format!(
        "Rendered 2D animatic ({} keyframes -> {} frames @ {}fps)",
        result.keyframe_count, result.frame_count, result.fps
    );
    st.status_message = msg.clone();
    HttpResponse::ok_json(&json!({
        "ok": true,
        "message": msg,
        "result": result,
        "state": st.to_state_json(),
    }))
}

fn handle_blender_render(req: &HttpRequest, state: &Arc<Mutex<WebStudioState>>) -> HttpResponse {
    let body = match req.json_body() {
        Ok(b) => b,
        Err(e) => return HttpResponse::bad_request(e),
    };
    let shot_idx = match req_usize(&body, "shot_idx") {
        Ok(i) => i,
        Err(e) => return HttpResponse::bad_request(e),
    };

    let mut st = lock_state(state);
    if !st.project_loaded {
        return HttpResponse::bad_request("no loaded project");
    }
    if st.is_demo {
        return HttpResponse::bad_request("cannot run Blender headless render in demo mode");
    }
    let ws = st.workspace_dir.clone();
    let cfg_bin = st.prefs.blender_bin.clone();
    let artifacts = {
        let WebStudioState {
            ref mut project,
            ref mut history,
            ..
        } = *st;
        match render_blender_passes_for_shot(
            &ws,
            project,
            history,
            shot_idx,
            cfg_bin.as_deref(),
        ) {
            Ok(a) => a,
            Err(e) => return HttpResponse::bad_request(e),
        }
    };
    if let Err(e) = st.persist_workspace() {
        return HttpResponse::bad_request(e);
    }
    st.refresh_blender_info();
    st.refresh_derived();
    let msg = format!(
        "Rendered Blender v{} viewport/depth/pose passes",
        artifacts.blender_version
    );
    st.status_message = msg.clone();
    HttpResponse::ok_json(&json!({
        "ok": true,
        "message": msg,
        "artifacts": artifacts,
        "state": st.to_state_json(),
    }))
}

fn handle_blender_open(req: &HttpRequest, state: &Arc<Mutex<WebStudioState>>) -> HttpResponse {
    let body = match req.json_body() {
        Ok(b) => b,
        Err(e) => return HttpResponse::bad_request(e),
    };
    let shot_idx = match req_usize(&body, "shot_idx") {
        Ok(i) => i,
        Err(e) => return HttpResponse::bad_request(e),
    };

    let mut st = lock_state(state);
    if !st.project_loaded {
        return HttpResponse::bad_request("no loaded project");
    }
    if st.is_demo {
        return HttpResponse::bad_request("cannot launch Blender GUI in demo mode");
    }
    let ws = st.workspace_dir.clone();
    let cfg_bin = st.prefs.blender_bin.clone();
    let (pid, blend_rel) = {
        let WebStudioState {
            ref mut project,
            ref mut history,
            ..
        } = *st;
        match open_shot_in_blender_gui(&ws, project, history, shot_idx, cfg_bin.as_deref()) {
            Ok(res) => res,
            Err(e) => return HttpResponse::bad_request(e),
        }
    };
    if let Err(e) = st.persist_workspace() {
        return HttpResponse::bad_request(e);
    }
    st.refresh_derived();
    let msg = format!("Launched Blender GUI (PID {pid}) on {blend_rel}");
    st.status_message = msg.clone();
    HttpResponse::ok_json(&json!({
        "ok": true,
        "message": msg,
        "pid": pid,
        "blend_file": blend_rel,
        "state": st.to_state_json(),
    }))
}

fn handle_blender_reimport(req: &HttpRequest, state: &Arc<Mutex<WebStudioState>>) -> HttpResponse {
    let body = match req.json_body() {
        Ok(b) => b,
        Err(e) => return HttpResponse::bad_request(e),
    };
    let shot_idx = match req_usize(&body, "shot_idx") {
        Ok(i) => i,
        Err(e) => return HttpResponse::bad_request(e),
    };

    let mut st = lock_state(state);
    if !st.project_loaded {
        return HttpResponse::bad_request("no loaded project");
    }
    if st.is_demo {
        return HttpResponse::bad_request("cannot reimport Blender passes in demo mode");
    }
    let ws = st.workspace_dir.clone();
    let cfg_bin = st.prefs.blender_bin.clone();
    let artifacts = {
        let WebStudioState {
            ref mut project,
            ref mut history,
            ..
        } = *st;
        match reimport_blender_passes_for_shot(
            &ws,
            project,
            history,
            shot_idx,
            cfg_bin.as_deref(),
        ) {
            Ok(a) => a,
            Err(e) => return HttpResponse::bad_request(e),
        }
    };
    if let Err(e) = st.persist_workspace() {
        return HttpResponse::bad_request(e);
    }
    st.refresh_derived();
    let msg = format!(
        "Reimported Blender v{} passes from existing .blend",
        artifacts.blender_version
    );
    st.status_message = msg.clone();
    HttpResponse::ok_json(&json!({
        "ok": true,
        "message": msg,
        "artifacts": artifacts,
        "state": st.to_state_json(),
    }))
}
