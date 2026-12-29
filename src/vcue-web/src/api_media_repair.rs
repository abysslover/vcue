//! Canonicalized workspace media streaming (`/api/media/*` with `206 Partial Content`
//! Range support and strict `403` traversal guard) and video take import/mock/batch/approve
//! endpoints (delegates 4-step repair and export endpoints to `api_repair`).

use crate::api_edit::{resolve_shot_from_body, synthesize_voice_for_line_with_undo};
use crate::api_repair;
use crate::http::{
    mime_for_path, percent_decode, serve_file_with_range, HttpRequest, HttpResponse,
};
use crate::state::{
    copy_into_subdir_if_external, parse_tier, seed_for_tag, synth_style, WebStudioState,
};
use serde_json::{json, Value};
use std::fs;
use std::path::{Component, Path, PathBuf};
use std::sync::{Arc, Mutex};
use vcue_core::{
    apply_approve_selected_take_verified_in_memory, collect_shot_recipe_inputs_for_tier,
    validate_shot_ready_for_video_tier,
};
use vcue_job::{plan_production_phase, ModelStage, ProductionPhase};
use vcue_model::{sha256_bytes, FileRef, FourViews, QualityTier, Recipe, Take, TakeOrigin};
use vcue_splice::{
    find_ffmpeg_bin, probe_video_info, synthesize_four_view_sheet_pngs, synthesize_keyframe_png,
    synthesize_shot_mp4, SynthVisualSpec, PROXY_HEIGHT, PROXY_WIDTH,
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
        "/api/video/import" => Some(handle_video_import(req, state)),
        "/api/video/mock-shot" => Some(handle_video_mock_shot(req, state)),
        "/api/video/batch-tier" => Some(handle_video_batch_tier(req, state)),
        "/api/video/approve" => Some(handle_video_approve(req, state)),
        "/api/video/select-take" => Some(handle_video_select_take(req, state)),
        _ => api_repair::try_route(req, state),
    }
}

pub(crate) fn lock_state(
    state: &Arc<Mutex<WebStudioState>>,
) -> std::sync::MutexGuard<'_, WebStudioState> {
    state.lock().unwrap_or_else(|e| e.into_inner())
}

pub(crate) fn req_u32(body: &Value, key: &str) -> Result<u32, String> {
    body.get(key)
        .and_then(Value::as_u64)
        .map(|v| v as u32)
        .ok_or_else(|| format!("missing or invalid integer field '{key}'"))
}

pub(crate) fn req_str<'a>(body: &'a Value, key: &str) -> Result<&'a str, String> {
    body.get(key)
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| format!("missing required string field '{key}'"))
}

/// Strictly canonicalized workspace media streaming with `206 Partial Content` Range support.
/// Rejects any `..` traversal or symlink escape outside `workspace_dir` with HTTP `403`.
pub fn handle_media_get(req: &HttpRequest, state: &Arc<Mutex<WebStudioState>>) -> HttpResponse {
    let Some(raw_rel) = req.raw_path.strip_prefix("/api/media/") else {
        return HttpResponse::not_found("invalid media path");
    };
    let decoded = match percent_decode(raw_rel) {
        Ok(s) => s,
        Err(e) => return HttpResponse::forbidden(format!("invalid media path encoding: {e}")),
    };
    if decoded.is_empty()
        || decoded.starts_with('/')
        || decoded.starts_with('\\')
        || decoded.contains('\0')
        || decoded.contains('\\')
    {
        return HttpResponse::forbidden("forbidden media path");
    }
    let rel_path = Path::new(&decoded);
    for comp in rel_path.components() {
        match comp {
            Component::Normal(_) => {}
            _ => return HttpResponse::forbidden("path traversal forbidden"),
        }
    }

    let workspace_dir = {
        let st = lock_state(state);
        st.workspace_dir.clone()
    };
    let Ok(canon_ws) = fs::canonicalize(&workspace_dir) else {
        return HttpResponse::not_found("workspace directory unavailable");
    };
    let candidate = workspace_dir.join(rel_path);
    let canon_target = match fs::canonicalize(&candidate) {
        Ok(p) => p,
        Err(_) => return HttpResponse::not_found(format!("media not found: {decoded}")),
    };
    if !canon_target.starts_with(&canon_ws) {
        return HttpResponse::forbidden("media path escapes workspace boundary");
    }
    if !canon_target.is_file() {
        return HttpResponse::not_found(format!("media is not a file: {decoded}"));
    }

    let mime = mime_for_path(&canon_target);
    let is_head = req.method == "HEAD";
    serve_file_with_range(&canon_target, mime, req.header("range"), is_head)
}

fn take_duration_warning(playable_frames: u32, planned_frames: u32) -> Option<String> {
    if playable_frames != planned_frames {
        Some(format!(
            "take duration {playable_frames}f differs from planned shot duration {planned_frames}f; planned duration preserved"
        ))
    } else {
        None
    }
}

fn handle_video_import(req: &HttpRequest, state: &Arc<Mutex<WebStudioState>>) -> HttpResponse {
    let body = match req.json_body() {
        Ok(b) => b,
        Err(e) => return HttpResponse::bad_request(e),
    };
    let src_str = match req_str(&body, "src_path") {
        Ok(s) => s,
        Err(e) => return HttpResponse::bad_request(e),
    };

    let mut st = lock_state(state);
    if !st.project_loaded {
        return HttpResponse::bad_request("no loaded project");
    }
    if st.is_demo {
        return HttpResponse::bad_request("cannot import video files in demo mode");
    }
    let (_, shot_id) = match resolve_shot_from_body(&st, &body) {
        Ok(v) => v,
        Err(e) => return HttpResponse::bad_request(e),
    };
    let Some(shot) = st.project.shot(&shot_id).cloned() else {
        return HttpResponse::bad_request(format!("unknown shot '{shot_id}'"));
    };
    st.record_media_file_dir(src_str);

    let ws = st.workspace_dir.clone();
    let (abs, rel) = match copy_into_subdir_if_external(
        &ws,
        &mut st.history,
        &PathBuf::from(src_str),
        "media/takes",
    ) {
        Ok(v) => v,
        Err(e) => return HttpResponse::bad_request(e),
    };
    let fref = match FileRef::from_file(&abs, rel.clone()) {
        Ok(f) => f,
        Err(e) => return HttpResponse::bad_request(format!("failed to hash video MP4: {e}")),
    };
    let probed_frames = find_ffmpeg_bin()
        .ok()
        .and_then(|ff| probe_video_info(&ff, &abs).ok())
        .map(|info| info.frame_count)
        .filter(|&n| n > 0)
        .unwrap_or(shot.duration_frames.max(1));

    let take_id = {
        let WebStudioState {
            ref project,
            ref mut history,
            ..
        } = *st;
        loop {
            let seq = history.allocate_take_seq(project);
            let cand = format!("{}_import_{seq:04}", shot.id);
            if project.take(&cand).is_none() {
                break cand;
            }
        }
    };
    let prev = st.project.clone();
    let take = Take {
        id: take_id.clone(),
        shot_id: shot.id.clone(),
        origin: TakeOrigin::Imported,
        video: fref,
        in_frame: 0,
        frame_count: probed_frames,
        parent_take_id: None,
        repair_id: None,
        recipe: None,
        quality_tier: Some(shot.quality_tier),
        first_frame_sha256: shot.current_first_frame_sha256(),
    };
    if let Err(e) = st.project.append_take(take) {
        return HttpResponse::bad_request(format!("failed to register take: {e}"));
    }
    if let Some(s) = st.project.shot_mut(&shot.id) {
        s.selected_take_id = Some(take_id.clone());
    }
    st.history
        .push_undo(format!("Import video: {take_id}"), prev);
    { let r = &mut *st; r.history.tag_last_undo_created_media(&r.project); }
    if let Err(e) = st.persist_workspace() {
        return HttpResponse::bad_request(e);
    }
    st.refresh_derived();
    let warning = take_duration_warning(probed_frames, shot.duration_frames);
    let msg = match &warning {
        Some(w) => format!(
            "Imported video for '{}': {rel} ({probed_frames}f) - warning: {w}",
            shot.title
        ),
        None => format!(
            "Imported video for '{}': {rel} ({probed_frames}f)",
            shot.title
        ),
    };
    st.status_message = msg.clone();
    HttpResponse::ok_json(&json!({
        "ok": true,
        "message": msg,
        "warning": warning,
        "state": st.to_state_json(),
    }))
}

fn synthesize_shot_take_inner(
    st: &mut WebStudioState,
    shot_id: &str,
    tier: QualityTier,
) -> Result<String, String> {
    let shot = st
        .project
        .shot(shot_id)
        .cloned()
        .ok_or_else(|| format!("unknown shot '{shot_id}'"))?;
    validate_shot_ready_for_video_tier(&shot, tier)?;
    let (take_seq, take_id, rel) = loop {
        let seq = st.history.allocate_take_seq(&st.project);
        let tid = format!("take_{}_{}_mock_{seq:04}", shot.id, tier.as_str());
        let rel = format!("media/takes/{tid}.mp4");
        if st.project.take(&tid).is_none() && (st.is_demo || !st.workspace_dir.join(&rel).exists())
        {
            break (seq, tid, rel);
        }
    };
    let fps = st.project.chapter.fps.max(1);
    let frames = shot.duration_frames.max(12);
    let seed = seed_for_tag(&format!("shot:{}:{}:{take_seq}", shot.id, tier.as_str()));

    let video_ref = if st.is_demo {
        FileRef {
            path: rel,
            sha256: sha256_bytes(format!("demo_take:{take_id}:{seed}").as_bytes()),
        }
    } else {
        let abs = st.workspace_dir.join(&rel);
        let (sw, sh) = match tier {
            QualityTier::Draft => (320, 180),
            QualityTier::Standard => (480, 270),
            QualityTier::Highlight => (PROXY_WIDTH, PROXY_HEIGHT),
        };
        let spec = SynthVisualSpec::new(
            sw,
            sh,
            fps,
            frames,
            seed,
            synth_style(tier),
            format!("{} [{}]", shot.id, tier.as_str()),
        );
        synthesize_shot_mp4(&abs, &spec).map_err(|e| format!("{e}"))?;
        FileRef::from_file(&abs, rel).map_err(|e| format!("{e}"))?
    };

    let inputs = collect_shot_recipe_inputs_for_tier(&st.project, &shot.id, Some(tier));

    let new_take = Take {
        id: take_id.clone(),
        shot_id: shot.id.clone(),
        origin: TakeOrigin::Generated,
        quality_tier: Some(tier),
        video: video_ref,
        in_frame: 0,
        frame_count: frames,
        parent_take_id: None,
        repair_id: None,
        recipe: Some(Recipe {
            engine: format!("mock_synthetic_{}", tier.as_str()),
            workflow_sha: format!("vcue_mock_v1_{}", tier.as_str()),
            prompt: shot.direction.clone(),
            seed,
            inputs,
            steps: None, role_inputs: Vec::new(),
        }),
        first_frame_sha256: shot.current_first_frame_sha256(),
    };

    st.project
        .append_take(new_take)
        .map_err(|e| format!("{e}"))?;
    if let Some(s) = st.project.shot_mut(&shot.id) {
        s.selected_take_id = Some(take_id.clone());
    }
    Ok(take_id)
}

fn handle_video_mock_shot(req: &HttpRequest, state: &Arc<Mutex<WebStudioState>>) -> HttpResponse {
    let body = match req.json_body() {
        Ok(b) => b,
        Err(e) => return HttpResponse::bad_request(e),
    };

    let mut st = lock_state(state);
    if !st.project_loaded {
        return HttpResponse::bad_request("no loaded project");
    }
    let (_, shot_id) = match resolve_shot_from_body(&st, &body) {
        Ok(v) => v,
        Err(e) => return HttpResponse::bad_request(e),
    };
    let Some(shot) = st.project.shot(&shot_id).cloned() else {
        return HttpResponse::bad_request(format!("unknown shot '{shot_id}'"));
    };
    let tier = body
        .get("tier")
        .and_then(Value::as_str)
        .and_then(parse_tier)
        .unwrap_or(shot.quality_tier);

    let prev = st.project.clone();
    let tid = match synthesize_shot_take_inner(&mut st, &shot_id, tier) {
        Ok(t) => t,
        Err(e) => return HttpResponse::bad_request(e),
    };
    st.history.push_undo(
        format!("(Mock) Generate {} video: {}", tier.as_str(), shot.title),
        prev,
    );
    { let r = &mut *st; r.history.tag_last_undo_created_media(&r.project); }
    if let Err(e) = st.persist_workspace() {
        return HttpResponse::bad_request(e);
    }
    st.refresh_derived();
    let msg = format!(
        "(Mock) Generated {} video for '{}' (take {tid})",
        tier.as_str(),
        shot.title
    );
    st.status_message = msg.clone();
    HttpResponse::ok_json(&st.ok_response_json(msg))
}

fn handle_video_batch_tier(req: &HttpRequest, state: &Arc<Mutex<WebStudioState>>) -> HttpResponse {
    let body = match req.json_body() {
        Ok(b) => b,
        Err(e) => return HttpResponse::bad_request(e),
    };
    let tier_str = body
        .get("tier")
        .and_then(Value::as_str)
        .unwrap_or("Draft");
    let Some(tier) = parse_tier(tier_str) else {
        return HttpResponse::bad_request(format!("invalid tier '{tier_str}'"));
    };
    let phase = match tier {
        QualityTier::Draft => ProductionPhase::DraftPass,
        QualityTier::Standard => ProductionPhase::StandardFillPass,
        QualityTier::Highlight => ProductionPhase::HighlightHeroPass,
    };

    let mut st = lock_state(state);
    if !st.project_loaded {
        return HttpResponse::bad_request("no loaded project");
    }
    let plan = plan_production_phase(&st.project, &st.model_catalog, phase);
    if plan.jobs.is_empty() {
        st.refresh_derived();
        let msg = format!("(Mock) {} batch: no additional targets needed", tier.as_str());
        st.status_message = msg.clone();
        return HttpResponse::ok_json(&st.ok_response_json(msg));
    }

    let mut blocked_reasons = Vec::new();
    for job in &plan.jobs {
        if job.stage == ModelStage::VideoShot {
            if let Some(ref sid) = job.shot_id {
                if let Some(shot) = st.project.shot(sid) {
                    if let Err(e) = validate_shot_ready_for_video_tier(shot, job.tier) {
                        blocked_reasons.push(e);
                    }
                }
            }
        }
    }
    if !blocked_reasons.is_empty() {
        return HttpResponse::bad_request(format!(
            "cannot run {} video batch: {}",
            tier.as_str(),
            blocked_reasons.join("; ")
        ));
    }

    let prev = st.project.clone();
    let mut created_videos = 0usize;
    let mut created_voices = 0usize;
    let mut created_sheets = 0usize;
    let mut created_keyframes = 0usize;

    for job in &plan.jobs {
        match job.stage {
            ModelStage::TtsVoice => {
                if let Some(ref lid) = job.line_id {
                    if let Some(idx) = st.project.lines.iter().position(|l| &l.id == lid) {
                        if synthesize_voice_for_line_with_undo(&mut st, idx, false).is_ok() {
                            created_voices += 1;
                        }
                    }
                }
            }
            ModelStage::CharacterSheet4View => {
                if let Some(ref sid) = job.sheet_id {
                    if let Some(sheet) = st.project.sheet(sid).cloned() {
                        let seq = st.history.allocate_asset_seq();
                        let stem = format!("{}_mock_{seq:04}", sheet.id);
                        let seed = seed_for_tag(&format!("{}:{seq}", sheet.id));
                        let views_res = if st.is_demo {
                            let mk = |a: &str| FileRef {
                                path: format!("sheets/mock/{stem}_{a}.png"),
                                sha256: sha256_bytes(format!("{stem}:{a}").as_bytes()),
                            };
                            Ok(FourViews {
                                face: sheet.views.face.clone(),
                                front: Some(mk("front")),
                                left: Some(mk("left")),
                                right: Some(mk("right")),
                                back: Some(mk("back")),
                            })
                        } else {
                            let dir = st.workspace_dir.join("sheets").join("mock");
                            synthesize_four_view_sheet_pngs(&dir, &stem, seed, synth_style(job.tier))
                                .map_err(|e| format!("{e}"))
                                .and_then(|p| {
                                    let mk = |abs: &Path, a: &str| {
                                        FileRef::from_file(abs, format!("sheets/mock/{stem}_{a}.png"))
                                            .map_err(|e| format!("{e}"))
                                    };
                                    Ok(FourViews {
                                        face: sheet.views.face.clone(),
                                        front: Some(mk(&p.front, "front")?),
                                        left: Some(mk(&p.left, "left")?),
                                        right: Some(mk(&p.right, "right")?),
                                        back: Some(mk(&p.back, "back")?),
                                    })
                                })
                        };
                        if let Ok(views) = views_res {
                            if st
                                .project
                                .update_sheet_preserving_locked(
                                    &sheet.id,
                                    views,
                                    sheet.forbid.clone(),
                                    None,
                                )
                                .is_ok()
                            {
                                created_sheets += 1;
                            }
                        }
                    }
                }
            }
            ModelStage::ShotKeyframe => {
                if let Some(ref sid) = job.shot_id {
                    let seq = st.history.allocate_asset_seq();
                    let rel = format!("keyframes/mock/{sid}_{}_mock_{seq:04}.png", job.tier.as_str());
                    if !st.is_demo {
                        let abs = st.workspace_dir.join(&rel);
                        let seed = seed_for_tag(&format!("kf:{sid}:{seq}"));
                        if synthesize_keyframe_png(
                            &abs,
                            PROXY_WIDTH,
                            PROXY_HEIGHT,
                            seed,
                            synth_style(job.tier),
                        )
                        .is_ok()
                        {
                            created_keyframes += 1;
                        }
                    } else {
                        created_keyframes += 1;
                    }
                }
            }
            ModelStage::VideoShot => {
                if let Some(ref sid) = job.shot_id {
                    if synthesize_shot_take_inner(&mut st, sid, job.tier).is_ok() {
                        created_videos += 1;
                    }
                }
            }
            _ => {}
        }
    }

    st.history
        .push_undo(format!("(Mock) Batch pass: {}", tier.as_str()), prev);
    { let r = &mut *st; r.history.tag_last_undo_created_media(&r.project); }
    if let Err(e) = st.persist_workspace() {
        return HttpResponse::bad_request(e);
    }
    st.refresh_derived();
    let msg = format!(
        "(Mock) Batch {} pass complete (video {created_videos}, voice {created_voices}, sheets {created_sheets}, keyframes {created_keyframes})",
        tier.as_str()
    );
    st.status_message = msg.clone();
    HttpResponse::ok_json(&st.ok_response_json(msg))
}

fn handle_video_select_take(req: &HttpRequest, state: &Arc<Mutex<WebStudioState>>) -> HttpResponse {
    let body = match req.json_body() {
        Ok(b) => b,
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
    let (_, shot_id) = match resolve_shot_from_body(&st, &body) {
        Ok(v) => v,
        Err(e) => return HttpResponse::bad_request(e),
    };
    let Some(take) = st.project.take(&take_id) else {
        return HttpResponse::bad_request(format!("unknown take_id '{take_id}'"));
    };
    if take.shot_id != shot_id {
        return HttpResponse::bad_request(format!(
            "take '{take_id}' belongs to shot '{}', not '{shot_id}'",
            take.shot_id
        ));
    }

    let take_playable = take.frame_count;
    let planned_frames = st
        .project
        .shot(&shot_id)
        .map(|s| s.duration_frames)
        .unwrap_or(take_playable);

    let prev = st.project.clone();
    if let Some(s) = st.project.shot_mut(&shot_id) {
        s.selected_take_id = Some(take_id.clone());
    }
    st.history
        .push_undo(format!("Select take: {shot_id} -> {take_id}"), prev);
    if let Err(e) = st.persist_workspace() {
        return HttpResponse::bad_request(e);
    }
    st.refresh_derived();
    let warning = take_duration_warning(take_playable, planned_frames);
    let msg = match &warning {
        Some(w) => format!("Selected take '{take_id}' for shot '{shot_id}' - warning: {w}"),
        None => format!("Selected take '{take_id}' for shot '{shot_id}'"),
    };
    st.status_message = msg.clone();
    HttpResponse::ok_json(&json!({
        "ok": true,
        "message": msg,
        "warning": warning,
        "state": st.to_state_json(),
    }))
}

fn handle_video_approve(req: &HttpRequest, state: &Arc<Mutex<WebStudioState>>) -> HttpResponse {
    let body = match req.json_body() {
        Ok(b) => b,
        Err(e) => return HttpResponse::bad_request(e),
    };
    let take_override = body
        .get("take_id")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToOwned::to_owned);
    let expected_take_id = body
        .get("expected_take_id")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToOwned::to_owned);

    let mut st = lock_state(state);
    if !st.project_loaded {
        return HttpResponse::bad_request("no loaded project");
    }
    if !st.is_demo {
        if let Err(e) = st.try_reload_if_project_changed_on_disk() {
            return HttpResponse::bad_request(e);
        }
    }
    let (_, shot_id) = match resolve_shot_from_body(&st, &body) {
        Ok(v) => v,
        Err(e) => return HttpResponse::bad_request(e),
    };

    if take_override.is_none() {
        if let Some(ref expected) = expected_take_id {
            let current_selected = st
                .project
                .shot(&shot_id)
                .and_then(|s| s.selected_take_id.as_deref());
            if current_selected != Some(expected.as_str()) {
                let cur_label = current_selected.unwrap_or("(none)");
                return HttpResponse::bad_request(format!(
                    "cannot approve shot '{shot_id}': screen showed take '{expected}' but current selected take is '{cur_label}'; review the updated take first"
                ));
            }
        }
    }

    let old_project = st.project.clone();
    let old_history = st.history.clone();

    if let Some(ref tid) = take_override {
        let Some(t) = st.project.take(tid) else {
            return HttpResponse::bad_request(format!("unknown take_id '{tid}'"));
        };
        if t.shot_id != shot_id {
            return HttpResponse::bad_request(format!(
                "take '{tid}' belongs to shot '{}', not '{shot_id}'",
                t.shot_id
            ));
        }
        if let Some(s) = st.project.shot_mut(&shot_id) {
            s.selected_take_id = Some(tid.clone());
        }
    }

    let approved_id = if st.is_demo {
        let sel = st
            .project
            .shot(&shot_id)
            .and_then(|s| s.selected_take_id.clone());
        let Some(sel_id) = sel else {
            st.project = old_project;
            return HttpResponse::bad_request("shot has no selected take to approve");
        };
        let prev = st.project.clone();
        st.history
            .push_undo(format!("Approve shot: {shot_id} ({sel_id})"), prev);
        if let Some(s) = st.project.shot_mut(&shot_id) {
            s.approved_take_id = Some(sel_id.clone());
        }
        sel_id
    } else {
        let workspace_dir = st.workspace_dir.clone();
        let res = {
            let WebStudioState {
                ref mut project,
                ref mut history,
                ..
            } = *st;
            apply_approve_selected_take_verified_in_memory(
                &workspace_dir,
                project,
                history,
                &shot_id,
            )
        };
        let (id, changed) = match res {
            Ok(v) => v,
            Err(e) => {
                st.project = old_project;
                st.history = old_history;
                return HttpResponse::bad_request(e);
            }
        };
        if changed || take_override.is_some() {
            if let Err(e) = st.persist_workspace() {
                st.project = old_project;
                st.history = old_history;
                return HttpResponse::bad_request(e);
            }
        }
        id
    };

    st.refresh_derived();
    let warning = st
        .project
        .shot(&shot_id)
        .and_then(|s| {
            st.project
                .take(&approved_id)
                .and_then(|t| take_duration_warning(t.frame_count, s.duration_frames))
        });
    let msg = match &warning {
        Some(w) => format!("Approved shot '{shot_id}' (take {approved_id}) - warning: {w}"),
        None => format!("Approved shot '{shot_id}' (take {approved_id})"),
    };
    st.status_message = msg.clone();
    HttpResponse::ok_json(&json!({
        "ok": true,
        "message": msg,
        "warning": warning,
        "state": st.to_state_json(),
    }))
}
