//! Audio, 4-view sheet, and keyframe stage executors (`TtsVoice`, `BgmMusic`,
//! `CharacterSheet4View`, `ShotKeyframe`) for `v4_pipeline`.

use crate::v4_keyframe_ops::attach_shot_first_frame;
use crate::v4_pipeline::{StageItemOutcome, StageRunReport, StageRunRequest};
use crate::v4_pipeline_audio::{synthesize_bgm_wav, synthesize_voice_line_wav};
use crate::v4_pipeline_backends::{
    allocate_unique_mock_bgm_rel, allocate_unique_mock_keyframe_rel,
    allocate_unique_mock_sheet_stem, allocate_unique_mock_voice_rel,
    collect_shot_negative_prompts, collect_shot_recipe_inputs, copy_drop_file_to_workspace,
    deterministic_seed, emit_comfyui_dry_run_ticket, file_ref_for_rel, find_drop_matches_any_key,
    load_or_default_dispatcher, resolve_drop_dir, slugify_id, tier_to_prefilter_tier,
    tier_to_synth_style,
};
use crate::v4_workspace_merge::{load_v4_workspace_for_merge, save_v4_workspace_pair_merging_disk};
use std::collections::BTreeSet;
use std::path::Path;
use vcue_audio::{
    AudioPrefilterEvaluator, AudioPrefilterThresholds, DspBaselineEvaluator, PrefilterTargetKind,
};
use vcue_job::{
    ComfyUiPayloadRequest, LocalFileDropResolver, ModelBackendKind, ModelCatalog, ModelStage,
};
use vcue_model::{
    sha256_bytes, BgmRegion, FourViews, ProjectV4, QualityTier, Recipe, ShotAnchor,
};
use vcue_splice::{synthesize_four_view_sheet_pngs, synthesize_keyframe_png};

pub(crate) fn target_shot_ids(
    project: &ProjectV4,
    shot_filter: Option<&str>,
    max_items: Option<usize>,
) -> Result<Vec<String>, String> {
    if let Some(sid) = shot_filter {
        if project.shot(sid).is_none() {
            return Err(format!("unknown shot_id '{sid}'"));
        }
        return Ok(vec![sid.to_string()]);
    }
    let mut ids: Vec<String> = project.chapter.shot_ids.clone();
    for s in &project.shots {
        if !ids.contains(&s.id) {
            ids.push(s.id.clone());
        }
    }
    if let Some(limit) = max_items {
        ids.truncate(limit);
    }
    Ok(ids)
}

fn highest_tier_for_line(project: &ProjectV4, line_id: &str) -> QualityTier {
    let mut best: Option<QualityTier> = None;
    for shot in &project.shots {
        if shot.lines.iter().any(|lr| lr.line_id == line_id) {
            best = match best {
                None => Some(shot.quality_tier),
                Some(prev) if shot.quality_tier.rank() > prev.rank() => Some(shot.quality_tier),
                Some(prev) => Some(prev),
            };
        }
    }
    best.unwrap_or(QualityTier::Standard)
}

fn highest_tier_for_sheet(project: &ProjectV4, sheet_id: &str) -> QualityTier {
    let mut best: Option<QualityTier> = None;
    for shot in &project.shots {
        if shot.sheet_ids.iter().any(|sid| sid == sheet_id) {
            best = match best {
                None => Some(shot.quality_tier),
                Some(prev) if shot.quality_tier.rank() > prev.rank() => Some(shot.quality_tier),
                Some(prev) => Some(prev),
            };
        }
    }
    best.unwrap_or(QualityTier::Standard)
}

fn pick_default_bgm_shot_id(project: &ProjectV4, shot_filter: Option<&str>) -> Option<String> {
    if let Some(sid) = shot_filter {
        return Some(sid.to_string());
    }
    for sid in &project.chapter.shot_ids {
        if let Some(shot) = project.shot(sid) {
            let is_quiet_peak = shot.direction.contains("조용한 정점")
                || shot.direction.contains("무언")
                || shot.direction.contains("must_review");
            if !is_quiet_peak {
                return Some(shot.id.clone());
            }
        }
    }
    project.chapter.shot_ids.first().cloned()
}

pub(crate) fn run_stage_tts(
    root: &Path,
    req: &StageRunRequest,
    catalog: &ModelCatalog,
    backend: ModelBackendKind,
) -> Result<StageRunReport, String> {
    let (mut project, mut history, base_project, base_sha) = load_v4_workspace_for_merge(root)?;
    let shots = target_shot_ids(&project, req.shot_id.as_deref(), None)?;
    let mut line_ids: Vec<String> = Vec::new();
    let mut seen = BTreeSet::new();
    if req.shot_id.is_some() {
        for sid in &shots {
            if let Some(shot) = project.shot(sid) {
                for lr in &shot.lines {
                    if project.line(&lr.line_id).is_some_and(|l| l.needs_voice_audio()) && seen.insert(lr.line_id.clone()) {
                        line_ids.push(lr.line_id.clone());
                    }
                }
            }
        }
    } else {
        for line in &project.lines {
            if line.needs_voice_audio() && seen.insert(line.id.clone()) {
                line_ids.push(line.id.clone());
            }
        }
    }
    if let Some(limit) = req.max_items {
        line_ids.truncate(limit);
    }

    let pre_snapshot = project.clone();
    let mut mutated = false;
    let mut items = Vec::new();
    let mut tickets_emitted = Vec::new();
    let mut skipped_count = 0usize;
    let mut warnings = Vec::new();
    let evaluator = DspBaselineEvaluator::new();
    let resolver = LocalFileDropResolver::new(resolve_drop_dir(root, catalog));

    for line_id in &line_ids {
        let Some(line_clone) = project.line(line_id).cloned() else {
            continue;
        };
        let tier = req
            .tier_override
            .unwrap_or_else(|| highest_tier_for_line(&project, line_id));
        let owning_shot = project
            .shots
            .iter()
            .find(|s| s.lines.iter().any(|lr| lr.line_id == *line_id))
            .map(|s| s.id.clone());

        match backend {
            ModelBackendKind::MockSynthetic => {
                let rel = allocate_unique_mock_voice_rel(root, &mut history, &line_clone.id);
                let abs = root.join(&rel);
                let seed = deterministic_seed(&line_clone.id, tier, 0);
                synthesize_voice_line_wav(&abs, &line_clone, tier, seed)?;
                let fref = file_ref_for_rel(root, &rel)?;
                let thresholds = AudioPrefilterThresholds::for_tier(
                    tier_to_prefilter_tier(tier),
                    PrefilterTargetKind::VoiceLine,
                );
                let pf = evaluator
                    .evaluate(&line_clone.id, PrefilterTargetKind::VoiceLine, &abs, &thresholds)
                    .map_err(|e| format!("prefilter synthesized voice '{}': {e}", line_clone.id))?;
                if let Some(line_mut) = project.line_mut(&line_clone.id) {
                    if line_mut.is_audio_stale_for_text() {
                        line_mut.tts_text = None;
                    }
                    line_mut.audio = Some(fref);
                    line_mut.audio_text_sha256 = Some(sha256_bytes(line_mut.text.as_bytes()));
                    mutated = true;
                }
                items.push(StageItemOutcome {
                    target_id: line_clone.id.clone(),
                    stage: ModelStage::TtsVoice,
                    tier,
                    backend,
                    produced_files: vec![rel],
                    produced_take_ids: Vec::new(),
                    ticket_path: None,
                    prefilter_passed: Some(pf.passed),
                    note: format!("48kHz 음성 합성 완료 (DSP {:.1}점)", pf.score_0_100),
                });
            }
            ModelBackendKind::LocalFileDrop => {
                let mut keys = vec![line_clone.id.clone()];
                if let Some(ref sid) = owning_shot {
                    keys.push(sid.clone());
                }
                let matches =
                    find_drop_matches_any_key(&resolver, &keys, ModelStage::TtsVoice, tier)?;
                let Some(drop_file) = matches.last() else {
                    skipped_count += 1;
                    warnings.push(format!(
                        "드롭 파일 없음: line='{}' stage=tts_voice tier={}",
                        line_clone.id,
                        tier.as_str()
                    ));
                    continue;
                };
                let rel = format!(
                    "audio/lines/{}_drop_{}.wav",
                    slugify_id(&line_clone.id),
                    tier.as_str()
                );
                let fref = copy_drop_file_to_workspace(root, &mut history, &drop_file.path, &rel)?;
                if let Some(line_mut) = project.line_mut(&line_clone.id) {
                    if line_mut.is_audio_stale_for_text() {
                        line_mut.tts_text = None;
                    }
                    line_mut.audio = Some(fref.clone());
                    line_mut.audio_text_sha256 = Some(sha256_bytes(line_mut.text.as_bytes()));
                    mutated = true;
                }
                items.push(StageItemOutcome {
                    target_id: line_clone.id.clone(),
                    stage: ModelStage::TtsVoice,
                    tier,
                    backend,
                    produced_files: vec![fref.path],
                    produced_take_ids: Vec::new(),
                    ticket_path: None,
                    prefilter_passed: None,
                    note: format!("로컬 드롭 반영: {}", drop_file.file_name),
                });
            }
            ModelBackendKind::ComfyUiWorkflow => {
                let dispatcher = load_or_default_dispatcher(root)?;
                let prompt = line_clone
                    .tts_text
                    .as_deref()
                    .filter(|_| !line_clone.is_audio_stale_for_text())
                    .unwrap_or(&line_clone.text)
                    .replace('\u{00B7}', " ");
                let payload_req = ComfyUiPayloadRequest {
                    shot_id: owning_shot.clone(),
                    prompt: format!("[{}:{}] {}", line_clone.speaker, line_clone.voice_id, prompt),
                    negative_prompt: Vec::new(),
                    seed: deterministic_seed(&line_clone.id, tier, 0),
                    frame_count: 1,
                    inputs: Vec::new(),
                };
                let stem = format!("tts_{}_{}", line_clone.id, tier.as_str());
                let (ticket_rel, ticket) = emit_comfyui_dry_run_ticket(
                    root,
                    catalog,
                    &dispatcher,
                    ModelStage::TtsVoice,
                    tier,
                    &payload_req,
                    None,
                    None,
                    &stem,
                )?;
                tickets_emitted.push(ticket_rel.clone());
                items.push(StageItemOutcome {
                    target_id: line_clone.id.clone(),
                    stage: ModelStage::TtsVoice,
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
        history.push_undo("음성(TTS) 단계 실행", pre_snapshot);
        save_v4_workspace_pair_merging_disk(root, Some(&base_project), base_sha.as_deref(), &mut project, &mut history)?;
    }

    Ok(StageRunReport {
        stage: ModelStage::TtsVoice,
        backend,
        executed_count: items.len(),
        skipped_count,
        tickets_emitted,
        items,
        prefilter: None,
        warnings,
    })
}

pub(crate) fn run_stage_bgm(
    root: &Path,
    req: &StageRunRequest,
    catalog: &ModelCatalog,
    backend: ModelBackendKind,
) -> Result<StageRunReport, String> {
    let (mut project, mut history, base_project, base_sha) = load_v4_workspace_for_merge(root)?;
    let tier = req.tier_override.unwrap_or(QualityTier::Standard);
    let Some(anchor_shot_id) = pick_default_bgm_shot_id(&project, req.shot_id.as_deref()) else {
        return Err("chapter has no shots for BGM region anchoring".to_string());
    };
    let anchor_shot = project
        .shot(&anchor_shot_id)
        .ok_or_else(|| format!("unknown shot_id '{anchor_shot_id}'"))?
        .clone();
    let fps = project.chapter.fps.max(1);
    let dur_sec = ((anchor_shot.duration_frames as f32) / (fps as f32)).max(3.0);

    let pre_snapshot = project.clone();
    let mut items = Vec::new();
    let mut tickets_emitted = Vec::new();
    let mut skipped_count = 0usize;
    let mut warnings = Vec::new();
    let mut mutated = false;

    let attach_bgm_ref = |proj: &mut ProjectV4, fref: vcue_model::FileRef| {
        if proj.chapter.bgm_regions.is_empty() {
            proj.chapter.bgm_regions.push(BgmRegion {
                id: format!("bgm_{}", slugify_id(&proj.chapter.id)),
                audio: fref,
                start: ShotAnchor {
                    shot_id: anchor_shot.id.clone(),
                    offset_frames: 0,
                },
                end: ShotAnchor {
                    shot_id: anchor_shot.id.clone(),
                    offset_frames: anchor_shot.duration_frames,
                },
                source_in_ms: 0, source_out_ms: None, candidate_id: None,
                gain_db: -6.0,
                duck_db: -10.5,
                fade_in_ms: 250,
                fade_out_ms: 400,
            });
        } else {
            for reg in &mut proj.chapter.bgm_regions {
                reg.audio = fref.clone();
            }
        }
    };

    match backend {
        ModelBackendKind::MockSynthetic => {
            let rel = allocate_unique_mock_bgm_rel(root, &mut history);
            let seed = deterministic_seed(&project.chapter.id, tier, 7);
            synthesize_bgm_wav(&root.join(&rel), tier, dur_sec, seed)?;
            let fref = file_ref_for_rel(root, &rel)?;
            attach_bgm_ref(&mut project, fref);
            mutated = true;
            items.push(StageItemOutcome {
                target_id: project.chapter.id.clone(),
                stage: ModelStage::BgmMusic,
                tier,
                backend,
                produced_files: vec![rel],
                produced_take_ids: Vec::new(),
                ticket_path: None,
                prefilter_passed: None,
                note: format!("48kHz 스테레오 BGM 합성 완료 (앵커 샷 {})", anchor_shot.id),
            });
        }
        ModelBackendKind::LocalFileDrop => {
            let resolver = LocalFileDropResolver::new(resolve_drop_dir(root, catalog));
            let keys = vec![project.chapter.id.clone(), anchor_shot.id.clone()];
            let matches = find_drop_matches_any_key(&resolver, &keys, ModelStage::BgmMusic, tier)?;
            if let Some(drop_file) = matches.last() {
                let rel = format!(
                    "audio/bgm/bgm_{}_drop_{}.wav",
                    slugify_id(&project.chapter.id),
                    tier.as_str()
                );
                let fref = copy_drop_file_to_workspace(root, &mut history, &drop_file.path, &rel)?;
                attach_bgm_ref(&mut project, fref.clone());
                mutated = true;
                items.push(StageItemOutcome {
                    target_id: project.chapter.id.clone(),
                    stage: ModelStage::BgmMusic,
                    tier,
                    backend,
                    produced_files: vec![fref.path],
                    produced_take_ids: Vec::new(),
                    ticket_path: None,
                    prefilter_passed: None,
                    note: format!("로컬 드롭 BGM 반영: {}", drop_file.file_name),
                });
            } else {
                skipped_count += 1;
                warnings.push(format!(
                    "드롭 파일 없음: chapter='{}' stage=bgm_music tier={}",
                    project.chapter.id,
                    tier.as_str()
                ));
            }
        }
        ModelBackendKind::ComfyUiWorkflow => {
            let dispatcher = load_or_default_dispatcher(root)?;
            let payload_req = ComfyUiPayloadRequest {
                shot_id: Some(anchor_shot.id.clone()),
                prompt: format!(
                    "Ambient biblical score for {} ({})",
                    project.chapter.title.replace('\u{00B7}', " "),
                    tier.as_str()
                ),
                negative_prompt: Vec::new(),
                seed: deterministic_seed(&project.chapter.id, tier, 7),
                frame_count: anchor_shot.duration_frames,
                inputs: Vec::new(),
            };
            let stem = format!("bgm_{}_{}", project.chapter.id, tier.as_str());
            let (ticket_rel, ticket) = emit_comfyui_dry_run_ticket(
                root,
                catalog,
                &dispatcher,
                ModelStage::BgmMusic,
                tier,
                &payload_req,
                None,
                None,
                &stem,
            )?;
            tickets_emitted.push(ticket_rel.clone());
            items.push(StageItemOutcome {
                target_id: project.chapter.id.clone(),
                stage: ModelStage::BgmMusic,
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

    if mutated {
        history.push_undo("배경음악(BGM) 단계 실행", pre_snapshot);
        save_v4_workspace_pair_merging_disk(root, Some(&base_project), base_sha.as_deref(), &mut project, &mut history)?;
    }

    Ok(StageRunReport {
        stage: ModelStage::BgmMusic,
        backend,
        executed_count: items.len(),
        skipped_count,
        tickets_emitted,
        items,
        prefilter: None,
        warnings,
    })
}

pub(crate) fn run_stage_sheets(
    root: &Path,
    req: &StageRunRequest,
    catalog: &ModelCatalog,
    backend: ModelBackendKind,
) -> Result<StageRunReport, String> {
    let (mut project, mut history, base_project, base_sha) = load_v4_workspace_for_merge(root)?;
    let mut sheet_ids: Vec<String> = Vec::new();
    let mut seen = BTreeSet::new();
    if let Some(ref sid) = req.shot_id {
        let shot = project
            .shot(sid)
            .ok_or_else(|| format!("unknown shot_id '{sid}'"))?;
        for sh_id in &shot.sheet_ids {
            if seen.insert(sh_id.clone()) {
                sheet_ids.push(sh_id.clone());
            }
        }
    } else {
        for sh in &project.sheets {
            if seen.insert(sh.id.clone()) {
                sheet_ids.push(sh.id.clone());
            }
        }
    }
    if let Some(limit) = req.max_items {
        sheet_ids.truncate(limit);
    }

    let pre_snapshot = project.clone();
    let mut items = Vec::new();
    let mut tickets_emitted = Vec::new();
    let mut skipped_count = 0usize;
    let mut warnings = Vec::new();
    let mut mutated = false;
    let resolver = LocalFileDropResolver::new(resolve_drop_dir(root, catalog));

    for sheet_id in &sheet_ids {
        let Some(sheet_clone) = project.sheet(sheet_id).cloned() else {
            continue;
        };
        let tier = req
            .tier_override
            .unwrap_or_else(|| highest_tier_for_sheet(&project, sheet_id));
        match backend {
            ModelBackendKind::MockSynthetic => {
                let stem = allocate_unique_mock_sheet_stem(root, &mut history, &sheet_clone.id);
                let seed = deterministic_seed(&sheet_clone.id, tier, 3);
                synthesize_four_view_sheet_pngs(
                    &root.join("sheets/mock"),
                    &stem,
                    seed,
                    tier_to_synth_style(tier),
                )
                .map_err(|e| format!("synthesize 4-view sheet '{}': {e}", sheet_clone.id))?;
                let rel_front = format!("sheets/mock/{stem}_front.png");
                let rel_left = format!("sheets/mock/{stem}_left.png");
                let rel_right = format!("sheets/mock/{stem}_right.png");
                let rel_back = format!("sheets/mock/{stem}_back.png");
                let views = FourViews {
                    face: sheet_clone.views.face.clone(),
                    front: Some(file_ref_for_rel(root, &rel_front)?),
                    left: Some(file_ref_for_rel(root, &rel_left)?),
                    right: Some(file_ref_for_rel(root, &rel_right)?),
                    back: Some(file_ref_for_rel(root, &rel_back)?),
                };
                let effective_id = project
                    .update_sheet_preserving_locked(
                        &sheet_clone.id,
                        views,
                        sheet_clone.forbid.clone(),
                        None,
                    )
                    .map_err(|e| format!("update sheet '{}': {e}", sheet_clone.id))?;
                mutated = true;
                items.push(StageItemOutcome {
                    target_id: effective_id,
                    stage: ModelStage::CharacterSheet4View,
                    tier,
                    backend,
                    produced_files: vec![rel_front, rel_left, rel_right, rel_back],
                    produced_take_ids: Vec::new(),
                    ticket_path: None,
                    prefilter_passed: None,
                    note: format!("4면 캐릭터 시트 PNG 생성 완료 ({})", tier.label_ko()),
                });
            }
            ModelBackendKind::LocalFileDrop => {
                let mut keys = vec![sheet_clone.id.clone()];
                if let Some(ref sid) = req.shot_id {
                    keys.push(sid.clone());
                }
                let matches = find_drop_matches_any_key(
                    &resolver,
                    &keys,
                    ModelStage::CharacterSheet4View,
                    tier,
                )?;
                if matches.is_empty() {
                    skipped_count += 1;
                    warnings.push(format!(
                        "드롭 파일 없음: sheet='{}' stage=character_sheet_4view tier={}",
                        sheet_clone.id,
                        tier.as_str()
                    ));
                    continue;
                }
                let mut views = sheet_clone.views.clone();
                let mut produced = Vec::new();
                for df in &matches {
                    let lower = df.file_name.to_ascii_lowercase();
                    let angle = if lower.contains("face") || lower.contains("master") {
                        "face"
                    } else if lower.contains("left") {
                        "left"
                    } else if lower.contains("right") {
                        "right"
                    } else if lower.contains("back") {
                        "back"
                    } else {
                        "front"
                    };
                    let rel = format!(
                        "sheets/{}_drop_{}_{}.png",
                        slugify_id(&sheet_clone.id),
                        tier.as_str(),
                        angle
                    );
                    let fref = copy_drop_file_to_workspace(root, &mut history, &df.path, &rel)?;
                    produced.push(fref.path.clone());
                    let _ = views.set_view(angle, Some(fref));
                }
                let effective_id = project
                    .update_sheet_preserving_locked(
                        &sheet_clone.id,
                        views,
                        sheet_clone.forbid.clone(),
                        None,
                    )
                    .map_err(|e| format!("update dropped sheet '{}': {e}", sheet_clone.id))?;
                mutated = true;
                items.push(StageItemOutcome {
                    target_id: effective_id,
                    stage: ModelStage::CharacterSheet4View,
                    tier,
                    backend,
                    produced_files: produced,
                    produced_take_ids: Vec::new(),
                    ticket_path: None,
                    prefilter_passed: None,
                    note: format!("로컬 드롭 4면 시트 {}개 반영", matches.len()),
                });
            }
            ModelBackendKind::ComfyUiWorkflow => {
                let dispatcher = load_or_default_dispatcher(root)?;
                let payload_req = ComfyUiPayloadRequest {
                    shot_id: req.shot_id.clone(),
                    prompt: format!(
                        "4-view turnaround sheet: {} ({}, {})",
                        sheet_clone.character_id,
                        sheet_clone.age,
                        sheet_clone.outfit.replace('\u{00B7}', " ")
                    ),
                    negative_prompt: sheet_clone.forbid.clone(),
                    seed: deterministic_seed(&sheet_clone.id, tier, 3),
                    frame_count: 1,
                    inputs: Vec::new(),
                };
                let stem = format!("sheet_{}_{}", sheet_clone.id, tier.as_str());
                let (ticket_rel, ticket) = emit_comfyui_dry_run_ticket(
                    root,
                    catalog,
                    &dispatcher,
                    ModelStage::CharacterSheet4View,
                    tier,
                    &payload_req,
                    None,
                    None,
                    &stem,
                )?;
                tickets_emitted.push(ticket_rel.clone());
                items.push(StageItemOutcome {
                    target_id: sheet_clone.id.clone(),
                    stage: ModelStage::CharacterSheet4View,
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
        history.push_undo("4면 캐릭터 시트 단계 실행", pre_snapshot);
        save_v4_workspace_pair_merging_disk(root, Some(&base_project), base_sha.as_deref(), &mut project, &mut history)?;
    }

    Ok(StageRunReport {
        stage: ModelStage::CharacterSheet4View,
        backend,
        executed_count: items.len(),
        skipped_count,
        tickets_emitted,
        items,
        prefilter: None,
        warnings,
    })
}

pub(crate) fn run_stage_keyframes(
    root: &Path,
    req: &StageRunRequest,
    catalog: &ModelCatalog,
    backend: ModelBackendKind,
) -> Result<StageRunReport, String> {
    let (mut project, mut history, base_project, base_sha) = load_v4_workspace_for_merge(root)?;
    let shot_ids = target_shot_ids(&project, req.shot_id.as_deref(), req.max_items)?;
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
        let profile = catalog
            .profile(ModelStage::ShotKeyframe, tier)
            .ok_or_else(|| format!("missing ShotKeyframe profile for tier '{}'", tier.as_str()))?;
        let prompt = format!(
            "{}: {}",
            shot.title.replace('\u{00B7}', " "),
            shot.direction.replace('\u{00B7}', " ")
        );

        match backend {
            ModelBackendKind::MockSynthetic => {
                let rel = allocate_unique_mock_keyframe_rel(root, &mut history, &shot.id, tier);
                let abs = root.join(&rel);
                let seed = deterministic_seed(&shot.id, tier, 11);
                let (w, h) = (profile.width.max(64), profile.height.max(64));
                synthesize_keyframe_png(&abs, w, h, seed, tier_to_synth_style(tier))
                    .map_err(|e| format!("synthesize keyframe '{}': {e}", shot.id))?;
                let recipe = Recipe {
                    engine: profile.model_id.clone(),
                    workflow_sha: profile.workflow_sha.clone(),
                    prompt,
                    seed,
                    inputs: collect_shot_recipe_inputs(&project, &shot.id),
                    steps: None, role_inputs: Vec::new(),
                };
                let cand = attach_shot_first_frame(
                    root, &mut project, &mut history, &shot.id, &abs, Some(recipe),
                )?;
                mutated = true;
                items.push(StageItemOutcome {
                    target_id: shot.id.clone(),
                    stage: ModelStage::ShotKeyframe,
                    tier,
                    backend,
                    produced_files: vec![cand.image.path],
                    produced_take_ids: Vec::new(),
                    ticket_path: None,
                    prefilter_passed: None,
                    note: format!("키프레임 후보 {} 생성/연결 ({}x{}, 승인 대기)", cand.id, w, h),
                });
            }
            ModelBackendKind::LocalFileDrop => {
                let matches = find_drop_matches_any_key(
                    &resolver, &[shot.id.clone()], ModelStage::ShotKeyframe, tier,
                )?;
                let Some(df) = matches.last() else {
                    skipped_count += 1;
                    warnings.push(format!(
                        "드롭 파일 없음: shot='{}' stage=shot_keyframe tier={}",
                        shot.id, tier.as_str()
                    ));
                    continue;
                };
                let cand = attach_shot_first_frame(
                    root, &mut project, &mut history, &shot.id, &df.path, None,
                )?;
                mutated = true;
                items.push(StageItemOutcome {
                    target_id: shot.id.clone(),
                    stage: ModelStage::ShotKeyframe,
                    tier,
                    backend,
                    produced_files: vec![cand.image.path],
                    produced_take_ids: Vec::new(),
                    ticket_path: None,
                    prefilter_passed: None,
                    note: format!("로컬 드롭 키프레임 후보 {} 연결: {}", cand.id, df.file_name),
                });
            }
            ModelBackendKind::ComfyUiWorkflow => {
                let dispatcher = load_or_default_dispatcher(root)?;
                let payload_req = ComfyUiPayloadRequest {
                    shot_id: Some(shot.id.clone()),
                    prompt,
                    negative_prompt: collect_shot_negative_prompts(&project, &shot.id),
                    seed: deterministic_seed(&shot.id, tier, 11),
                    frame_count: 1,
                    inputs: collect_shot_recipe_inputs(&project, &shot.id),
                };
                let stem = format!("keyframe_{}_{}", shot.id, tier.as_str());
                let (ticket_rel, ticket) = emit_comfyui_dry_run_ticket(
                    root, catalog, &dispatcher, ModelStage::ShotKeyframe, tier,
                    &payload_req, None, None, &stem,
                )?;
                tickets_emitted.push(ticket_rel.clone());
                items.push(StageItemOutcome {
                    target_id: shot.id.clone(),
                    stage: ModelStage::ShotKeyframe,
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
        save_v4_workspace_pair_merging_disk(root, Some(&base_project), base_sha.as_deref(), &mut project, &mut history)?;
    }
    Ok(StageRunReport {
        stage: ModelStage::ShotKeyframe,
        backend,
        executed_count: items.len(),
        skipped_count,
        tickets_emitted,
        items,
        prefilter: None,
        warnings,
    })
}
