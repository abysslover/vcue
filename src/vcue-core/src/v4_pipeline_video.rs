//! Video shot and repair bridge stage executors (`VideoShot`, `VideoRepairBridge`)
//! for `v4_pipeline`.

use crate::v4_keyframe_ops::validate_shot_ready_for_video_tier;
use crate::v4_pipeline::{StageItemOutcome, StageRunReport, StageRunRequest};
use crate::v4_pipeline_backends::{
    allocate_unique_drop_video_take, allocate_unique_mock_bridge_rel,
    allocate_unique_mock_video_take, collect_shot_negative_prompts, collect_shot_recipe_inputs,
    collect_shot_recipe_inputs_for_tier, copy_drop_file_to_workspace, deterministic_seed,
    emit_comfyui_dry_run_ticket, file_ref_for_rel, find_drop_matches_any_key,
    load_or_default_dispatcher, resolve_drop_dir, resolve_workspace_path, slugify_id,
    tier_to_repair_engine, tier_to_synth_style,
};
use crate::v4_pipeline_stages::target_shot_ids;
use crate::v4_repair::create_repair_and_splice_candidate_merging_disk;
use crate::v4_workspace_merge::{load_v4_workspace_for_merge, save_v4_workspace_pair_merging_disk};
use std::path::Path;
use vcue_job::{
    ComfyUiPayloadRequest, LocalFileDropResolver, ModelBackendKind, ModelCatalog, ModelStage,
};
use vcue_model::{QualityTier, Recipe, Repair, RepairAfter, Take, TakeOrigin};
use vcue_splice::{
    find_ffmpeg_bin, probe_video_info, synthesize_repair_bridge_mp4, synthesize_shot_mp4,
    SynthVisualSpec,
};

pub(crate) fn run_stage_video_shots(
    root: &Path,
    req: &StageRunRequest,
    catalog: &ModelCatalog,
    backend: ModelBackendKind,
) -> Result<StageRunReport, String> {
    let (mut project, mut history, base_project, base_sha) = load_v4_workspace_for_merge(root)?;
    let shot_ids = target_shot_ids(&project, req.shot_id.as_deref(), req.max_items)?;
    let pre_snapshot = base_project.clone();
    let mut mutated = false;
    let mut items = Vec::new();
    let mut tickets_emitted = Vec::new();
    let mut skipped_count = 0usize;
    let mut warnings = Vec::new();
    let resolver = LocalFileDropResolver::new(resolve_drop_dir(root, catalog));

    for sid in &shot_ids {
        let Some(shot) = project.shot(sid).cloned() else {
            continue;
        };
        let tier = req.tier_override.unwrap_or(shot.quality_tier);
        validate_shot_ready_for_video_tier(&shot, tier)?;
        if tier == QualityTier::Draft && !shot.is_first_frame_ready_for_final_video() {
            warnings.push(format!(
                "초안 영상: 샷 '{}'에 승인된 첫 프레임이 없습니다 (표준/하이라이트 생성 전 승인 필요)",
                shot.id
            ));
        }
        let profile = catalog
            .profile(ModelStage::VideoShot, tier)
            .ok_or_else(|| format!("missing VideoShot profile for tier '{}'", tier.as_str()))?;

        match backend {
            ModelBackendKind::MockSynthetic => {
                let candidate_count = if tier == QualityTier::Highlight {
                    profile.candidates_per_run.clamp(2, 2)
                } else {
                    1
                };
                let cap_w = project.chapter.width.max(64) & !1;
                let cap_h = project.chapter.height.max(64) & !1;
                let w = if profile.width >= 16 {
                    (profile.width & !1).min(cap_w)
                } else {
                    cap_w
                };
                let h = if profile.height >= 16 {
                    (profile.height & !1).min(cap_h)
                } else {
                    cap_h
                };
                let fps = project.chapter.fps.max(1);
                let frames = shot.duration_frames.max(1);
                let recipe_inputs =
                    collect_shot_recipe_inputs_for_tier(&project, &shot.id, Some(tier));
                let prompt = format!(
                    "{}: {}",
                    shot.title.replace('\u{00B7}', " "),
                    shot.direction.replace('\u{00B7}', " ")
                );

                let mut produced_files = Vec::new();
                let mut produced_take_ids = Vec::new();
                let mut best_take_id: Option<String> = None;

                for cidx in 0..candidate_count {
                    let seed =
                        deterministic_seed(&shot.id, tier, (cidx as u64).saturating_add(100));
                    let (take_id, rel) =
                        allocate_unique_mock_video_take(root, &project, &mut history, &shot.id, tier);
                    let abs = root.join(&rel);
                    let spec = SynthVisualSpec::new(
                        w,
                        h,
                        fps,
                        frames,
                        seed,
                        tier_to_synth_style(tier),
                        format!("{} [{} #{}]", shot.id, tier.as_str(), cidx + 1),
                    );
                    synthesize_shot_mp4(&abs, &spec)
                        .map_err(|e| format!("synthesize video shot '{}': {e}", shot.id))?;
                    let video_ref = file_ref_for_rel(root, &rel)?;

                    let take = Take {
                        id: take_id.clone(),
                        shot_id: shot.id.clone(),
                        origin: TakeOrigin::Generated,
                        video: video_ref,
                        in_frame: 0,
                        frame_count: frames,
                        parent_take_id: None,
                        repair_id: None,
                        recipe: Some(Recipe {
                            engine: profile.model_id.clone(),
                            workflow_sha: profile.workflow_sha.clone(),
                            prompt: prompt.clone(),
                            seed,
                            inputs: recipe_inputs.clone(),
                            steps: None, role_inputs: Vec::new(),
                        }),
                        quality_tier: Some(tier),
                        first_frame_sha256: shot.current_first_frame_sha256(),
                    };
                    project
                        .append_take(take)
                        .map_err(|e| format!("append synthesized take '{take_id}': {e}"))?;
                    best_take_id = Some(take_id.clone());
                    produced_files.push(rel);
                    produced_take_ids.push(take_id);
                }

                if let Some(best_id) = best_take_id {
                    if let Some(shot_mut) = project.shot_mut(&shot.id) {
                        shot_mut.selected_take_id = Some(best_id);
                    }
                    mutated = true;
                }

                items.push(StageItemOutcome {
                    target_id: shot.id.clone(),
                    stage: ModelStage::VideoShot,
                    tier,
                    backend,
                    produced_files,
                    produced_take_ids,
                    ticket_path: None,
                    prefilter_passed: None,
                    note: format!(
                        "{} 등급 영상 {}개 후보 생성 ({}x{} {}f)",
                        tier.label_ko(),
                        candidate_count,
                        w,
                        h,
                        frames
                    ),
                });
            }
            ModelBackendKind::LocalFileDrop => {
                let matches = find_drop_matches_any_key(
                    &resolver,
                    &[shot.id.clone()],
                    ModelStage::VideoShot,
                    tier,
                )?;
                if matches.is_empty() {
                    skipped_count += 1;
                    warnings.push(format!(
                        "드롭 파일 없음: shot='{}' stage=video_shot tier={}",
                        shot.id,
                        tier.as_str()
                    ));
                    continue;
                }
                let ffmpeg = find_ffmpeg_bin().map_err(|e| format!("locate ffmpeg: {e}"))?;
                let mut produced_files = Vec::new();
                let mut produced_take_ids = Vec::new();
                let mut latest_take_id: Option<String> = None;

                for df in &matches {
                    let (take_id, rel) =
                        allocate_unique_drop_video_take(root, &project, &mut history, &shot.id, tier);
                    let video_ref = copy_drop_file_to_workspace(root, &mut history, &df.path, &rel)?;
                    let saved_rel = video_ref.path.clone();
                    let info = probe_video_info(&ffmpeg, &root.join(&saved_rel))
                        .map_err(|e| format!("probe dropped mp4 '{}': {e}", df.file_name))?;
                    let frame_count = info.frame_count.max(1);
                    let take = Take {
                        id: take_id.clone(),
                        shot_id: shot.id.clone(),
                        origin: TakeOrigin::Imported,
                        video: video_ref,
                        in_frame: 0,
                        frame_count,
                        parent_take_id: None,
                        repair_id: None,
                        recipe: None,
                        quality_tier: Some(tier),
                        first_frame_sha256: shot.current_first_frame_sha256(),
                    };
                    project
                        .append_take(take)
                        .map_err(|e| format!("append dropped take '{take_id}': {e}"))?;
                    latest_take_id = Some(take_id.clone());
                    produced_files.push(saved_rel);
                    produced_take_ids.push(take_id);
                }

                if let Some(best_id) = latest_take_id {
                    let probed_frames = project
                        .take(&best_id)
                        .map(|t| t.frame_count)
                        .unwrap_or(shot.duration_frames);
                    if probed_frames != shot.duration_frames {
                        warnings.push(format!(
                            "shot '{}': take '{}' duration {}f differs from planned shot duration {}f; planned duration preserved",
                            shot.id, best_id, probed_frames, shot.duration_frames
                        ));
                    }
                    if let Some(shot_mut) = project.shot_mut(&shot.id) {
                        shot_mut.selected_take_id = Some(best_id);
                    }
                    mutated = true;
                }
                items.push(StageItemOutcome {
                    target_id: shot.id.clone(),
                    stage: ModelStage::VideoShot,
                    tier,
                    backend,
                    produced_files,
                    produced_take_ids,
                    ticket_path: None,
                    prefilter_passed: None,
                    note: format!("로컬 드롭 영상 {}개 반영", matches.len()),
                });
            }
            ModelBackendKind::ComfyUiWorkflow => {
                let dispatcher = load_or_default_dispatcher(root)?;
                let payload_req = ComfyUiPayloadRequest {
                    shot_id: Some(shot.id.clone()),
                    prompt: format!(
                        "{}: {}",
                        shot.title.replace('\u{00B7}', " "),
                        shot.direction.replace('\u{00B7}', " ")
                    ),
                    negative_prompt: collect_shot_negative_prompts(&project, &shot.id),
                    seed: deterministic_seed(&shot.id, tier, 100),
                    frame_count: shot.duration_frames,
                    inputs: collect_shot_recipe_inputs_for_tier(&project, &shot.id, Some(tier)),
                };
                let stem = format!("video_{}_{}", shot.id, tier.as_str());
                let (ticket_rel, ticket) = emit_comfyui_dry_run_ticket(
                    root,
                    catalog,
                    &dispatcher,
                    ModelStage::VideoShot,
                    tier,
                    &payload_req,
                    None,
                    None,
                    &stem,
                )?;
                tickets_emitted.push(ticket_rel.clone());
                items.push(StageItemOutcome {
                    target_id: shot.id.clone(),
                    stage: ModelStage::VideoShot,
                    tier,
                    backend,
                    produced_files: Vec::new(),
                    produced_take_ids: Vec::new(),
                    ticket_path: Some(ticket_rel),
                    prefilter_passed: None,
                    note: ticket.note,
                });
            }
            ModelBackendKind::ExternalCli => unreachable!(),
        }
    }

    if mutated {
        history.push_undo("샷 영상 생성 단계 실행", pre_snapshot);
        history.tag_last_undo_created_media(&project);
        save_v4_workspace_pair_merging_disk(root, Some(&base_project), base_sha.as_deref(), &mut project, &mut history)?;
    }

    Ok(StageRunReport {
        stage: ModelStage::VideoShot,
        backend,
        executed_count: items.len(),
        skipped_count,
        tickets_emitted,
        items,
        prefilter: None,
        warnings,
    })
}

pub(crate) fn run_stage_repair_bridge(
    root: &Path,
    req: &StageRunRequest,
    catalog: &ModelCatalog,
    backend: ModelBackendKind,
) -> Result<StageRunReport, String> {
    let (mut project, mut history, mut base_project, mut base_sha) =
        load_v4_workspace_for_merge(root)?;
    let mut repairs: Vec<Repair> = project
        .repairs
        .iter()
        .filter(|r| r.chosen_take_id.is_none())
        .filter(|r| match req.shot_id.as_deref() {
            None => true,
            Some(sid) => project
                .take(&r.base_take_id)
                .is_some_and(|t| t.shot_id == sid),
        })
        .cloned()
        .collect();
    if let Some(limit) = req.max_items {
        repairs.truncate(limit);
    }

    let mut items = Vec::new();
    let mut tickets_emitted = Vec::new();
    let mut skipped_count = 0usize;
    let mut warnings = Vec::new();
    let resolver = LocalFileDropResolver::new(resolve_drop_dir(root, catalog));

    if repairs.is_empty() {
        warnings.push("진행 중인 미채택 수선(Repair) 항목이 없습니다".to_string());
    }

    for repair in &repairs {
        let Some(base_take) = project.take(&repair.base_take_id).cloned() else {
            skipped_count += 1;
            continue;
        };
        let Some(shot) = project.shot(&base_take.shot_id).cloned() else {
            skipped_count += 1;
            continue;
        };
        let tier = req.tier_override.unwrap_or(shot.quality_tier);
        let (engine, overlap_frames) = tier_to_repair_engine(tier);

        match backend {
            ModelBackendKind::MockSynthetic => {
                let base_abs = resolve_workspace_path(root, &base_take.video.path);
                let (after_frame, repair_frames) = match &repair.after {
                    RepairAfter::KeepAfter { frame } => {
                        (Some(*frame), frame.saturating_sub(repair.before_frame))
                    }
                    RepairAfter::RegenerateToCut { .. } => {
                        (None, base_take.frame_count.saturating_sub(repair.before_frame))
                    }
                };
                let seed = deterministic_seed(
                    &repair.id,
                    tier,
                    repair.candidate_take_ids.len() as u64 + 1,
                );
                let bridge_rel =
                    allocate_unique_mock_bridge_rel(root, &mut history, &repair.id, tier);
                synthesize_repair_bridge_mp4(
                    &base_abs,
                    repair.before_frame,
                    after_frame,
                    repair_frames,
                    overlap_frames,
                    seed,
                    tier_to_synth_style(tier),
                    &root.join(&bridge_rel),
                )
                .map_err(|e| format!("synthesize repair bridge '{}': {e}", repair.id))?;

                let (build_rep, new_sha) = create_repair_and_splice_candidate_merging_disk(
                    root,
                    Some(&base_project),
                    base_sha.as_deref(),
                    &mut project,
                    &mut history,
                    &shot.id,
                    &repair.base_take_id,
                    repair.defect,
                    repair.before_frame,
                    repair.after.clone(),
                    &repair.instruction,
                    &bridge_rel,
                    engine,
                    false,
                )?;
                base_sha = Some(new_sha);
                base_project = project.clone();
                let exit_note = match &build_rep.exit_seam {
                    Some(ex) => format!(", exit={:.1}dB", ex.min_overlap_psnr_db),
                    None => String::new(),
                };
                items.push(StageItemOutcome {
                    target_id: repair.id.clone(),
                    stage: ModelStage::VideoRepairBridge,
                    tier,
                    backend,
                    produced_files: vec![bridge_rel],
                    produced_take_ids: vec![build_rep.candidate_take_id.clone()],
                    ticket_path: None,
                    prefilter_passed: None,
                    note: format!(
                        "수선 브리지 합성/접합 완료 ({}, entry={:.1}dB{})",
                        build_rep.candidate_take_id,
                        build_rep.entry_seam.min_overlap_psnr_db,
                        exit_note
                    ),
                });
            }
            ModelBackendKind::LocalFileDrop => {
                let matches = find_drop_matches_any_key(
                    &resolver,
                    &[shot.id.clone(), repair.id.clone()],
                    ModelStage::VideoRepairBridge,
                    tier,
                )?;
                let Some(df) = matches.last() else {
                    skipped_count += 1;
                    warnings.push(format!(
                        "드롭 파일 없음: shot='{}' stage=video_repair_bridge tier={}",
                        shot.id,
                        tier.as_str()
                    ));
                    continue;
                };
                let bridge_rel = format!(
                    "media/candidates/drop_bridge_{}_{}.mp4",
                    slugify_id(&repair.id),
                    tier.as_str()
                );
                let bridge_ref =
                    copy_drop_file_to_workspace(root, &mut history, &df.path, &bridge_rel)?;
                let (build_rep, new_sha) = create_repair_and_splice_candidate_merging_disk(
                    root,
                    Some(&base_project),
                    base_sha.as_deref(),
                    &mut project,
                    &mut history,
                    &shot.id,
                    &repair.base_take_id,
                    repair.defect,
                    repair.before_frame,
                    repair.after.clone(),
                    &repair.instruction,
                    &bridge_ref.path,
                    engine,
                    false,
                )?;
                base_sha = Some(new_sha);
                base_project = project.clone();
                items.push(StageItemOutcome {
                    target_id: repair.id.clone(),
                    stage: ModelStage::VideoRepairBridge,
                    tier,
                    backend,
                    produced_files: vec![bridge_ref.path],
                    produced_take_ids: vec![build_rep.candidate_take_id],
                    ticket_path: None,
                    prefilter_passed: None,
                    note: format!("로컬 드롭 브리지 접합 완료: {}", df.file_name),
                });
            }
            ModelBackendKind::ComfyUiWorkflow => {
                let dispatcher = load_or_default_dispatcher(root)?;
                let mut inputs = collect_shot_recipe_inputs(&project, &shot.id);
                inputs.push(base_take.video.clone());
                let payload_req = ComfyUiPayloadRequest {
                    shot_id: Some(shot.id.clone()),
                    prompt: repair.instruction.replace('\u{00B7}', " "),
                    negative_prompt: collect_shot_negative_prompts(&project, &shot.id),
                    seed: deterministic_seed(&repair.id, tier, 1),
                    frame_count: base_take.frame_count.saturating_sub(repair.before_frame),
                    inputs,
                };
                let stem = format!("repair_{}_{}", repair.id, tier.as_str());
                let (ticket_rel, ticket) = emit_comfyui_dry_run_ticket(
                    root,
                    catalog,
                    &dispatcher,
                    ModelStage::VideoRepairBridge,
                    tier,
                    &payload_req,
                    None,
                    None,
                    &stem,
                )?;
                tickets_emitted.push(ticket_rel.clone());
                items.push(StageItemOutcome {
                    target_id: repair.id.clone(),
                    stage: ModelStage::VideoRepairBridge,
                    tier,
                    backend,
                    produced_files: Vec::new(),
                    produced_take_ids: Vec::new(),
                    ticket_path: Some(ticket_rel),
                    prefilter_passed: None,
                    note: ticket.note,
                });
            }
            ModelBackendKind::ExternalCli => unreachable!(),
        }
    }

    Ok(StageRunReport {
        stage: ModelStage::VideoRepairBridge,
        backend,
        executed_count: items.len(),
        skipped_count,
        tickets_emitted,
        items,
        prefilter: None,
        warnings,
    })
}
