//! 4-step frame-anchored repair REST handlers (`/api/repair/*`) and strict `FinalMaster` /
//! `DraftPreview` chapter export handlers (`/api/export/*`).

use crate::api_media_repair::{lock_state, req_str, req_u32, req_usize};
use crate::http::{HttpRequest, HttpResponse};
use crate::state::{
    copy_into_subdir_if_external, resolve_workspace_path, seed_for_tag, synth_style,
    AnchorCandidateView, AnchorExtractionSnapshot, WebExportSummary, WebStudioState,
};
use serde_json::{json, Value};
use std::fs;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use vcue_core::{
    acknowledge_seam_warning_for_take_v4, allocate_next_candidate_take_id,
    apply_adopt_repair_candidate_in_memory, export_v4_chapter_for_part, mark_seam_reviewed,
    merge_detached_splice_in_memory, plan_repair_id_for_upsert, run_repair_splice_detached,
    validate_repair_keyframe_on_disk, ExportMode,
};
use vcue_model::{FileRef, RepairAfter};
use vcue_splice::{
    extract_anchor_candidates_with_in_frame, find_ffmpeg_bin, synthesize_repair_bridge_mp4,
    write_rgb_png, DEFAULT_OVERLAP_FRAMES, MAX_OVERLAP_FRAMES, MIN_OVERLAP_FRAMES,
};

pub(crate) fn try_route(
    req: &HttpRequest,
    state: &Arc<Mutex<WebStudioState>>,
) -> Option<HttpResponse> {
    match req.path.as_str() {
        "/api/repair/anchors" => Some(handle_repair_anchors(req, state)),
        "/api/repair/splice" => Some(handle_repair_splice(req, state)),
        "/api/repair/seam-check" => Some(handle_repair_seam_check(req, state)),
        "/api/repair/ack-warning" => Some(handle_repair_ack_warning(req, state)),
        "/api/repair/adopt" => Some(handle_repair_adopt(req, state)),
        "/api/export" => Some(handle_export(req, state, None)),
        "/api/export/final" => Some(handle_export(req, state, Some(false))),
        "/api/export/draft" => Some(handle_export(req, state, Some(true))),
        _ => None,
    }
}

fn handle_repair_anchors(req: &HttpRequest, state: &Arc<Mutex<WebStudioState>>) -> HttpResponse {
    let body = match req.json_body() {
        Ok(b) => b,
        Err(e) => return HttpResponse::bad_request(e),
    };
    let shot_idx = match req_usize(&body, "shot_idx") {
        Ok(i) => i,
        Err(e) => return HttpResponse::bad_request(e),
    };
    let defect_start = match req_u32(&body, "defect_start") {
        Ok(v) => v,
        Err(e) => return HttpResponse::bad_request(e),
    };
    let defect_end = match req_u32(&body, "defect_end") {
        Ok(v) => v,
        Err(e) => return HttpResponse::bad_request(e),
    };

    let mut st = lock_state(state);
    if !st.project_loaded {
        return HttpResponse::bad_request("no loaded project");
    }
    let Some(shot_id) = st.project.chapter.shot_ids.get(shot_idx).cloned() else {
        return HttpResponse::bad_request(format!("shot_idx {shot_idx} out of bounds"));
    };
    let Some(shot) = st.project.shot(&shot_id).cloned() else {
        return HttpResponse::bad_request(format!("unknown shot '{shot_id}'"));
    };
    let Some(base_take_id) = shot.selected_take_id.clone() else {
        return HttpResponse::bad_request("shot has no selected base take");
    };
    let Some(take) = st.project.take(&base_take_id).cloned() else {
        return HttpResponse::bad_request(format!("unknown take '{base_take_id}'"));
    };
    let video_path = resolve_workspace_path(&st.workspace_dir, &take.video.path);
    if !video_path.is_file() {
        return HttpResponse::bad_request(format!("video file missing: {}", take.video.path));
    }
    let ffmpeg = match find_ffmpeg_bin() {
        Ok(p) => p,
        Err(e) => return HttpResponse::bad_request(format!("ffmpeg unavailable: {e}")),
    };

    let fps = st.project.chapter.fps.max(1);
    let total_frames = take.frame_count.max(shot.duration_frames);
    let (before_frames, after_frames) = match extract_anchor_candidates_with_in_frame(
        &ffmpeg,
        &video_path,
        fps,
        take.in_frame,
        defect_start,
        defect_end,
        total_frames,
        320,
        180,
    ) {
        Ok(pair) => pair,
        Err(e) => return HttpResponse::bad_request(format!("anchor extraction failed: {e}")),
    };

    let anchor_dir = st.workspace_dir.join(".vcue_web_anchors");
    if let Err(e) = fs::create_dir_all(&anchor_dir) {
        return HttpResponse::bad_request(format!("failed to create anchor dir: {e}"));
    }

    let mut before_views = Vec::with_capacity(before_frames.len());
    let mut rec_before = None;
    for cand in &before_frames {
        let fname = format!("{}_before_{:05}.png", take.id, cand.frame_index);
        let out_path = anchor_dir.join(&fname);
        if let Err(e) = write_rgb_png(&out_path, &cand.frame) {
            return HttpResponse::bad_request(format!("failed to write anchor PNG: {e}"));
        }
        if cand.recommended {
            rec_before = Some(cand.frame_index);
        }
        before_views.push(AnchorCandidateView {
            frame: cand.frame_index,
            url: format!("/api/media/.vcue_web_anchors/{fname}"),
            recommended: cand.recommended,
        });
    }

    let mut after_views = Vec::with_capacity(after_frames.len());
    let mut rec_after = None;
    for cand in &after_frames {
        let fname = format!("{}_after_{:05}.png", take.id, cand.frame_index);
        let out_path = anchor_dir.join(&fname);
        if let Err(e) = write_rgb_png(&out_path, &cand.frame) {
            return HttpResponse::bad_request(format!("failed to write anchor PNG: {e}"));
        }
        if cand.recommended {
            rec_after = Some(cand.frame_index);
        }
        after_views.push(AnchorCandidateView {
            frame: cand.frame_index,
            url: format!("/api/media/.vcue_web_anchors/{fname}"),
            recommended: cand.recommended,
        });
    }

    let snap = AnchorExtractionSnapshot {
        shot_id: shot.id.clone(),
        base_take_id: take.id.clone(),
        defect_start,
        defect_end,
        before: before_views,
        after: after_views,
        recommended_before: rec_before,
        recommended_after: rec_after,
    };
    st.last_anchors = Some(snap.clone());
    let msg = format!(
        "Extracted {} before and {} after anchor candidates",
        snap.before.len(),
        snap.after.len()
    );
    st.status_message = msg.clone();
    HttpResponse::ok_json(&json!({
        "ok": true,
        "message": msg,
        "anchors": snap,
        "state": st.to_state_json(),
    }))
}

fn handle_repair_splice(req: &HttpRequest, state: &Arc<Mutex<WebStudioState>>) -> HttpResponse {
    let body = match req.json_body() {
        Ok(b) => b,
        Err(e) => return HttpResponse::bad_request(e),
    };
    let shot_idx = match req_usize(&body, "shot_idx") {
        Ok(i) => i,
        Err(e) => return HttpResponse::bad_request(e),
    };
    let defect_start = match req_u32(&body, "defect_start") {
        Ok(v) => v,
        Err(e) => return HttpResponse::bad_request(e),
    };
    let defect_end = match req_u32(&body, "defect_end") {
        Ok(v) => v,
        Err(e) => return HttpResponse::bad_request(e),
    };
    let before_anchor = match req_u32(&body, "before_anchor") {
        Ok(v) => v,
        Err(e) => return HttpResponse::bad_request(e),
    };
    let keep_after = body
        .get("keep_after")
        .and_then(Value::as_bool)
        .unwrap_or(true);
    let instruction = body
        .get("instruction")
        .and_then(Value::as_str)
        .unwrap_or("Frame-anchored repair splice")
        .to_string();
    let mock_bridge = body
        .get("mock_bridge")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    let candidate_path_opt = body
        .get("candidate_path")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToOwned::to_owned);
    let keyframe_path_opt = body
        .get("keyframe_path")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToOwned::to_owned);

    let mut st = lock_state(state);
    if !st.project_loaded || st.is_demo {
        return HttpResponse::bad_request("repair splice requires a loaded real workspace");
    }
    let Some(shot_id) = st.project.chapter.shot_ids.get(shot_idx).cloned() else {
        return HttpResponse::bad_request(format!("shot_idx {shot_idx} out of bounds"));
    };
    let Some(shot) = st.project.shot(&shot_id).cloned() else {
        return HttpResponse::bad_request(format!("unknown shot '{shot_id}'"));
    };
    let Some(base_take_id) = shot.selected_take_id.clone() else {
        return HttpResponse::bad_request("shot has no selected base take");
    };
    let Some(base_take) = st.project.take(&base_take_id).cloned() else {
        return HttpResponse::bad_request(format!("unknown base take '{base_take_id}'"));
    };

    let total_frames = base_take.frame_count.max(shot.duration_frames);
    let defect = [defect_start, defect_end];
    let after_opt = if keep_after {
        match req_u32(&body, "after_anchor") {
            Ok(af) => Some(af),
            Err(e) => return HttpResponse::bad_request(e),
        }
    } else {
        None
    };

    let after = if let Some(af) = after_opt {
        RepairAfter::KeepAfter { frame: af }
    } else {
        let Some(kf_str) = keyframe_path_opt else {
            return HttpResponse::bad_request(
                "RegenerateToCut requires a real on-disk 'keyframe_path' PNG",
            );
        };
        let ws = st.workspace_dir.clone();
        let kf_abs = resolve_workspace_path(&ws, &kf_str);
        let rel_norm = kf_abs
            .strip_prefix(&ws)
            .map(|r| r.to_string_lossy().replace('\\', "/"))
            .unwrap_or_else(|_| kf_str.replace('\\', "/"));
        if rel_norm.starts_with("sheets/") || rel_norm.contains("/sheets/") {
            return HttpResponse::bad_request(
                "character sheet PNGs cannot be used as repair keyframes",
            );
        }
        let (abs_kf, rel_kf) =
            match copy_into_subdir_if_external(&ws, &mut st.history, &kf_abs, "keyframes") {
                Ok(v) => v,
                Err(e) => return HttpResponse::bad_request(e),
            };
        let fref = match FileRef::from_file(&abs_kf, rel_kf) {
            Ok(f) => f,
            Err(e) => return HttpResponse::bad_request(format!("keyframe hash failed: {e}")),
        };
        if let Err(e) = validate_repair_keyframe_on_disk(&ws, &fref) {
            return HttpResponse::bad_request(e);
        }
        RepairAfter::RegenerateToCut { keyframe: fref }
    };

    let report = if mock_bridge {
        let ws = st.workspace_dir.clone();
        let base_video = resolve_workspace_path(&ws, &base_take.video.path);
        if !base_video.is_file() {
            return HttpResponse::bad_request(format!(
                "base take video missing: {}",
                base_take.video.path
            ));
        }
        let overlap = (DEFAULT_OVERLAP_FRAMES as u32)
            .clamp(MIN_OVERLAP_FRAMES as u32, MAX_OVERLAP_FRAMES as u32);
        let (repair_id, candidate_take_id) = {
            let WebStudioState {
                ref project,
                ref mut history,
                ..
            } = *st;
            let rid = plan_repair_id_for_upsert(
                project,
                history,
                &shot.id,
                &base_take.id,
                defect,
                before_anchor,
                &after,
            );
            let cid = allocate_next_candidate_take_id(&ws, project, history, &rid);
            (rid, cid)
        };
        let span_len = match after_opt {
            Some(af) => af.saturating_sub(before_anchor),
            None => total_frames.saturating_sub(before_anchor),
        }
        .max(overlap);
        let seed = seed_for_tag(&format!("{}:{}:{}", shot.id, candidate_take_id, before_anchor));
        let work_dir = ws
            .join("work")
            .join(format!("mock_bridge_{}_{}", shot.id, seed % 100_000));
        let _ = fs::create_dir_all(&work_dir);
        let bridge_mp4 = work_dir.join("bridge.mp4");

        if let Err(e) = synthesize_repair_bridge_mp4(
            &base_video,
            before_anchor,
            after_opt,
            span_len,
            overlap,
            seed,
            synth_style(shot.quality_tier),
            &bridge_mp4,
        ) {
            let _ = fs::remove_dir_all(&work_dir);
            return HttpResponse::bad_request(format!("mock bridge synthesis failed: {e}"));
        }
        let rel_bridge = bridge_mp4
            .strip_prefix(&ws)
            .map(|p| p.to_string_lossy().replace('\\', "/"))
            .unwrap_or_else(|_| bridge_mp4.to_string_lossy().into_owned());

        let detached = run_repair_splice_detached(
            &ws,
            &st.project,
            &shot.id,
            &base_take.id,
            &repair_id,
            defect,
            before_anchor,
            after,
            &instruction,
            &rel_bridge,
            "default",
            &candidate_take_id,
            true,
            None,
        );
        let _ = fs::remove_dir_all(&work_dir);
        let detached = match detached {
            Ok(d) => d,
            Err(e) => return HttpResponse::bad_request(e),
        };
        let old_project = st.project.clone();
        let old_history = st.history.clone();
        let merged = {
            let WebStudioState { ref mut project, ref mut history, .. } = *st;
            merge_detached_splice_in_memory(project, history, detached)
        };
        match merged {
            Ok(r) => {
                if let Err(e) = st.persist_workspace() {
                    st.project = old_project;
                    st.history = old_history;
                    return HttpResponse::bad_request(e);
                }
                r
            }
            Err(e) => return HttpResponse::bad_request(e),
        }
    } else {
        let Some(cand_str) = candidate_path_opt else {
            return HttpResponse::bad_request("specify 'candidate_path' or set 'mock_bridge': true");
        };
        st.record_media_file_dir(&cand_str);
        let ws = st.workspace_dir.clone();
        let (_abs, rel) = match copy_into_subdir_if_external(
            &ws, &mut st.history, &PathBuf::from(&cand_str), "media/candidates",
        ) {
            Ok(v) => v,
            Err(e) => return HttpResponse::bad_request(e),
        };
        let (repair_id, candidate_take_id) = {
            let WebStudioState { ref project, ref mut history, .. } = *st;
            let rid = plan_repair_id_for_upsert(
                project, history, &shot.id, &base_take.id, defect, before_anchor, &after,
            );
            let cid = allocate_next_candidate_take_id(&ws, project, history, &rid);
            (rid, cid)
        };
        let detached = match run_repair_splice_detached(
            &ws, &st.project, &shot.id, &base_take.id, &repair_id, defect, before_anchor, after,
            &instruction, &rel, "default", &candidate_take_id, true, None,
        ) {
            Ok(d) => d,
            Err(e) => return HttpResponse::bad_request(e),
        };
        let old_project = st.project.clone();
        let old_history = st.history.clone();
        let merged = {
            let WebStudioState { ref mut project, ref mut history, .. } = *st;
            merge_detached_splice_in_memory(project, history, detached)
        };
        match merged {
            Ok(r) => {
                if let Err(e) = st.persist_workspace() {
                    st.project = old_project;
                    st.history = old_history;
                    return HttpResponse::bad_request(e);
                }
                r
            }
            Err(e) => return HttpResponse::bad_request(e),
        }
    };

    st.refresh_derived();
    let msg = format!(
        "Built repair candidate '{}' under '{}' (seam_passed={})",
        report.candidate_take_id, report.repair_id, report.seam_passed
    );
    st.status_message = msg.clone();
    HttpResponse::ok_json(&json!({
        "ok": true,
        "message": msg,
        "report": report,
        "state": st.to_state_json(),
    }))
}

fn handle_repair_seam_check(req: &HttpRequest, state: &Arc<Mutex<WebStudioState>>) -> HttpResponse {
    let body = match req.json_body() {
        Ok(b) => b,
        Err(e) => return HttpResponse::bad_request(e),
    };
    let repair_id = match req_str(&body, "repair_id") {
        Ok(s) => s.to_string(),
        Err(e) => return HttpResponse::bad_request(e),
    };
    let take_id = match req_str(&body, "take_id") {
        Ok(s) => s.to_string(),
        Err(e) => return HttpResponse::bad_request(e),
    };
    let which = match req_str(&body, "which") {
        Ok(s) => s.to_ascii_lowercase(),
        Err(e) => return HttpResponse::bad_request(e),
    };
    let is_after = match which.as_str() {
        "before" => false,
        "after" => true,
        _ => return HttpResponse::bad_request("field 'which' must be 'before' or 'after'"),
    };

    let mut st = lock_state(state);
    if !st.project_loaded {
        return HttpResponse::bad_request("no loaded project");
    }
    let progress = if st.is_demo {
        let Some(sha) = st.project.take(&take_id).map(|t| t.video.sha256.clone()) else {
            return HttpResponse::bad_request(format!("unknown take '{take_id}'"));
        };
        if is_after {
            st.history.mark_after_checked_for_hash(&repair_id, &take_id, &sha);
        } else {
            st.history.mark_before_checked_for_hash(&repair_id, &take_id, &sha);
        }
        st.history.seam_progress_for_hash(&repair_id, &take_id, &sha)
    } else {
        let ws = st.workspace_dir.clone();
        let WebStudioState {
            ref project,
            ref mut history,
            ..
        } = *st;
        match mark_seam_reviewed(&ws, project, history, &repair_id, &take_id, is_after) {
            Ok(p) => p,
            Err(e) => return HttpResponse::bad_request(e),
        }
    };

    st.refresh_derived();
    let msg = format!("Marked {which} seam reviewed for '{take_id}'");
    st.status_message = msg.clone();
    HttpResponse::ok_json(&json!({
        "ok": true,
        "message": msg,
        "progress": progress,
        "state": st.to_state_json(),
    }))
}

fn handle_repair_ack_warning(req: &HttpRequest, state: &Arc<Mutex<WebStudioState>>) -> HttpResponse {
    let body = match req.json_body() {
        Ok(b) => b,
        Err(e) => return HttpResponse::bad_request(e),
    };
    let repair_id = match req_str(&body, "repair_id") {
        Ok(s) => s.to_string(),
        Err(e) => return HttpResponse::bad_request(e),
    };
    let take_id = match req_str(&body, "take_id") {
        Ok(s) => s.to_string(),
        Err(e) => return HttpResponse::bad_request(e),
    };

    let mut st = lock_state(state);
    if !st.project_loaded {
        return HttpResponse::bad_request("no loaded project");
    }
    if st.is_demo {
        let Some(sha) = st.project.take(&take_id).map(|t| t.video.sha256.clone()) else {
            return HttpResponse::bad_request(format!("unknown take '{take_id}'"));
        };
        st.history
            .acknowledge_seam_warning_for_hash(&repair_id, &take_id, &sha);
    } else {
        let ws = st.workspace_dir.clone();
        let WebStudioState {
            ref project,
            ref mut history,
            ..
        } = *st;
        if let Err(e) =
            acknowledge_seam_warning_for_take_v4(&ws, project, history, &repair_id, &take_id)
        {
            return HttpResponse::bad_request(e);
        }
    }

    st.refresh_derived();
    let msg = format!("Acknowledged seam warning for '{take_id}'");
    st.status_message = msg.clone();
    HttpResponse::ok_json(&st.ok_response_json(msg))
}

fn handle_repair_adopt(req: &HttpRequest, state: &Arc<Mutex<WebStudioState>>) -> HttpResponse {
    let body = match req.json_body() {
        Ok(b) => b,
        Err(e) => return HttpResponse::bad_request(e),
    };
    let repair_id = match req_str(&body, "repair_id") {
        Ok(s) => s.to_string(),
        Err(e) => return HttpResponse::bad_request(e),
    };
    let take_id = match req_str(&body, "take_id") {
        Ok(s) => s.to_string(),
        Err(e) => return HttpResponse::bad_request(e),
    };

    let mut st = lock_state(state);
    if !st.project_loaded {
        return HttpResponse::bad_request("no loaded project");
    }
    if let Some(shot_idx) = body.get("shot_idx").and_then(Value::as_u64).map(|v| v as usize) {
        if let Some(expected_shot) = st.project.chapter.shot_ids.get(shot_idx) {
            if let Some(cand) = st.project.take(&take_id) {
                if &cand.shot_id != expected_shot {
                    return HttpResponse::bad_request(format!(
                        "candidate take '{take_id}' belongs to shot '{}', not '{expected_shot}'",
                        cand.shot_id
                    ));
                }
            }
        }
    }

    if st.is_demo {
        let Some(rep) = st.project.repair(&repair_id).cloned() else {
            return HttpResponse::bad_request(format!("unknown repair '{repair_id}'"));
        };
        let Some(cand) = st.project.take(&take_id).cloned() else {
            return HttpResponse::bad_request(format!("unknown take '{take_id}'"));
        };
        if let Err(e) = st.history.can_adopt_take(&rep, &cand) {
            return HttpResponse::bad_request(e);
        }
        let prev = st.project.clone();
        st.history.push_undo(format!("Adopt candidate: {take_id}"), prev);
        if let Some(s) = st.project.shot_mut(&cand.shot_id) {
            s.selected_take_id = Some(take_id.clone());
        }
        if let Some(r) = st.project.repair_mut(&repair_id) {
            r.chosen_take_id = Some(take_id.clone());
        }
    } else {
        let ws = st.workspace_dir.clone();
        let old_project = st.project.clone();
        let old_history = st.history.clone();
        let res = {
            let WebStudioState { ref mut project, ref mut history, .. } = *st;
            apply_adopt_repair_candidate_in_memory(&ws, project, history, &repair_id, &take_id, false)
        };
        if let Err(e) = res {
            return HttpResponse::bad_request(e);
        }
        if let Err(e) = st.persist_workspace() {
            st.project = old_project;
            st.history = old_history;
            return HttpResponse::bad_request(e);
        }
    }

    st.refresh_derived();
    let msg = format!("Adopted repair candidate '{take_id}' (original preserved)");
    st.status_message = msg.clone();
    HttpResponse::ok_json(&st.ok_response_json(msg))
}

fn sanitize_export_filename(raw: Option<&str>, default_name: &str) -> Result<String, String> {
    let name = raw
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or(default_name);
    if name.contains('/') || name.contains('\\') || name.contains("..") || name.contains('\0') {
        return Err(format!("invalid export filename '{name}'"));
    }
    if name.to_ascii_lowercase().ends_with(".mp4") {
        Ok(name.to_string())
    } else {
        Ok(format!("{name}.mp4"))
    }
}

fn part_slug(part: &str) -> String {
    let digits: String = part.chars().filter(|c| c.is_ascii_digit()).collect();
    if !digits.is_empty() {
        return format!("part_{digits}");
    }
    let ascii: String = part
        .chars()
        .map(|c| if c.is_ascii_alphanumeric() { c.to_ascii_lowercase() } else { '_' })
        .collect();
    let trimmed = ascii.trim_matches('_');
    if trimmed.is_empty() {
        "part".to_string()
    } else {
        format!("part_{trimmed}")
    }
}

fn handle_export(
    req: &HttpRequest,
    state: &Arc<Mutex<WebStudioState>>,
    forced_draft: Option<bool>,
) -> HttpResponse {
    let body = match req.json_body() {
        Ok(b) => b,
        Err(e) => return HttpResponse::bad_request(e),
    };
    let is_draft = match forced_draft {
        Some(v) => v,
        None => match body
            .get("mode")
            .and_then(Value::as_str)
            .map(|s| s.trim().to_ascii_lowercase())
            .as_deref()
        {
            Some("draft") | Some("draft_preview") | Some("preview") => true,
            Some("final") | Some("final_master") | None | Some("") => false,
            Some(other) => {
                return HttpResponse::bad_request(format!(
                    "unknown export mode '{other}' (expected 'draft' or 'final')"
                ));
            }
        },
    };
    let part_filter = body
        .get("part")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToOwned::to_owned);

    let default_name = match (&part_filter, is_draft) {
        (Some(p), true) => format!("chapter_draft_preview_{}.mp4", part_slug(p)),
        (Some(p), false) => format!("chapter_export_{}.mp4", part_slug(p)),
        (None, true) => "chapter_draft_preview.mp4".to_string(),
        (None, false) => "chapter_export.mp4".to_string(),
    };
    let out_name = match sanitize_export_filename(
        body.get("out_name").and_then(Value::as_str),
        &default_name,
    ) {
        Ok(n) => n,
        Err(e) => return HttpResponse::bad_request(e),
    };

    let (ws, project_snap) = {
        let mut st = lock_state(state);
        if !st.project_loaded {
            st.export_summary = None;
            return HttpResponse::bad_request("no loaded project to export");
        }
        (st.workspace_dir.clone(), st.project.clone())
    };

    let out_mp4 = ws.join("exports").join(&out_name);
    let mode = if is_draft {
        ExportMode::DraftPreview
    } else {
        ExportMode::FinalMaster
    };
    let res = export_v4_chapter_for_part(
        &ws,
        &project_snap,
        &out_mp4,
        mode,
        false,
        part_filter.as_deref(),
        None,
    );

    let mut st = lock_state(state);
    match res {
        Ok(report) => {
            let media_url = format!("/api/media/exports/{out_name}");
            let mode_str = if is_draft {
                "draft_preview"
            } else {
                "final_master"
            };
            st.export_summary = Some(WebExportSummary {
                output_mp4: report.output_mp4.to_string_lossy().into_owned(),
                media_url: media_url.clone(),
                master_wav: report.master_wav.to_string_lossy().into_owned(),
                total_frames: report.total_frames,
                probed_frames: report.probed_frames,
                voice_count: report.voice_count,
                bgm_count: report.bgm_count,
                verified_ok: report.verified_ok,
                mode: mode_str.to_string(),
                has_mock_assets: report.has_mock_assets,
                unapproved_shots: report.unapproved_shots.clone(),
            });
            let msg = st.i18n.tf("status.export_done", &[("path", &out_name)]);
            st.status_message = msg.clone();
            HttpResponse::ok_json(&json!({
                "ok": true,
                "message": msg,
                "media_url": media_url,
                "report": report,
                "state": st.to_state_json(),
            }))
        }
        Err(e) => {
            st.export_summary = None;
            HttpResponse::bad_request(e)
        }
    }
}
