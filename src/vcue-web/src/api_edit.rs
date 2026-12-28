//! Shot and Character Sheet editing REST API endpoints (delegates dialogue/voice/BGM routes
//! to `api_edit_audio`).

pub use crate::api_edit_audio::synthesize_voice_for_line_with_undo;

use crate::api_edit_audio;
use crate::http::{HttpRequest, HttpResponse};
use crate::state::{
    copy_into_subdir_if_external, parse_tier, seed_for_tag, synth_style, WebStudioState,
};
use serde_json::Value;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use vcue_core::{
    add_character_sheet_to_project, add_shot_to_project, delete_shot_from_project,
    move_shot_in_project,
};
use vcue_model::{contains_middle_dot, sha256_bytes, FileRef, FourViews, QualityTier};
use vcue_splice::synthesize_four_view_sheet_pngs;

const MIN_SHOT_FRAMES: u32 = 24;
const MAX_SHOT_FRAMES: u32 = 24 * 600;

pub fn try_route(
    method: &str,
    req: &HttpRequest,
    state: &Arc<Mutex<WebStudioState>>,
) -> Option<HttpResponse> {
    if method != "POST" {
        return None;
    }
    match req.path.as_str() {
        "/api/shot/add" => Some(handle_shot_add(req, state)),
        "/api/shot/update" => Some(handle_shot_update(req, state)),
        "/api/shot/delete" => Some(handle_shot_delete(req, state)),
        "/api/shot/move" => Some(handle_shot_move(req, state)),
        "/api/character/add" => Some(handle_character_add(req, state)),
        "/api/character/update" => Some(handle_character_update(req, state)),
        "/api/character/import-view" => Some(handle_character_import_view(req, state)),
        "/api/character/mock-sheet" => Some(handle_character_mock_sheet(req, state)),
        _ => api_edit_audio::try_route(req, state),
    }
}

pub(crate) fn lock_state(
    state: &Arc<Mutex<WebStudioState>>,
) -> std::sync::MutexGuard<'_, WebStudioState> {
    state.lock().unwrap_or_else(|e| e.into_inner())
}

pub(crate) fn req_usize(body: &Value, key: &str) -> Result<usize, String> {
    body.get(key)
        .and_then(Value::as_u64)
        .map(|v| v as usize)
        .ok_or_else(|| format!("missing or invalid integer field '{key}'"))
}

/// Resolve a shot by explicit `shot_id` first (immune to concurrent shot reordering/insert/delete),
/// falling back to `shot_idx` ONLY when `shot_id` is omitted or null. If `shot_id` is provided
/// and missing from the project, strictly rejects without falling back to `shot_idx`.
pub(crate) fn resolve_shot_from_body(
    st: &WebStudioState,
    body: &Value,
) -> Result<(usize, String), String> {
    if let Some(raw) = body.get("shot_id").filter(|v| !v.is_null()) {
        let sid = raw
            .as_str()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .ok_or_else(|| "invalid or empty 'shot_id'".to_string())?;
        if let Some(idx) = st.project.chapter.shot_ids.iter().position(|id| id == sid) {
            return Ok((idx, sid.to_string()));
        }
        return Err(format!("unknown shot_id '{sid}'"));
    }
    let idx = req_usize(body, "shot_idx")?;
    let sid = st
        .project
        .chapter
        .shot_ids
        .get(idx)
        .cloned()
        .ok_or_else(|| format!("shot_idx {idx} out of bounds"))?;
    Ok((idx, sid))
}

/// Resolve a dialogue line by explicit `line_id` first, falling back to `line_idx` ONLY when
/// `line_id` is omitted or null. Never falls back if a provided `line_id` does not exist.
pub(crate) fn resolve_line_from_body(
    st: &WebStudioState,
    body: &Value,
) -> Result<(usize, String), String> {
    if let Some(raw) = body.get("line_id").filter(|v| !v.is_null()) {
        let lid = raw
            .as_str()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .ok_or_else(|| "invalid or empty 'line_id'".to_string())?;
        if let Some(idx) = st.project.lines.iter().position(|l| l.id == lid) {
            return Ok((idx, lid.to_string()));
        }
        return Err(format!("unknown line_id '{lid}'"));
    }
    let idx = req_usize(body, "line_idx")?;
    let lid = st
        .project
        .lines
        .get(idx)
        .map(|l| l.id.clone())
        .ok_or_else(|| format!("line_idx {idx} out of bounds"))?;
    Ok((idx, lid))
}

/// Resolve a character sheet by explicit `sheet_id` first, falling back to `sheet_idx` ONLY when
/// `sheet_id` is omitted or null. Never falls back if a provided `sheet_id` does not exist.
pub(crate) fn resolve_sheet_from_body(
    st: &WebStudioState,
    body: &Value,
) -> Result<(usize, String), String> {
    if let Some(raw) = body.get("sheet_id").filter(|v| !v.is_null()) {
        let sid = raw
            .as_str()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .ok_or_else(|| "invalid or empty 'sheet_id'".to_string())?;
        if let Some(idx) = st.project.sheets.iter().position(|s| s.id == sid) {
            return Ok((idx, sid.to_string()));
        }
        return Err(format!("unknown sheet_id '{sid}'"));
    }
    let idx = req_usize(body, "sheet_idx")?;
    let sid = st
        .project
        .sheets
        .get(idx)
        .map(|s| s.id.clone())
        .ok_or_else(|| format!("sheet_idx {idx} out of bounds"))?;
    Ok((idx, sid))
}

pub(crate) fn sanitize_text(s: &str) -> String {
    if contains_middle_dot(s) {
        s.replace('\u{00B7}', " - ")
    } else {
        s.to_string()
    }
}

fn handle_shot_add(req: &HttpRequest, state: &Arc<Mutex<WebStudioState>>) -> HttpResponse {
    let body = match req.json_body() {
        Ok(b) => b,
        Err(e) => return HttpResponse::bad_request(e),
    };
    let mut st = lock_state(state);
    if !st.project_loaded {
        return HttpResponse::bad_request("no loaded project");
    }
    let title = sanitize_text(body.get("title").and_then(Value::as_str).unwrap_or(""));
    let notes = sanitize_text(
        body.get("notes")
            .or_else(|| body.get("direction"))
            .and_then(Value::as_str)
            .unwrap_or(""),
    );
    let default_frames = st.project.chapter.fps.max(1).saturating_mul(15);
    let duration_frames = body
        .get("duration_frames")
        .and_then(Value::as_u64)
        .map(|v| v as u32)
        .unwrap_or(default_frames);
    let tier = body
        .get("tier")
        .or_else(|| body.get("target_tier"))
        .and_then(Value::as_str)
        .and_then(parse_tier)
        .unwrap_or(QualityTier::Standard);

    let new_idx = {
        let WebStudioState {
            ref mut project,
            ref mut history,
            ..
        } = *st;
        add_shot_to_project(project, history, &title, duration_frames, tier, &notes)
    };
    if let Err(e) = st.persist_workspace() {
        return HttpResponse::bad_request(e);
    }
    st.refresh_derived();
    let final_title = st
        .project
        .chapter
        .shot_ids
        .get(new_idx)
        .and_then(|id| st.project.shot(id))
        .map(|s| s.title.clone())
        .unwrap_or_else(|| format!("Shot {}", new_idx + 1));
    let msg = st.i18n.tf("status.shot_added", &[("title", &final_title)]);
    st.status_message = msg.clone();
    HttpResponse::ok_json(&st.ok_response_json(msg))
}

fn handle_shot_update(req: &HttpRequest, state: &Arc<Mutex<WebStudioState>>) -> HttpResponse {
    let body = match req.json_body() {
        Ok(b) => b,
        Err(e) => return HttpResponse::bad_request(e),
    };
    let mut st = lock_state(state);
    if !st.project_loaded {
        return HttpResponse::bad_request("no loaded project");
    }
    let (_shot_idx, shot_id) = match resolve_shot_from_body(&st, &body) {
        Ok(v) => v,
        Err(e) => return HttpResponse::bad_request(e),
    };

    let prev = st.project.clone();
    let mut changed = false;

    if let Some(tier_str) = body
        .get("target_tier")
        .or_else(|| body.get("tier"))
        .and_then(Value::as_str)
    {
        let Some(tier) = parse_tier(tier_str) else {
            return HttpResponse::bad_request(format!("invalid quality tier '{tier_str}'"));
        };
        if let Some(shot) = st.project.shot_mut(&shot_id) {
            if shot.quality_tier != tier {
                shot.quality_tier = tier;
                changed = true;
            }
        }
    }
    if let Some(title) = body.get("title").and_then(Value::as_str) {
        let clean = sanitize_text(title.trim());
        if let Some(shot) = st.project.shot_mut(&shot_id) {
            if shot.title != clean {
                shot.title = clean;
                changed = true;
            }
        }
    }
    if let Some(notes) = body
        .get("notes")
        .or_else(|| body.get("direction"))
        .and_then(Value::as_str)
    {
        let clean = sanitize_text(notes.trim());
        if let Some(shot) = st.project.shot_mut(&shot_id) {
            if shot.direction != clean {
                shot.direction = clean;
                changed = true;
            }
        }
    }
    if let Some(dur) = body.get("duration_frames").and_then(Value::as_u64) {
        let clamped = (dur as u32).clamp(MIN_SHOT_FRAMES, MAX_SHOT_FRAMES);
        if let Some(shot) = st.project.shot_mut(&shot_id) {
            if shot.duration_frames != clamped {
                shot.duration_frames = clamped;
                let max_off = clamped.saturating_sub(1);
                for lr in &mut shot.lines {
                    if lr.offset_frames > max_off {
                        lr.offset_frames = max_off;
                    }
                }
                changed = true;
            }
        }
        for region in &mut st.project.chapter.bgm_regions {
            if region.start.shot_id == shot_id && region.start.offset_frames > clamped {
                region.start.offset_frames = clamped;
            }
            if region.end.shot_id == shot_id && region.end.offset_frames > clamped {
                region.end.offset_frames = clamped;
            }
        }
    }

    if changed {
        st.history.push_undo(format!("Update shot: {shot_id}"), prev);
        if let Err(e) = st.persist_workspace() {
            return HttpResponse::bad_request(e);
        }
        st.refresh_derived();
    }
    let msg = format!("Updated shot '{shot_id}'");
    st.status_message = msg.clone();
    HttpResponse::ok_json(&st.ok_response_json(msg))
}

fn handle_shot_delete(req: &HttpRequest, state: &Arc<Mutex<WebStudioState>>) -> HttpResponse {
    let body = match req.json_body() {
        Ok(b) => b,
        Err(e) => return HttpResponse::bad_request(e),
    };
    let mut st = lock_state(state);
    if !st.project_loaded {
        return HttpResponse::bad_request("no loaded project");
    }
    let (shot_idx, _shot_id) = match resolve_shot_from_body(&st, &body) {
        Ok(v) => v,
        Err(e) => return HttpResponse::bad_request(e),
    };
    let prev = st.project.clone();
    let removed_id = match delete_shot_from_project(&mut st.project, shot_idx) {
        Ok(id) => id,
        Err(e) => return HttpResponse::bad_request(e),
    };
    st.history
        .push_undo(format!("Delete shot: {removed_id}"), prev);
    if let Err(e) = st.persist_workspace() {
        return HttpResponse::bad_request(e);
    }
    st.refresh_derived();
    let idx_s = (shot_idx + 1).to_string();
    let msg = st.i18n.tf("status.shot_deleted", &[("index", &idx_s)]);
    st.status_message = msg.clone();
    HttpResponse::ok_json(&st.ok_response_json(msg))
}

fn handle_shot_move(req: &HttpRequest, state: &Arc<Mutex<WebStudioState>>) -> HttpResponse {
    let body = match req.json_body() {
        Ok(b) => b,
        Err(e) => return HttpResponse::bad_request(e),
    };
    let mut st = lock_state(state);
    if !st.project_loaded {
        return HttpResponse::bad_request("no loaded project");
    }
    let from_idx = if let Some(raw) = body
        .get("from_shot_id")
        .or_else(|| body.get("shot_id"))
        .filter(|v| !v.is_null())
    {
        let Some(sid) = raw.as_str().map(str::trim).filter(|s| !s.is_empty()) else {
            return HttpResponse::bad_request("invalid or empty 'from_shot_id'");
        };
        match st.project.chapter.shot_ids.iter().position(|id| id == sid) {
            Some(i) => i,
            None => return HttpResponse::bad_request(format!("unknown shot_id '{sid}'")),
        }
    } else {
        match req_usize(&body, "from_idx") {
            Ok(i) => i,
            Err(e) => return HttpResponse::bad_request(e),
        }
    };
    let len = st.project.chapter.shot_ids.len();
    if from_idx >= len {
        return HttpResponse::bad_request(format!("from_idx {from_idx} out of bounds"));
    }
    let to_idx = if let Some(delta) = body.get("delta").and_then(Value::as_i64) {
        (from_idx as isize + delta as isize).clamp(0, len.saturating_sub(1) as isize) as usize
    } else {
        match req_usize(&body, "to_idx") {
            Ok(i) => i,
            Err(e) => return HttpResponse::bad_request(e),
        }
    };
    let prev = st.project.clone();
    let new_pos = match move_shot_in_project(&mut st.project, from_idx, to_idx) {
        Ok(p) => p,
        Err(e) => return HttpResponse::bad_request(e),
    };
    if from_idx != to_idx {
        st.history.push_undo(
            format!("Move shot {} -> {}", from_idx + 1, new_pos + 1),
            prev,
        );
        if let Err(e) = st.persist_workspace() {
            return HttpResponse::bad_request(e);
        }
        st.refresh_derived();
    }
    let pos_s = (new_pos + 1).to_string();
    let msg = st.i18n.tf("status.shot_moved", &[("index", &pos_s)]);
    st.status_message = msg.clone();
    HttpResponse::ok_json(&st.ok_response_json(msg))
}

fn handle_character_add(req: &HttpRequest, state: &Arc<Mutex<WebStudioState>>) -> HttpResponse {
    let body = match req.json_body() {
        Ok(b) => b,
        Err(e) => return HttpResponse::bad_request(e),
    };
    let mut st = lock_state(state);
    if !st.project_loaded {
        return HttpResponse::bad_request("no loaded project");
    }
    let name = sanitize_text(body.get("name").and_then(Value::as_str).unwrap_or(""));
    let notes = sanitize_text(
        body.get("notes")
            .or_else(|| body.get("outfit"))
            .and_then(Value::as_str)
            .unwrap_or(""),
    );
    let new_idx = {
        let WebStudioState {
            ref mut project,
            ref mut history,
            ..
        } = *st;
        add_character_sheet_to_project(project, history, &name, &notes)
    };
    if let Some(age) = body.get("age").and_then(Value::as_str) {
        let clean = sanitize_text(age.trim());
        if !clean.is_empty() {
            if let Some(sh) = st.project.sheets.get_mut(new_idx) {
                sh.age = clean;
            }
        }
    }
    if let Err(e) = st.persist_workspace() {
        return HttpResponse::bad_request(e);
    }
    st.refresh_derived();
    let final_name = st
        .project
        .sheets
        .get(new_idx)
        .map(|s| s.character_id.clone())
        .unwrap_or_else(|| format!("Character {}", new_idx + 1));
    let msg = st
        .i18n
        .tf("status.character_added", &[("name", &final_name)]);
    st.status_message = msg.clone();
    HttpResponse::ok_json(&st.ok_response_json(msg))
}

fn handle_character_update(req: &HttpRequest, state: &Arc<Mutex<WebStudioState>>) -> HttpResponse {
    let body = match req.json_body() {
        Ok(b) => b,
        Err(e) => return HttpResponse::bad_request(e),
    };
    let mut st = lock_state(state);
    if !st.project_loaded {
        return HttpResponse::bad_request("no loaded project");
    }
    let (sheet_idx, sid) = match resolve_sheet_from_body(&st, &body) {
        Ok(v) => v,
        Err(e) => return HttpResponse::bad_request(e),
    };
    let prev = st.project.clone();
    let mut changed = false;

    if let Some(sh) = st.project.sheets.get_mut(sheet_idx) {
        if let Some(name) = body.get("name").and_then(Value::as_str) {
            let clean = sanitize_text(name.trim());
            if !clean.is_empty() && sh.character_id != clean {
                sh.character_id = clean;
                changed = true;
            }
        }
        if let Some(notes) = body
            .get("notes")
            .or_else(|| body.get("outfit"))
            .and_then(Value::as_str)
        {
            let clean = sanitize_text(notes.trim());
            if sh.outfit != clean {
                sh.outfit = clean;
                changed = true;
            }
        }
        if let Some(age) = body.get("age").and_then(Value::as_str) {
            let clean = sanitize_text(age.trim());
            if sh.age != clean {
                sh.age = clean;
                changed = true;
            }
        }
        if let Some(locked) = body.get("locked").and_then(Value::as_bool) {
            if sh.locked != locked {
                sh.locked = locked;
                changed = true;
            }
        }
        if let Some(arr) = body.get("forbid").and_then(Value::as_array) {
            let forbid: Vec<String> = arr
                .iter()
                .filter_map(Value::as_str)
                .map(|s| sanitize_text(s.trim()))
                .filter(|s| !s.is_empty())
                .collect();
            if sh.forbid != forbid {
                sh.forbid = forbid;
                changed = true;
            }
        }
    }

    if changed {
        st.history.push_undo(format!("Update character: {sid}"), prev);
        if let Err(e) = st.persist_workspace() {
            return HttpResponse::bad_request(e);
        }
        st.refresh_derived();
    }
    let msg = format!("Updated character '{sid}'");
    st.status_message = msg.clone();
    HttpResponse::ok_json(&st.ok_response_json(msg))
}

fn handle_character_import_view(
    req: &HttpRequest,
    state: &Arc<Mutex<WebStudioState>>,
) -> HttpResponse {
    let body = match req.json_body() {
        Ok(b) => b,
        Err(e) => return HttpResponse::bad_request(e),
    };
    let Some(angle) = body.get("angle").and_then(Value::as_str).map(str::trim) else {
        return HttpResponse::bad_request("missing required field 'angle'");
    };
    let angle_norm = angle.to_ascii_lowercase();
    if !FourViews::is_valid_angle(&angle_norm) {
        return HttpResponse::bad_request(format!(
            "invalid angle '{angle}' (expected face, front, left, right, or back)"
        ));
    }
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
        return HttpResponse::bad_request("cannot import files in demo mode");
    }
    let (sheet_idx, _) = match resolve_sheet_from_body(&st, &body) {
        Ok(v) => v,
        Err(e) => return HttpResponse::bad_request(e),
    };
    let Some(sheet) = st.project.sheets.get(sheet_idx).cloned() else {
        return HttpResponse::bad_request(format!("sheet_idx {sheet_idx} out of bounds"));
    };
    st.record_media_file_dir(src_str);

    let ws = st.workspace_dir.clone();
    let (abs, rel) = match copy_into_subdir_if_external(
        &ws,
        &mut st.history,
        &PathBuf::from(src_str),
        "sheets",
    ) {
        Ok(v) => v,
        Err(e) => return HttpResponse::bad_request(e),
    };
    let fref = match FileRef::from_file(&abs, rel.clone()) {
        Ok(f) => f,
        Err(e) => return HttpResponse::bad_request(format!("failed to hash image: {e}")),
    };

    let mut new_views = sheet.views.clone();
    if let Err(e) = new_views.set_view(&angle_norm, Some(fref)) {
        return HttpResponse::bad_request(e);
    }

    let prev = st.project.clone();
    let updated_id = match st
        .project
        .update_sheet_preserving_locked(&sheet.id, new_views, sheet.forbid.clone(), None)
    {
        Ok(id) => id,
        Err(e) => return HttpResponse::bad_request(format!("{e}")),
    };
    st.history
        .push_undo(format!("Import sheet view ({updated_id} {angle_norm})"), prev);
    if let Err(e) = st.persist_workspace() {
        return HttpResponse::bad_request(e);
    }
    st.refresh_derived();
    let msg = format!("Imported {angle_norm} view for '{updated_id}': {rel}");
    st.status_message = msg.clone();
    HttpResponse::ok_json(&st.ok_response_json(msg))
}

fn handle_character_mock_sheet(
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
    let (sheet_idx, _) = match resolve_sheet_from_body(&st, &body) {
        Ok(v) => v,
        Err(e) => return HttpResponse::bad_request(e),
    };
    let Some(sheet) = st.project.sheets.get(sheet_idx).cloned() else {
        return HttpResponse::bad_request(format!("sheet_idx {sheet_idx} out of bounds"));
    };

    let prev = st.project.clone();
    let seq = st.history.allocate_asset_seq();
    let stem = format!("{}_mock_{seq:04}", sheet.id);
    let seed = seed_for_tag(&format!(
        "{}:{}:{}:{seq}",
        sheet.id, sheet.character_id, sheet.outfit
    ));

    let new_views = if st.is_demo {
        let mk = |angle: &str| FileRef {
            path: format!("sheets/mock/{stem}_{angle}.png"),
            sha256: sha256_bytes(format!("{stem}:{angle}:{seed}").as_bytes()),
        };
        FourViews {
            face: sheet.views.face.clone(),
            front: Some(mk("front")),
            left: Some(mk("left")),
            right: Some(mk("right")),
            back: Some(mk("back")),
        }
    } else {
        let sheets_dir = st.workspace_dir.join("sheets").join("mock");
        let paths = match synthesize_four_view_sheet_pngs(
            &sheets_dir,
            &stem,
            seed,
            synth_style(QualityTier::Standard),
        ) {
            Ok(p) => p,
            Err(e) => return HttpResponse::bad_request(format!("mock sheet failed: {e}")),
        };
        let mk_ref = |abs: &std::path::Path, angle: &str| -> Result<FileRef, String> {
            FileRef::from_file(abs, format!("sheets/mock/{stem}_{angle}.png"))
                .map_err(|e| format!("{e}"))
        };
        match (
            mk_ref(&paths.front, "front"),
            mk_ref(&paths.left, "left"),
            mk_ref(&paths.right, "right"),
            mk_ref(&paths.back, "back"),
        ) {
            (Ok(f), Ok(l), Ok(r), Ok(b)) => FourViews {
                face: sheet.views.face.clone(),
                front: Some(f),
                left: Some(l),
                right: Some(r),
                back: Some(b),
            },
            _ => return HttpResponse::bad_request("failed to hash generated sheet PNGs"),
        }
    };

    let updated_id = match st
        .project
        .update_sheet_preserving_locked(&sheet.id, new_views, sheet.forbid.clone(), None)
    {
        Ok(id) => id,
        Err(e) => return HttpResponse::bad_request(format!("{e}")),
    };
    st.history
        .push_undo(format!("(Mock) Generate 4-view sheet: {updated_id}"), prev);
    if let Err(e) = st.persist_workspace() {
        return HttpResponse::bad_request(e);
    }
    st.refresh_derived();
    let msg = format!("(Mock) Generated 4-view sheet '{updated_id}'");
    st.status_message = msg.clone();
    HttpResponse::ok_json(&st.ok_response_json(msg))
}
