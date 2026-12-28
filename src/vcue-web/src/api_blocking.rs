//! REST API endpoints for progressive 2D/3D spatial blocking, shared sets, 2D animatics,
//! and headless/GUI Blender 4.x/5.x bridge (`/api/blocking/*`).

use crate::api_blocking_blender::{
    handle_blender_open, handle_blender_reimport, handle_blender_render,
};
use crate::api_edit::{lock_state, req_usize, resolve_shot_from_body};
use crate::http::{HttpRequest, HttpResponse};
use crate::state::WebStudioState;
use serde_json::{json, Value};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use vcue_core::{
    add_2d_keyframe, default_shot_blocking_for_shot, delete_spatial_set, discover_blender,
    load_v4_workspace, merge_2d_animatic_result, merge_2d_clip_result, parse_guidance_mode,
    prepare_2d_animatic_plan, prepare_2d_clip_plan, remove_2d_keyframe, run_2d_animatic_detached,
    run_2d_clip_detached, set_shot_guidance_mode, update_shot_blocking, upsert_spatial_set,
};
use vcue_model::{PosePreset, ShotBlocking, SpatialSet, PROJECT_V4_FILENAME};

fn resolve_blocking_char_index(
    blk: &ShotBlocking,
    char_id: &str,
    body: &Value,
) -> Result<usize, String> {
    let matching: Vec<usize> = blk
        .characters
        .iter()
        .enumerate()
        .filter_map(|(i, c)| (c.character_id == char_id).then_some(i))
        .collect();
    if matching.is_empty() {
        return Err(format!("unknown blocking char_id '{char_id}'"));
    }
    let occ_opt = body.get("char_occ").and_then(Value::as_u64).map(|v| v as usize);
    let occ_count_opt = body
        .get("char_occ_count")
        .and_then(Value::as_u64)
        .map(|v| v as usize);
    match (occ_opt, occ_count_opt) {
        (Some(occ), Some(expected)) => {
            if matching.len() != expected {
                return Err(format!(
                    "stale blocking char_id '{char_id}' count (expected {expected}, found {})",
                    matching.len()
                ));
            }
            matching.get(occ).copied().ok_or_else(|| {
                format!(
                    "char_occ {occ} out of bounds for char_id '{char_id}' (count={})",
                    matching.len()
                )
            })
        }
        (None, Some(expected)) => {
            if matching.len() != expected || matching.len() != 1 {
                return Err(format!(
                    "ambiguous or stale blocking char_id '{char_id}' (expected {expected}, found {})",
                    matching.len()
                ));
            }
            Ok(matching[0])
        }
        (Some(occ), None) => {
            if matching.len() > 1 {
                return Err(format!(
                    "ambiguous blocking char_id '{char_id}' without char_occ_count (count={})",
                    matching.len()
                ));
            }
            matching
                .get(occ)
                .copied()
                .ok_or_else(|| format!("char_occ {occ} out of bounds for char_id '{char_id}'"))
        }
        (None, None) => {
            if matching.len() != 1 {
                return Err(format!(
                    "ambiguous blocking char_id '{char_id}' (count={}; specify char_occ and char_occ_count)",
                    matching.len()
                ));
            }
            Ok(matching[0])
        }
    }
}

fn apply_blocking_char_op(blk: &mut ShotBlocking, char_id: &str, body: &Value) -> Result<(), String> {
    let idx = resolve_blocking_char_index(blk, char_id, body)?;
    let op = body.get("char_op").and_then(Value::as_str).unwrap_or("patch");
    if op == "remove" {
        blk.characters.remove(idx);
        return Ok(());
    }
    if op != "patch" {
        return Err(format!("unsupported char_op '{op}'"));
    }
    let ch = &mut blk.characters[idx];
    let is_end = body.get("phase").and_then(Value::as_str) == Some("end");
    if let Some(field) = body.get("field").and_then(Value::as_str) {
        let val = body
            .get("value")
            .and_then(Value::as_str)
            .ok_or_else(|| "missing string 'value'".to_string())?;
        match field {
            "start_pose" => {
                ch.start_pose = serde_json::from_value::<PosePreset>(Value::String(val.to_string()))
                    .map_err(|e| format!("invalid start_pose '{val}': {e}"))?;
            }
            "end_pose" => {
                ch.end_pose = serde_json::from_value::<PosePreset>(Value::String(val.to_string()))
                    .map_err(|e| format!("invalid end_pose '{val}': {e}"))?;
            }
            "custom_pose_note" => ch.custom_pose_note = val.to_string(),
            other => return Err(format!("unsupported character field '{other}'")),
        }
    } else if let Some(axis) = body.get("axis").and_then(Value::as_u64) {
        let val = body
            .get("value")
            .and_then(Value::as_f64)
            .ok_or_else(|| "missing numeric 'value'".to_string())? as f32;
        if axis > 2 || !val.is_finite() {
            return Err("invalid coordinate axis or value".to_string());
        }
        if is_end {
            ch.end_pos[axis as usize] = val;
        } else {
            ch.start_pos[axis as usize] = val;
        }
    } else if let Some(yaw) = body.get("yaw").and_then(Value::as_f64) {
        let y = yaw as f32;
        if !y.is_finite() {
            return Err("invalid 'yaw' value".to_string());
        }
        if is_end {
            ch.end_yaw_deg = y;
        } else {
            ch.start_yaw_deg = y;
        }
    } else {
        return Err("missing character patch fields".to_string());
    }
    Ok(())
}

pub(crate) fn reload_workspace_for_merge(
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
    let (shot_idx, _) = match resolve_shot_from_body(&st, &body) {
        Ok(v) => v,
        Err(e) => return HttpResponse::bad_request(e),
    };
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
    let explicit_char_id = body.get("char_id").filter(|v| !v.is_null()).map(|v| {
        v.as_str()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .ok_or_else(|| "invalid or empty 'char_id'".to_string())
    });
    let char_id_opt = match explicit_char_id {
        Some(Ok(s)) => Some(s.to_string()),
        Some(Err(e)) => return HttpResponse::bad_request(e),
        None => None,
    };

    let mut st = lock_state(state);
    if !st.project_loaded {
        return HttpResponse::bad_request("no loaded project");
    }
    if char_id_opt.is_some() {
        st.reload_if_project_changed_on_disk();
    }
    let (shot_idx, shot_id_resolved) = match resolve_shot_from_body(&st, &body) {
        Ok(v) => v,
        Err(e) => return HttpResponse::bad_request(e),
    };
    let blocking: ShotBlocking = if body.get("char_op").is_some() {
        let Some(cid) = char_id_opt.as_deref() else {
            return HttpResponse::bad_request("missing required field 'char_id' for 'char_op'");
        };
        let mut blk = st
            .project
            .shot(&shot_id_resolved)
            .and_then(|s| s.blocking.clone())
            .unwrap_or_else(|| default_shot_blocking_for_shot(&st.project, &shot_id_resolved));
        if let Err(e) = apply_blocking_char_op(&mut blk, cid, &body) {
            return HttpResponse::bad_request(e);
        }
        blk
    } else {
        if let Some(cid) = char_id_opt.as_deref() {
            let cur_blk = st
                .project
                .shot(&shot_id_resolved)
                .and_then(|s| s.blocking.clone())
                .unwrap_or_else(|| default_shot_blocking_for_shot(&st.project, &shot_id_resolved));
            if let Err(e) = resolve_blocking_char_index(&cur_blk, cid, &body) {
                return HttpResponse::bad_request(e);
            }
        }
        let Some(blk_val) = body.get("blocking") else {
            return HttpResponse::bad_request("missing required object field 'blocking'");
        };
        match serde_json::from_value(blk_val.clone()) {
            Ok(b) => b,
            Err(e) => return HttpResponse::bad_request(format!("invalid 'blocking' payload: {e}")),
        }
    };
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
    let (shot_idx, _) = match resolve_shot_from_body(&st, &body) {
        Ok(v) => v,
        Err(e) => return HttpResponse::bad_request(e),
    };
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
    let mut st = lock_state(state);
    if !st.project_loaded {
        return HttpResponse::bad_request("no loaded project");
    }
    st.reload_if_project_changed_on_disk();
    let (shot_idx, shot_id) = match resolve_shot_from_body(&st, &body) {
        Ok(v) => v,
        Err(e) => return HttpResponse::bad_request(e),
    };
    let index = if let Some(raw) = body.get("kf_path").filter(|v| !v.is_null()) {
        let Some(kf_path) = raw.as_str().map(str::trim).filter(|s| !s.is_empty()) else {
            return HttpResponse::bad_request("invalid or empty 'kf_path'");
        };
        match st
            .project
            .shot(&shot_id)
            .and_then(|s| s.blocking.as_ref())
            .and_then(|b| b.animatic_2d.keyframes.iter().position(|k| k.path == kf_path))
        {
            Some(i) => i,
            None => return HttpResponse::bad_request(format!("unknown keyframe path '{kf_path}'")),
        }
    } else {
        match req_usize(&body, "index") {
            Ok(i) => i,
            Err(e) => return HttpResponse::bad_request(e),
        }
    };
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
        let (shot_idx, _) = match resolve_shot_from_body(&st, &body) {
            Ok(v) => v,
            Err(e) => return HttpResponse::bad_request(e),
        };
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
    let motion_pan_zoom = body.get("motion_pan_zoom").and_then(Value::as_bool);

    let (ws, plan) = {
        let mut st = lock_state(state);
        if !st.project_loaded {
            return HttpResponse::bad_request("no loaded project");
        }
        if st.is_demo {
            return HttpResponse::bad_request("cannot render 2D animatic files in demo mode");
        }
        let (shot_idx, _) = match resolve_shot_from_body(&st, &body) {
            Ok(v) => v,
            Err(e) => return HttpResponse::bad_request(e),
        };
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
