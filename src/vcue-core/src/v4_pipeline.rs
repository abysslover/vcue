//! Pre-GPU 3-tier stage runner, batch production phase orchestrator, tier promotion,
//! and pluggable backend dispatcher (`MockSynthetic` / `LocalFileDrop` / `ComfyUiWorkflow`).

use crate::v4_pipeline_audio::{run_chapter_prefilter, ChapterPrefilterReport};
use crate::v4_pipeline_backends::{
    deterministic_seed, emit_comfyui_dry_run_ticket, load_or_default_catalog,
    load_or_default_dispatcher,
};
use crate::v4_pipeline_stages::{
    run_stage_bgm, run_stage_keyframes, run_stage_sheets, run_stage_tts,
};
use crate::v4_pipeline_video::{run_stage_repair_bridge, run_stage_video_shots};
use crate::v4_workflow::load_v4_workspace;
use crate::v4_workspace_merge::{load_v4_workspace_for_merge, save_v4_workspace_pair_merging_disk};
use serde::{Deserialize, Serialize};
use std::path::Path;
use vcue_job::{
    plan_production_phase, BatchProductionPlan, ComfyUiPayloadRequest, ModelBackendKind,
    ModelCatalog, ModelStage, ProductionPhase,
};
use vcue_model::{
    audit_project_tiers_with_history, shots_needing_tier_pass, ChangeImpactReport,
    ChapterTierSummary, QualityTier,
};

pub use crate::v4_pipeline_audio::{
    BgmPrefilterEntry, ExternalPluginStatus, LinePrefilterEntry, PIPELINE_AUDIO_SAMPLE_RATE,
};
pub use crate::v4_pipeline_backends::prepare_live_gpu_ticket_guarded;

/// Request parameters for executing a single pipeline stage (`run_stage`).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct StageRunRequest {
    pub stage: ModelStage,
    pub tier_override: Option<QualityTier>,
    pub shot_id: Option<String>,
    pub backend_override: Option<ModelBackendKind>,
    pub max_items: Option<usize>,
}

/// Per-item execution outcome for `run_stage`.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct StageItemOutcome {
    pub target_id: String,
    pub stage: ModelStage,
    pub tier: QualityTier,
    pub backend: ModelBackendKind,
    pub produced_files: Vec<String>,
    pub produced_take_ids: Vec<String>,
    pub ticket_path: Option<String>,
    pub prefilter_passed: Option<bool>,
    pub note: String,
}

/// Structured summary returned by `run_stage`.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct StageRunReport {
    pub stage: ModelStage,
    pub backend: ModelBackendKind,
    pub executed_count: usize,
    pub skipped_count: usize,
    pub tickets_emitted: Vec<String>,
    pub items: Vec<StageItemOutcome>,
    pub prefilter: Option<ChapterPrefilterReport>,
    pub warnings: Vec<String>,
}

/// Structured summary returned by `run_production_phase`.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PhaseRunReport {
    pub phase: ProductionPhase,
    pub backend: ModelBackendKind,
    pub plan: BatchProductionPlan,
    pub stage_reports: Vec<StageRunReport>,
    pub tier_summary: ChapterTierSummary,
    pub warnings: Vec<String>,
}

/// Result returned by `promote_shot_tier`.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TierPromoteReport {
    pub shot_id: String,
    pub previous_tier: QualityTier,
    pub new_tier: QualityTier,
    pub impact: ChangeImpactReport,
    pub tier_summary: ChapterTierSummary,
}

fn effective_backend(
    catalog: &ModelCatalog,
    stage: ModelStage,
    tier: QualityTier,
    override_opt: Option<ModelBackendKind>,
) -> ModelBackendKind {
    if let Some(b) = override_opt {
        return b;
    }
    if catalog.active_backend != ModelBackendKind::MockSynthetic {
        return catalog.active_backend;
    }
    catalog
        .profile(stage, tier)
        .map(|p| p.backend)
        .unwrap_or(ModelBackendKind::MockSynthetic)
}

/// Execute a single pipeline stage across `MockSynthetic`, `LocalFileDrop`, or `ComfyUiWorkflow`.
pub fn run_stage(root: &Path, req: &StageRunRequest) -> Result<StageRunReport, String> {
    let catalog = load_or_default_catalog(root)?;
    let default_tier = req.tier_override.unwrap_or(QualityTier::Standard);
    let backend = effective_backend(&catalog, req.stage, default_tier, req.backend_override);
    if backend == ModelBackendKind::ExternalCli {
        return Err("ExternalCli backend is not configured in pre-GPU mode".to_string());
    }

    match req.stage {
        ModelStage::AudioPrefilter => {
            let report = run_chapter_prefilter(root, req.shot_id.as_deref())?;
            let mut tickets_emitted = Vec::new();
            if backend == ModelBackendKind::ComfyUiWorkflow {
                let dispatcher = load_or_default_dispatcher(root)?;
                let payload_req = ComfyUiPayloadRequest {
                    shot_id: req.shot_id.clone(),
                    prompt: format!(
                        "audio prefilter verification for chapter {}",
                        report.chapter_id
                    ),
                    negative_prompt: Vec::new(),
                    seed: deterministic_seed(&report.chapter_id, default_tier, 0),
                    frame_count: 1,
                    inputs: Vec::new(),
                };
                let (rel, _) = emit_comfyui_dry_run_ticket(
                    root,
                    &catalog,
                    &dispatcher,
                    ModelStage::AudioPrefilter,
                    default_tier,
                    &payload_req,
                    None,
                    None,
                    &format!("prefilter_{}_{}", report.chapter_id, default_tier.as_str()),
                )?;
                tickets_emitted.push(rel);
            }
            Ok(StageRunReport {
                stage: ModelStage::AudioPrefilter,
                backend,
                executed_count: report.total_evaluated,
                skipped_count: report.missing_audio_lines.len(),
                tickets_emitted,
                items: Vec::new(),
                prefilter: Some(report),
                warnings: Vec::new(),
            })
        }
        ModelStage::TtsVoice => run_stage_tts(root, req, &catalog, backend),
        ModelStage::BgmMusic => run_stage_bgm(root, req, &catalog, backend),
        ModelStage::CharacterSheet4View => run_stage_sheets(root, req, &catalog, backend),
        ModelStage::ShotKeyframe => run_stage_keyframes(root, req, &catalog, backend),
        ModelStage::VideoShot => run_stage_video_shots(root, req, &catalog, backend),
        ModelStage::VideoRepairBridge => run_stage_repair_bridge(root, req, &catalog, backend),
    }
}

/// High-level phased production orchestrator (`DraftPass` -> `StandardFillPass` ->
/// `HighlightHeroPass` -> `RepairPass` -> `FinalMasterExport`).
pub fn run_production_phase(
    root: &Path,
    phase: ProductionPhase,
    backend_override: Option<ModelBackendKind>,
    shot_filter: Option<&str>,
    max_shots_opt: Option<usize>,
) -> Result<PhaseRunReport, String> {
    let (project, _) = load_v4_workspace(root)?;
    let catalog = load_or_default_catalog(root)?;
    let backend = backend_override.unwrap_or(catalog.active_backend);
    let plan = plan_production_phase(&project, &catalog, phase);
    let mut stage_reports = Vec::new();
    let mut warnings = plan.warnings.clone();

    let filter_shots = |mut ids: Vec<String>| -> Vec<String> {
        if let Some(sf) = shot_filter {
            ids.retain(|id| id == sf);
        }
        if let Some(limit) = max_shots_opt {
            ids.truncate(limit);
        }
        ids
    };

    match phase {
        ProductionPhase::DraftPass => {
            if project.lines.iter().any(|l| !l.subtitle_only && l.audio.is_none()) {
                stage_reports.push(run_stage(
                    root,
                    &StageRunRequest {
                        stage: ModelStage::TtsVoice,
                        tier_override: Some(QualityTier::Draft),
                        shot_id: shot_filter.map(str::to_string),
                        backend_override: Some(backend),
                        max_items: None,
                    },
                )?);
            }
            for sid in filter_shots(shots_needing_tier_pass(&project, QualityTier::Draft)) {
                stage_reports.push(run_stage(
                    root,
                    &StageRunRequest {
                        stage: ModelStage::VideoShot,
                        tier_override: Some(QualityTier::Draft),
                        shot_id: Some(sid),
                        backend_override: Some(backend),
                        max_items: Some(1),
                    },
                )?);
            }
        }
        ProductionPhase::StandardFillPass => {
            if project.lines.iter().any(|l| !l.subtitle_only && l.audio.is_none()) {
                stage_reports.push(run_stage(
                    root,
                    &StageRunRequest {
                        stage: ModelStage::TtsVoice,
                        tier_override: Some(QualityTier::Standard),
                        shot_id: shot_filter.map(str::to_string),
                        backend_override: Some(backend),
                        max_items: None,
                    },
                )?);
            }
            for sid in filter_shots(shots_needing_tier_pass(&project, QualityTier::Standard)) {
                let (cur_proj, _) = load_v4_workspace(root)?;
                let needs_sheet = cur_proj.shot(&sid).is_some_and(|sh| {
                    sh.sheet_ids.iter().any(|sh_id| {
                        cur_proj
                            .sheet(sh_id)
                            .is_some_and(|sheet| sheet.views.turnaround_count() < 4)
                    })
                });
                if needs_sheet {
                    stage_reports.push(run_stage(
                        root,
                        &StageRunRequest {
                            stage: ModelStage::CharacterSheet4View,
                            tier_override: Some(QualityTier::Standard),
                            shot_id: Some(sid.clone()),
                            backend_override: Some(backend),
                            max_items: None,
                        },
                    )?);
                }
                stage_reports.push(run_stage(
                    root,
                    &StageRunRequest {
                        stage: ModelStage::VideoShot,
                        tier_override: Some(QualityTier::Standard),
                        shot_id: Some(sid),
                        backend_override: Some(backend),
                        max_items: Some(1),
                    },
                )?);
            }
        }
        ProductionPhase::HighlightHeroPass => {
            for sid in filter_shots(shots_needing_tier_pass(&project, QualityTier::Highlight)) {
                run_highlight_shot_sequence(root, &sid, backend, &mut stage_reports)?;
            }
        }
        ProductionPhase::RepairPass => {
            stage_reports.push(run_stage(
                root,
                &StageRunRequest {
                    stage: ModelStage::VideoRepairBridge,
                    tier_override: None,
                    shot_id: shot_filter.map(str::to_string),
                    backend_override: Some(backend),
                    max_items: max_shots_opt,
                },
            )?);
        }
        ProductionPhase::FinalMasterExport => {
            warnings.push(
                "최종 마스터 MP4 출력은 `vcue v4-export --out <mp4>`로 실행하세요".to_string(),
            );
        }
    }

    let (final_project, final_history) = load_v4_workspace(root)?;
    let tier_summary = audit_project_tiers_with_history(&final_project, Some(&final_history));

    Ok(PhaseRunReport {
        phase,
        backend,
        plan,
        stage_reports,
        tier_summary,
        warnings,
    })
}

fn run_highlight_shot_sequence(
    root: &Path,
    sid: &str,
    backend: ModelBackendKind,
    stage_reports: &mut Vec<StageRunReport>,
) -> Result<(), String> {
    let (cur_proj, _) = load_v4_workspace(root)?;
    if let Some(shot) = cur_proj.shot(sid) {
        let missing_line_audio = shot
            .lines
            .iter()
            .any(|lr| cur_proj.line(&lr.line_id).is_some_and(|l| !l.subtitle_only && l.audio.is_none()));
        if missing_line_audio {
            stage_reports.push(run_stage(
                root,
                &StageRunRequest {
                    stage: ModelStage::TtsVoice,
                    tier_override: Some(QualityTier::Highlight),
                    shot_id: Some(sid.to_string()),
                    backend_override: Some(backend),
                    max_items: None,
                },
            )?);
        }
        if !shot.sheet_ids.is_empty() {
            let missing_views = shot.sheet_ids.iter().any(|sh_id| {
                cur_proj
                    .sheet(sh_id)
                    .is_some_and(|sheet| sheet.views.turnaround_count() < 4)
            });
            if missing_views {
                stage_reports.push(run_stage(
                    root,
                    &StageRunRequest {
                        stage: ModelStage::CharacterSheet4View,
                        tier_override: Some(QualityTier::Highlight),
                        shot_id: Some(sid.to_string()),
                        backend_override: Some(backend),
                        max_items: None,
                    },
                )?);
            }
            if backend != ModelBackendKind::ComfyUiWorkflow {
                let (mut p_lock, mut h_lock, base_lock, base_sha) = load_v4_workspace_for_merge(root)?;
                let mut locked_any = false;
                let sids_to_lock: Vec<String> = p_lock
                    .shot(sid)
                    .map(|s| s.sheet_ids.clone())
                    .unwrap_or_default();
                for sh_id in sids_to_lock {
                    if let Some(sheet_mut) = p_lock.sheet_mut(&sh_id) {
                        if !sheet_mut.locked && sheet_mut.views.turnaround_count() == 4 {
                            sheet_mut.locked = true;
                            locked_any = true;
                        }
                    }
                }
                if locked_any {
                    save_v4_workspace_pair_merging_disk(root, Some(&base_lock), base_sha.as_deref(), &mut p_lock, &mut h_lock)?;
                }
            }
        }
    }

    let (kf_proj, _) = load_v4_workspace(root)?;
    let needs_keyframe = kf_proj
        .shot(sid)
        .is_some_and(|s| !s.is_first_frame_ready_for_final_video());
    if needs_keyframe {
        stage_reports.push(run_stage(
            root,
            &StageRunRequest {
                stage: ModelStage::ShotKeyframe,
                tier_override: Some(QualityTier::Highlight),
                shot_id: Some(sid.to_string()),
                backend_override: Some(backend),
                max_items: Some(1),
            },
        )?);
    }
    stage_reports.push(run_stage(
        root,
        &StageRunRequest {
            stage: ModelStage::VideoShot,
            tier_override: Some(QualityTier::Highlight),
            shot_id: Some(sid.to_string()),
            backend_override: Some(backend),
            max_items: Some(1),
        },
    )?);
    Ok(())
}

/// Update `Shot.quality_tier` to `target_tier`, record a persistent undo snapshot in
/// `vcue_history.json`, save atomically, and return updated `ChangeImpactReport` + `ChapterTierSummary`.
pub fn promote_shot_tier(
    root: &Path,
    shot_id: &str,
    target_tier: QualityTier,
) -> Result<TierPromoteReport, String> {
    let (mut project, mut history, base_project, base_sha) = load_v4_workspace_for_merge(root)?;
    let previous_tier = project
        .shot(shot_id)
        .ok_or_else(|| format!("unknown shot_id '{shot_id}'"))?
        .quality_tier;

    let pre_snapshot = base_project.clone();
    history.push_undo(
        format!(
            "샷 등급 변경 ({shot_id}: {} -> {})",
            previous_tier.label_ko(),
            target_tier.label_ko()
        ),
        pre_snapshot,
    );

    if let Some(shot_mut) = project.shot_mut(shot_id) {
        shot_mut.quality_tier = target_tier;
    }
    save_v4_workspace_pair_merging_disk(root, Some(&base_project), base_sha.as_deref(), &mut project, &mut history)?;

    let impact = project.compute_change_impact();
    let tier_summary = audit_project_tiers_with_history(&project, Some(&history));

    Ok(TierPromoteReport {
        shot_id: shot_id.to_string(),
        previous_tier,
        new_tier: target_tier,
        impact,
        tier_summary,
    })
}
