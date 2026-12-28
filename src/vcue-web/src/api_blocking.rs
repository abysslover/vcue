//! REST API endpoints for progressive 2D/3D spatial blocking, shared sets, 2D animatics,
//! and headless/GUI Blender 4.x/5.x bridge (`/api/blocking/*`).

use crate::api_edit::{lock_state, req_usize};
use crate::http::{HttpRequest, HttpResponse};
use crate::state::{resolve_workspace_path, WebStudioState};
use serde_json::{json, Value};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use vcue_block::launch_blender_gui;
use vcue_core::{
    add_2d_keyframe, delete_spatial_set, discover_blender, load_v4_workspace,
    merge_2d_animatic_result, merge_2d_clip_result, merge_blender_reimport_result,
    merge_blender_render_result, parse_guidance_mode, prepare_2d_animatic_plan,
    prepare_2d_clip_plan, prepare_blender_reimport_plan, prepare_blender_render_plan,
    remove_2d_keyframe, require_blender_bin, run_2d_animatic_detached, run_2d_clip_detached,
    run_blender_reimport_detached, run_blender_render_detached, set_shot_guidance_mode,
    update_shot_blocking, upsert_spatial_set,
};
use vcue_model::{ShotBlocking, SpatialSet, PROJECT_V4_FILENAME};

fn reload_workspace_for_merge(
    st: &mut WebStudioState,
    ws: &Path,
    min_asset_seq: u64,
) -> Result<(), String> {
    if !st.project_loaded || st.is_demo || st.workspace_dir != ws {
        return Err("workspace changed or unloaded while blocking job was running".to_string());
    }
    if ws.join(PROJECT_V4_FILENAME).is_file() {
        let (proj, mut hist) = load_v4_workspace(ws)?;
        hist.next_take_seq = hist.next_take_seq.max(st.history.next_take_seq);
        hist.next_repair_seq = hist.next_repair_seq.max(st.history.next_repair_seq);
        hist.next_asset_seq = hist
            .next_asset_seq
            .max(st.history.next_asset_seq)
            .max(min_asset_seq);
        st.project = proj;
        st.history = hist;
    } else {
        st.history.next_asset_seq = st.history.next_asset_seq.max(min_asset_seq);
    }
    Ok(())
}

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

    let (ws, cfg_bin) = {
        let mut st = lock_state(state);
        st.prefs.set_blender_bin(path_opt.as_deref());
        st.save_prefs_best_effort();
        (st.workspace_dir.clone(), st.prefs.blender_bin.clone())
    };
    let info = discover_blender(cfg_bin.as_deref(), Some(&ws));

    let mut st = lock_state(state);
    if st.prefs.blender_bin == cfg_bin && st.workspace_dir == ws {
        st.blender_info = info;
    }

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

    let (ws, plan) = {
        let mut st = lock_state(state);
        if !st.project_loaded {
            return HttpResponse::bad_request("no loaded project");
        }
        if st.is_demo {
            return HttpResponse::bad_request("cannot import external 2D clips in demo mode");
        }
        st.record_media_file_dir(src_str);
        let ws = st.workspace_dir.clone();
        let WebStudioState {
            ref project,
            ref mut history,
            ..
        } = *st;
        match prepare_2d_clip_plan(&ws, project, history, shot_idx, &PathBuf::from(src_str)) {
            Ok(p) => (ws, p),
            Err(e) => return HttpResponse::bad_request(e),
        }
    };

    let (result, fref) = match run_2d_clip_detached(&plan) {
        Ok(r) => r,
        Err(e) => return HttpResponse::bad_request(e),
    };

    let mut st = lock_state(state);
    if let Err(e) = reload_workspace_for_merge(&mut st, &ws, plan.min_asset_seq) {
        return HttpResponse::bad_request(e);
    }
    {
        let WebStudioState {
            ref mut project,
            ref mut history,
            ..
        } = *st;
        if let Err(e) = merge_2d_clip_result(project, history, &plan.shot_id, fref) {
            return HttpResponse::bad_request(e);
        }
    }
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

    let (ws, plan) = {
        let mut st = lock_state(state);
        if !st.project_loaded {
            return HttpResponse::bad_request("no loaded project");
        }
        if st.is_demo {
            return HttpResponse::bad_request("cannot render 2D animatic files in demo mode");
        }
        let ws = st.workspace_dir.clone();
        let WebStudioState {
            ref project,
            ref mut history,
            ..
        } = *st;
        match prepare_2d_animatic_plan(&ws, project, history, shot_idx, motion_pan_zoom) {
            Ok(p) => (ws, p),
            Err(e) => return HttpResponse::bad_request(e),
        }
    };

    let (result, fref) = match run_2d_animatic_detached(&plan) {
        Ok(r) => r,
        Err(e) => return HttpResponse::bad_request(e),
    };

    let mut st = lock_state(state);
    if let Err(e) = reload_workspace_for_merge(&mut st, &ws, plan.min_asset_seq) {
        return HttpResponse::bad_request(e);
    }
    {
        let WebStudioState {
            ref mut project,
            ref mut history,
            ..
        } = *st;
        if let Err(e) = merge_2d_animatic_result(
            project,
            history,
            &plan.shot_id,
            plan.req.motion_pan_zoom,
            fref,
        ) {
            return HttpResponse::bad_request(e);
        }
    }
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

    let (ws, cfg_bin, plan) = {
        let mut st = lock_state(state);
        if !st.project_loaded {
            return HttpResponse::bad_request("no loaded project");
        }
        if st.is_demo {
            return HttpResponse::bad_request("cannot run Blender headless render in demo mode");
        }
        let ws = st.workspace_dir.clone();
        let cfg_bin = st.prefs.blender_bin.clone();
        let WebStudioState {
            ref project,
            ref mut history,
            ..
        } = *st;
        match prepare_blender_render_plan(&ws, project, history, shot_idx) {
            Ok(p) => (ws, cfg_bin, p),
            Err(e) => return HttpResponse::bad_request(e),
        }
    };

    let detached = match run_blender_render_detached(&ws, &plan, cfg_bin.as_deref()) {
        Ok(r) => r,
        Err(e) => return HttpResponse::bad_request(e),
    };
    let blender_info = discover_blender(cfg_bin.as_deref(), Some(&ws));

    let mut st = lock_state(state);
    if let Err(e) = reload_workspace_for_merge(&mut st, &ws, plan.min_asset_seq) {
        return HttpResponse::bad_request(e);
    }
    {
        let WebStudioState {
            ref mut project,
            ref mut history,
            ..
        } = *st;
        if let Err(e) = merge_blender_render_result(project, history, &detached) {
            return HttpResponse::bad_request(e);
        }
    }
    if let Err(e) = st.persist_workspace() {
        return HttpResponse::bad_request(e);
    }
    st.blender_info = blender_info;
    st.refresh_derived();
    let msg = format!(
        "Rendered Blender v{} viewport/depth/pose passes",
        detached.artifacts.blender_version
    );
    st.status_message = msg.clone();
    HttpResponse::ok_json(&json!({
        "ok": true,
        "message": msg,
        "artifacts": detached.artifacts,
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

    let (ws, cfg_bin, existing_blend, build_plan) = {
        let mut st = lock_state(state);
        if !st.project_loaded {
            return HttpResponse::bad_request("no loaded project");
        }
        if st.is_demo {
            return HttpResponse::bad_request("cannot launch Blender GUI in demo mode");
        }
        let ws = st.workspace_dir.clone();
        let cfg_bin = st.prefs.blender_bin.clone();
        let shot_id = match st
            .project
            .chapter
            .shot_ids
            .get(shot_idx)
            .or_else(|| st.project.shots.get(shot_idx).map(|s| &s.id))
            .cloned()
        {
            Some(id) => id,
            None => return HttpResponse::bad_request(format!("shot_idx {shot_idx} out of bounds")),
        };
        let existing = st
            .project
            .shot(&shot_id)
            .and_then(|s| s.blocking.as_ref())
            .and_then(|b| b.passes.blend_file.as_ref())
            .map(|f| f.path.clone())
            .filter(|rel| resolve_workspace_path(&ws, rel).is_file());
        let plan = if existing.is_none() {
            let WebStudioState {
                ref project,
                ref mut history,
                ..
            } = *st;
            match prepare_blender_render_plan(&ws, project, history, shot_idx) {
                Ok(p) => Some(p),
                Err(e) => return HttpResponse::bad_request(e),
            }
        } else {
            None
        };
        (ws, cfg_bin, existing, plan)
    };

    let blender = match require_blender_bin(cfg_bin.as_deref(), &ws) {
        Ok(b) => b,
        Err(e) => return HttpResponse::bad_request(e),
    };
    let (built_res, min_seq, blend_rel) = if let Some(rel) = existing_blend {
        (None, 0u64, rel)
    } else if let Some(plan) = build_plan {
        let res = match run_blender_render_detached(&ws, &plan, cfg_bin.as_deref()) {
            Ok(r) => r,
            Err(e) => return HttpResponse::bad_request(e),
        };
        let rel = res.blend_ref.path.clone();
        (Some(res), plan.min_asset_seq, rel)
    } else {
        return HttpResponse::bad_request("failed to prepare .blend build plan");
    };

    let blend_abs = resolve_workspace_path(&ws, &blend_rel);
    let pid = match launch_blender_gui(&blender, &blend_abs) {
        Ok(p) => p,
        Err(e) => return HttpResponse::bad_request(e),
    };

    let mut st = lock_state(state);
    if let Some(res) = built_res {
        if let Err(e) = reload_workspace_for_merge(&mut st, &ws, min_seq) {
            return HttpResponse::bad_request(e);
        }
        {
            let WebStudioState {
                ref mut project,
                ref mut history,
                ..
            } = *st;
            if let Err(e) = merge_blender_render_result(project, history, &res) {
                return HttpResponse::bad_request(e);
            }
        }
        if let Err(e) = st.persist_workspace() {
            return HttpResponse::bad_request(e);
        }
        st.refresh_derived();
    }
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

    let (ws, cfg_bin, plan) = {
        let mut st = lock_state(state);
        if !st.project_loaded {
            return HttpResponse::bad_request("no loaded project");
        }
        if st.is_demo {
            return HttpResponse::bad_request("cannot reimport Blender passes in demo mode");
        }
        let ws = st.workspace_dir.clone();
        let cfg_bin = st.prefs.blender_bin.clone();
        let WebStudioState {
            ref project,
            ref mut history,
            ..
        } = *st;
        match prepare_blender_reimport_plan(&ws, project, history, shot_idx) {
            Ok(p) => (ws, cfg_bin, p),
            Err(e) => return HttpResponse::bad_request(e),
        }
    };

    let detached = match run_blender_reimport_detached(&ws, &plan, cfg_bin.as_deref()) {
        Ok(r) => r,
        Err(e) => return HttpResponse::bad_request(e),
    };

    let mut st = lock_state(state);
    if let Err(e) = reload_workspace_for_merge(&mut st, &ws, plan.min_asset_seq) {
        return HttpResponse::bad_request(e);
    }
    {
        let WebStudioState {
            ref mut project,
            ref mut history,
            ..
        } = *st;
        if let Err(e) = merge_blender_reimport_result(project, history, &detached) {
            return HttpResponse::bad_request(e);
        }
    }
    if let Err(e) = st.persist_workspace() {
        return HttpResponse::bad_request(e);
    }
    st.refresh_derived();
    let msg = format!(
        "Reimported Blender v{} passes from existing .blend",
        detached.artifacts.blender_version
    );
    st.status_message = msg.clone();
    HttpResponse::ok_json(&json!({
        "ok": true,
        "message": msg,
        "artifacts": detached.artifacts,
        "state": st.to_state_json(),
    }))
}
