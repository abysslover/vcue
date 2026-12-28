//! Dialogue line CRUD, shot assignment/offset, voice WAV import/mock, and BGM mock handlers.

use crate::api_edit::{lock_state, req_usize, sanitize_text};
use crate::http::{HttpRequest, HttpResponse};
use crate::state::{
    copy_into_subdir_if_external, seed_for_tag, synthesize_mock_bgm_wav, synthesize_mock_voice_wav,
    WebStudioState,
};
use serde_json::Value;
use std::collections::{BTreeMap, BTreeSet};
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use vcue_audio::wav::read_wav_header;
use vcue_core::{
    add_line_to_project, assign_line_to_shot, delete_line_from_project, line_assigned_shot_id,
    next_free_line_offset_frames, set_shot_line_offset, unassign_line_from_shot,
    update_line_text_safely,
};
use vcue_model::{sha256_bytes, BgmRegion, FileRef, ShotAnchor};

pub(crate) fn try_route(
    req: &HttpRequest,
    state: &Arc<Mutex<WebStudioState>>,
) -> Option<HttpResponse> {
    match req.path.as_str() {
        "/api/line/add" => Some(handle_line_add(req, state)),
        "/api/line/update" => Some(handle_line_update(req, state)),
        "/api/line/delete" => Some(handle_line_delete(req, state)),
        "/api/line/assign" => Some(handle_line_assign(req, state)),
        "/api/line/offset" => Some(handle_line_offset(req, state)),
        "/api/line/import-wav" => Some(handle_line_import_wav(req, state)),
        "/api/line/mock-voice" => Some(handle_line_mock_voice(req, state)),
        "/api/bgm/mock" => Some(handle_bgm_mock(state)),
        _ => None,
    }
}

fn handle_line_add(req: &HttpRequest, state: &Arc<Mutex<WebStudioState>>) -> HttpResponse {
    let body = match req.json_body() {
        Ok(b) => b,
        Err(e) => return HttpResponse::bad_request(e),
    };
    let mut st = lock_state(state);
    if !st.project_loaded {
        return HttpResponse::bad_request("no loaded project");
    }
    let speaker = sanitize_text(
        body.get("speaker")
            .and_then(Value::as_str)
            .unwrap_or("Narrator"),
    );
    let text = sanitize_text(body.get("text").and_then(Value::as_str).unwrap_or(""));
    let assign_shot_idx = body
        .get("assign_shot_idx")
        .and_then(Value::as_u64)
        .map(|v| v as usize);

    {
        let WebStudioState {
            ref mut project,
            ref mut history,
            ..
        } = *st;
        let _ = add_line_to_project(project, history, &speaker, &text, assign_shot_idx);
    }
    if let Err(e) = st.persist_workspace() {
        return HttpResponse::bad_request(e);
    }
    st.refresh_derived();
    let msg = st.i18n.t("status.line_added").to_string();
    st.status_message = msg.clone();
    HttpResponse::ok_json(&st.ok_response_json(msg))
}

fn handle_line_update(req: &HttpRequest, state: &Arc<Mutex<WebStudioState>>) -> HttpResponse {
    let body = match req.json_body() {
        Ok(b) => b,
        Err(e) => return HttpResponse::bad_request(e),
    };
    let line_idx = match req_usize(&body, "line_idx") {
        Ok(i) => i,
        Err(e) => return HttpResponse::bad_request(e),
    };
    let mut st = lock_state(state);
    if !st.project_loaded {
        return HttpResponse::bad_request("no loaded project");
    }
    if line_idx >= st.project.lines.len() {
        return HttpResponse::bad_request(format!("line_idx {line_idx} out of bounds"));
    }

    let prev = st.project.clone();
    let lid = st.project.lines[line_idx].id.clone();
    let mut changed = false;

    if let Some(line) = st.project.lines.get_mut(line_idx) {
        if let Some(speaker) = body.get("speaker").and_then(Value::as_str) {
            let clean = sanitize_text(speaker.trim());
            if !clean.is_empty() && line.speaker != clean {
                line.speaker = clean;
                changed = true;
            }
        }
        if let Some(text) = body.get("text").and_then(Value::as_str) {
            let clean = sanitize_text(text);
            if update_line_text_safely(line, clean) {
                changed = true;
            }
        }
        if let Some(voice_id) = body.get("voice_id").and_then(Value::as_str) {
            let clean = sanitize_text(voice_id.trim());
            if !clean.is_empty() && line.voice_id != clean {
                line.voice_id = clean;
                changed = true;
            }
        }
    }

    if changed {
        st.history.push_undo(format!("Update line: {lid}"), prev);
        if let Err(e) = st.persist_workspace() {
            return HttpResponse::bad_request(e);
        }
        st.refresh_derived();
    }
    let msg = format!("Updated dialogue line '{lid}'");
    st.status_message = msg.clone();
    HttpResponse::ok_json(&st.ok_response_json(msg))
}

fn handle_line_delete(req: &HttpRequest, state: &Arc<Mutex<WebStudioState>>) -> HttpResponse {
    let body = match req.json_body() {
        Ok(b) => b,
        Err(e) => return HttpResponse::bad_request(e),
    };
    let line_idx = match req_usize(&body, "line_idx") {
        Ok(i) => i,
        Err(e) => return HttpResponse::bad_request(e),
    };
    let mut st = lock_state(state);
    if !st.project_loaded {
        return HttpResponse::bad_request("no loaded project");
    }
    let prev = st.project.clone();
    let lid = match delete_line_from_project(&mut st.project, line_idx) {
        Ok(id) => id,
        Err(e) => return HttpResponse::bad_request(e),
    };
    st.history.push_undo(format!("Delete line: {lid}"), prev);
    if let Err(e) = st.persist_workspace() {
        return HttpResponse::bad_request(e);
    }
    st.refresh_derived();
    let idx_s = (line_idx + 1).to_string();
    let msg = st.i18n.tf("status.line_deleted", &[("index", &idx_s)]);
    st.status_message = msg.clone();
    HttpResponse::ok_json(&st.ok_response_json(msg))
}

fn handle_line_assign(req: &HttpRequest, state: &Arc<Mutex<WebStudioState>>) -> HttpResponse {
    let body = match req.json_body() {
        Ok(b) => b,
        Err(e) => return HttpResponse::bad_request(e),
    };
    let line_idx = match req_usize(&body, "line_idx") {
        Ok(i) => i,
        Err(e) => return HttpResponse::bad_request(e),
    };
    let shot_idx = match req_usize(&body, "shot_idx") {
        Ok(i) => i,
        Err(e) => return HttpResponse::bad_request(e),
    };
    let assign = body.get("assign").and_then(Value::as_bool).unwrap_or(true);

    let mut st = lock_state(state);
    if !st.project_loaded {
        return HttpResponse::bad_request("no loaded project");
    }
    let Some(line_id) = st.project.lines.get(line_idx).map(|l| l.id.clone()) else {
        return HttpResponse::bad_request(format!("line_idx {line_idx} out of bounds"));
    };
    let Some(shot_id) = st.project.chapter.shot_ids.get(shot_idx).cloned() else {
        return HttpResponse::bad_request(format!("shot_idx {shot_idx} out of bounds"));
    };

    let prev = st.project.clone();
    let msg = if assign {
        if let Some(other) = line_assigned_shot_id(&st.project, &line_id) {
            if other != shot_id {
                return HttpResponse::bad_request(format!(
                    "line '{line_id}' is already assigned to shot '{other}'; unassign it first"
                ));
            }
        }
        let offset = body
            .get("offset_frames")
            .and_then(Value::as_u64)
            .map(|v| v as u32)
            .unwrap_or_else(|| {
                next_free_line_offset_frames(&st.workspace_dir, &st.project, &shot_id)
            });
        match assign_line_to_shot(&mut st.project, &shot_id, &line_id, offset) {
            Ok(true) => {
                st.history
                    .push_undo(format!("Assign line {line_id} -> {shot_id} (+{offset}f)"), prev);
                format!("Assigned line '{line_id}' to shot '{shot_id}' at +{offset}f")
            }
            Ok(false) => format!("Line '{line_id}' already assigned to shot '{shot_id}'"),
            Err(e) => return HttpResponse::bad_request(e),
        }
    } else {
        match unassign_line_from_shot(&mut st.project, &shot_id, &line_id) {
            Ok(true) => {
                st.history
                    .push_undo(format!("Unassign line {line_id} <- {shot_id}"), prev);
                format!("Unassigned line '{line_id}' from shot '{shot_id}'")
            }
            Ok(false) => format!("Line '{line_id}' was not assigned to shot '{shot_id}'"),
            Err(e) => return HttpResponse::bad_request(e),
        }
    };

    if let Err(e) = st.persist_workspace() {
        return HttpResponse::bad_request(e);
    }
    st.refresh_derived();
    st.status_message = msg.clone();
    HttpResponse::ok_json(&st.ok_response_json(msg))
}

fn handle_line_offset(req: &HttpRequest, state: &Arc<Mutex<WebStudioState>>) -> HttpResponse {
    let body = match req.json_body() {
        Ok(b) => b,
        Err(e) => return HttpResponse::bad_request(e),
    };
    let shot_idx = match req_usize(&body, "shot_idx") {
        Ok(i) => i,
        Err(e) => return HttpResponse::bad_request(e),
    };
    let line_idx = match req_usize(&body, "line_idx") {
        Ok(i) => i,
        Err(e) => return HttpResponse::bad_request(e),
    };
    let Some(offset_frames) = body
        .get("offset_frames")
        .and_then(Value::as_u64)
        .map(|v| v as u32)
    else {
        return HttpResponse::bad_request("missing or invalid integer field 'offset_frames'");
    };

    let mut st = lock_state(state);
    if !st.project_loaded {
        return HttpResponse::bad_request("no loaded project");
    }
    let Some(shot_id) = st.project.chapter.shot_ids.get(shot_idx).cloned() else {
        return HttpResponse::bad_request(format!("shot_idx {shot_idx} out of bounds"));
    };
    let Some(line_id) = st.project.lines.get(line_idx).map(|l| l.id.clone()) else {
        return HttpResponse::bad_request(format!("line_idx {line_idx} out of bounds"));
    };

    let prev = st.project.clone();
    match set_shot_line_offset(&mut st.project, &shot_id, &line_id, offset_frames) {
        Ok(true) => {
            st.history.push_undo(
                format!("Set line offset {line_id} -> #{offset_frames}f"),
                prev,
            );
            if let Err(e) = st.persist_workspace() {
                return HttpResponse::bad_request(e);
            }
            st.refresh_derived();
        }
        Ok(false) => {}
        Err(e) => return HttpResponse::bad_request(e),
    }
    let msg = format!("Set line '{line_id}' offset to #{offset_frames}f");
    st.status_message = msg.clone();
    HttpResponse::ok_json(&st.ok_response_json(msg))
}

fn handle_line_import_wav(req: &HttpRequest, state: &Arc<Mutex<WebStudioState>>) -> HttpResponse {
    let body = match req.json_body() {
        Ok(b) => b,
        Err(e) => return HttpResponse::bad_request(e),
    };
    let line_idx = match req_usize(&body, "line_idx") {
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
        return HttpResponse::bad_request("cannot import files in demo mode");
    }
    let Some(line) = st.project.lines.get(line_idx).cloned() else {
        return HttpResponse::bad_request(format!("line_idx {line_idx} out of bounds"));
    };
    st.record_media_file_dir(src_str);

    let ws = st.workspace_dir.clone();
    let (abs, rel) = match copy_into_subdir_if_external(
        &ws,
        &mut st.history,
        &PathBuf::from(src_str),
        "audio",
    ) {
        Ok(v) => v,
        Err(e) => return HttpResponse::bad_request(e),
    };
    if let Err(e) = read_wav_header(&abs) {
        return HttpResponse::bad_request(format!("invalid WAV file: {e}"));
    }
    let fref = match FileRef::from_file(&abs, rel.clone()) {
        Ok(f) => f,
        Err(e) => return HttpResponse::bad_request(format!("failed to hash WAV: {e}")),
    };

    let prev = st.project.clone();
    if let Some(l) = st.project.lines.get_mut(line_idx) {
        l.audio = Some(fref);
        l.audio_text_sha256 = Some(sha256_bytes(l.text.as_bytes()));
    }
    st.history
        .push_undo(format!("Import voice WAV: {}", line.id), prev);
    if let Err(e) = st.persist_workspace() {
        return HttpResponse::bad_request(e);
    }
    st.refresh_derived();
    let msg = format!("Attached voice WAV to '{}': {rel}", line.id);
    st.status_message = msg.clone();
    HttpResponse::ok_json(&st.ok_response_json(msg))
}

fn handle_line_mock_voice(req: &HttpRequest, state: &Arc<Mutex<WebStudioState>>) -> HttpResponse {
    let body = match req.json_body() {
        Ok(b) => b,
        Err(e) => return HttpResponse::bad_request(e),
    };
    let line_idx = match req_usize(&body, "line_idx") {
        Ok(i) => i,
        Err(e) => return HttpResponse::bad_request(e),
    };
    let mut st = lock_state(state);
    if !st.project_loaded {
        return HttpResponse::bad_request("no loaded project");
    }
    if let Err(e) = synthesize_voice_for_line_with_undo(&mut st, line_idx, true) {
        return HttpResponse::bad_request(e);
    }
    if let Err(e) = st.persist_workspace() {
        return HttpResponse::bad_request(e);
    }
    st.refresh_derived();
    let lid = st.project.lines[line_idx].id.clone();
    let msg = format!("(Mock) Generated voice WAV for '{lid}'");
    st.status_message = msg.clone();
    HttpResponse::ok_json(&st.ok_response_json(msg))
}

pub fn synthesize_voice_for_line_with_undo(
    st: &mut WebStudioState,
    line_idx: usize,
    push_undo: bool,
) -> Result<String, String> {
    let line = st
        .project
        .lines
        .get(line_idx)
        .cloned()
        .ok_or_else(|| format!("line_idx {line_idx} out of bounds"))?;
    if line.subtitle_only {
        return Err("subtitle_only line does not require voice audio".to_string());
    }
    let (seq, rel_path, abs_path) = loop {
        let seq = st.history.allocate_asset_seq();
        let rel = format!("audio/mock/{}_mock_{seq:04}.wav", line.id);
        let abs = st.workspace_dir.join(&rel);
        if st.is_demo || !abs.exists() {
            break (seq, rel, abs);
        }
    };
    let seed = seed_for_tag(&format!("{}:{}:{}:{seq}", line.id, line.speaker, line.text));
    let text_sha = sha256_bytes(line.text.as_bytes());
    let prev = if push_undo {
        Some(st.project.clone())
    } else {
        None
    };

    let fref = if st.is_demo {
        FileRef {
            path: rel_path.clone(),
            sha256: sha256_bytes(format!("demo_voice:{seed}").as_bytes()),
        }
    } else {
        synthesize_mock_voice_wav(&abs_path, seed, 1.8)?;
        FileRef::from_file(&abs_path, rel_path.clone()).map_err(|e| format!("{e}"))?
    };

    if let Some(l) = st.project.lines.get_mut(line_idx) {
        l.audio = Some(fref);
        l.audio_text_sha256 = Some(text_sha);
    }
    if let Some(prev_proj) = prev {
        st.history
            .push_undo(format!("(Mock) Generate voice: {}", line.id), prev_proj);
    }
    Ok(rel_path)
}

fn handle_bgm_mock(state: &Arc<Mutex<WebStudioState>>) -> HttpResponse {
    let mut st = lock_state(state);
    if !st.project_loaded {
        return HttpResponse::bad_request("no loaded project");
    }
    if st.project.chapter.shot_ids.is_empty() {
        return HttpResponse::bad_request("chapter has no shots for BGM");
    }

    let prev = st.project.clone();
    let mut generated = 0usize;

    if st.project.chapter.bgm_regions.is_empty() {
        let first_id = st.project.chapter.shot_ids[0].clone();
        let last_id = st
            .project
            .chapter
            .shot_ids
            .last()
            .cloned()
            .unwrap_or_else(|| first_id.clone());
        let last_dur = st
            .project
            .shot(&last_id)
            .map(|s| s.duration_frames)
            .unwrap_or(24);
        let (seq, rel, abs) = loop {
            let seq = st.history.allocate_asset_seq();
            let rel = format!("audio/mock/bgm_{seq:04}.wav");
            let abs = st.workspace_dir.join(&rel);
            if st.is_demo || !abs.exists() {
                break (seq, rel, abs);
            }
        };
        let seed = seed_for_tag(&format!("bgm:{}:{seq}", st.project.chapter.id));
        let fref = if st.is_demo {
            FileRef {
                path: rel,
                sha256: sha256_bytes(format!("demo_bgm:{seed}").as_bytes()),
            }
        } else {
            if let Err(e) = synthesize_mock_bgm_wav(&abs, seed) {
                return HttpResponse::bad_request(e);
            }
            match FileRef::from_file(&abs, rel) {
                Ok(f) => f,
                Err(e) => return HttpResponse::bad_request(format!("{e}")),
            }
        };
        st.project.chapter.bgm_regions.push(BgmRegion {
            id: format!("bgm_mock_{seq:04}"),
            audio: fref,
            start: ShotAnchor {
                shot_id: first_id,
                offset_frames: 0,
            },
            end: ShotAnchor {
                shot_id: last_id,
                offset_frames: last_dur,
            },
            source_in_ms: 0,
            source_out_ms: None,
            candidate_id: None,
            gain_db: -6.0,
            duck_db: -6.0,
            fade_in_ms: 500,
            fade_out_ms: 800,
        });
        generated = 1;
    } else {
        let mut unique_paths = BTreeSet::new();
        for reg in &st.project.chapter.bgm_regions {
            unique_paths.insert(reg.audio.path.clone());
        }
        if st.is_demo {
            generated = unique_paths.len();
        } else {
            let mut replacement_refs: BTreeMap<String, FileRef> = BTreeMap::new();
            for orig in &unique_paths {
                let (seq, rel, abs) = loop {
                    let seq = st.history.allocate_asset_seq();
                    let rel = format!("audio/mock/bgm_{seq:04}.wav");
                    let abs = st.workspace_dir.join(&rel);
                    if !abs.exists() {
                        break (seq, rel, abs);
                    }
                };
                let seed = seed_for_tag(&format!("{orig}:{seq}"));
                if let Err(e) = synthesize_mock_bgm_wav(&abs, seed) {
                    return HttpResponse::bad_request(e);
                }
                let fref = match FileRef::from_file(&abs, rel) {
                    Ok(f) => f,
                    Err(e) => return HttpResponse::bad_request(format!("{e}")),
                };
                replacement_refs.insert(orig.clone(), fref);
                generated += 1;
            }
            for reg in &mut st.project.chapter.bgm_regions {
                if let Some(fref) = replacement_refs.get(&reg.audio.path) {
                    reg.audio = fref.clone();
                }
            }
        }
    }

    st.history.push_undo("(Mock) Generate BGM".to_string(), prev);
    if let Err(e) = st.persist_workspace() {
        return HttpResponse::bad_request(e);
    }
    st.refresh_derived();
    let msg = format!("(Mock) Generated BGM ({generated} track(s))");
    st.status_message = msg.clone();
    HttpResponse::ok_json(&st.ok_response_json(msg))
}
