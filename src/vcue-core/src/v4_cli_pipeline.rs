//! CLI command handlers for v0.0.4 director import, 3-tier planning, model catalog status,
//! single-stage execution, phased batch orchestration, and audio pre-filter screening.

use crate::commands::{CommandOutcome, DispatchOptions};
use crate::import_director::validate_episode_id;
use crate::v4_bgm_ops::{apply_bgm_plan_to_project, BgmPlanFile};
use crate::v4_import::import_director_to_v4;
use crate::v4_pipeline::{promote_shot_tier, run_production_phase, run_stage, StageRunRequest};
use crate::v4_pipeline_audio::run_chapter_prefilter;
use crate::v4_pipeline_backends::{load_or_default_catalog, run_stage_tts_with_provider};
use crate::v4_workflow::load_v4_workspace;
use crate::v4_workspace_merge::{load_v4_workspace_for_merge, save_v4_workspace_pair_merging_disk};
use serde_json::{json, Value};
use std::path::{Path, PathBuf};
use vcue_job::{
    plan_production_phase, ModelBackendKind, ModelCatalog, ModelStage, ProductionPhase,
    MODELS_V1_FILENAME,
};
use vcue_model::{audit_project_tiers_with_history, QualityTier, PROJECT_V4_FILENAME};

fn parse_tier_arg(raw: &str) -> Result<QualityTier, String> {
    match raw.trim().to_ascii_lowercase().as_str() {
        "draft" => Ok(QualityTier::Draft),
        "standard" | "std" => Ok(QualityTier::Standard),
        "highlight" | "hero" => Ok(QualityTier::Highlight),
        other => Err(format!(
            "invalid tier '{other}': expected draft|standard|highlight"
        )),
    }
}

fn parse_stage_arg(raw: &str) -> Result<ModelStage, String> {
    match raw.trim().to_ascii_lowercase().as_str() {
        "tts" | "tts_voice" => Ok(ModelStage::TtsVoice),
        "bgm" | "bgm_music" => Ok(ModelStage::BgmMusic),
        "sheet" | "character_sheet_4view" => Ok(ModelStage::CharacterSheet4View),
        "keyframe" | "shot_keyframe" => Ok(ModelStage::ShotKeyframe),
        "video" | "video_shot" => Ok(ModelStage::VideoShot),
        "repair" | "video_repair_bridge" => Ok(ModelStage::VideoRepairBridge),
        "prefilter" | "audio_prefilter" => Ok(ModelStage::AudioPrefilter),
        other => Err(format!(
            "invalid stage '{other}': expected tts|bgm|sheet|keyframe|video|repair|prefilter"
        )),
    }
}

fn parse_backend_arg(raw: &str) -> Result<ModelBackendKind, String> {
    match raw.trim().to_ascii_lowercase().as_str() {
        "mock" | "mock_synthetic" => Ok(ModelBackendKind::MockSynthetic),
        "drop" | "local_file_drop" => Ok(ModelBackendKind::LocalFileDrop),
        "comfyui" | "comfy_ui_workflow" => Ok(ModelBackendKind::ComfyUiWorkflow),
        "external" | "external_cli" => Ok(ModelBackendKind::ExternalCli),
        other => Err(format!(
            "invalid backend '{other}': expected mock|drop|comfyui"
        )),
    }
}

fn parse_phase_arg(raw: &str) -> Result<ProductionPhase, String> {
    match raw.trim().to_ascii_lowercase().as_str() {
        "draft" | "draft_pass" => Ok(ProductionPhase::DraftPass),
        "standard" | "standard_fill_pass" => Ok(ProductionPhase::StandardFillPass),
        "highlight" | "highlight_hero_pass" => Ok(ProductionPhase::HighlightHeroPass),
        "repair" | "repair_pass" => Ok(ProductionPhase::RepairPass),
        "export" | "final_master_export" => Ok(ProductionPhase::FinalMasterExport),
        other => Err(format!(
            "invalid phase '{other}': expected draft|standard|highlight|repair"
        )),
    }
}

pub(crate) fn cmd_import_v4(
    root: &Path,
    args: &Value,
    opts: &DispatchOptions,
) -> CommandOutcome {
    let dir_root = args
        .get("director_root")
        .or_else(|| args.get("source"))
        .and_then(|v| v.as_str());
    let episode = args.get("episode").and_then(|v| v.as_str());
    let out_opt = args.get("out").and_then(|v| v.as_str());
    let resolved_out = out_opt
        .map(PathBuf::from)
        .unwrap_or_else(|| root.to_path_buf());

    if let Some(ep) = episode {
        if let Err(e) = validate_episode_id(ep) {
            return CommandOutcome::err("import-v4", 1, opts.dry_run, e);
        }
    }

    if opts.dry_run {
        let data = json!({
            "status": "dry_run",
            "director_root": dir_root,
            "episode": episode,
            "out_dir": resolved_out.display().to_string(),
        });
        let human = format!(
            "import-v4 (dry-run): director_root={} episode={} out={}",
            dir_root.unwrap_or("<unset>"),
            episode.unwrap_or("<unset>"),
            resolved_out.display()
        );
        return CommandOutcome::ok("import-v4", true, data, human);
    }

    let Some(src_str) = dir_root else {
        return CommandOutcome::err(
            "import-v4",
            2,
            false,
            "missing required flag --director-root <dir>",
        );
    };
    let Some(ep_id) = episode else {
        return CommandOutcome::err(
            "import-v4",
            2,
            false,
            "missing required flag --episode <id>",
        );
    };
    let out_dir = match out_opt {
        Some(s) => PathBuf::from(s),
        None if opts.root.is_some() => root.to_path_buf(),
        None => {
            return CommandOutcome::err("import-v4", 2, false, "missing required flag --out <dir>");
        }
    };

    match import_director_to_v4(Path::new(src_str), ep_id, &out_dir) {
        Ok(report) => {
            let mut human = format!(
                "import-v4 ({}): {} shots (draft={} std={} hi={}) | {} lines | {} sheets | {}f | allow_live_gpu={} gpu7_forbidden={}",
                report.episode_id,
                report.shots_count,
                report.draft_shots,
                report.standard_shots,
                report.highlight_shots,
                report.lines_count,
                report.sheets_count,
                report.total_frames,
                report.allow_live_gpu,
                report.reserved_gpu_forbidden
            );
            if !report.missing_face_sheets.is_empty() {
                human.push_str(&format!(
                    "\nSheets missing face (얼굴 없는 시트): {}",
                    report.missing_face_sheets.join(", ")
                ));
            }
            let missing_faces = report.missing_face_sheets.clone();
            CommandOutcome::ok(
                "import-v4",
                false,
                json!({
                    "status": "ok",
                    "report": report,
                    "missing_face_sheets": missing_faces,
                }),
                human,
            )
        }
        Err(e) => CommandOutcome::err("import-v4", 1, false, e),
    }
}

pub(crate) fn cmd_models_status(root: &Path, opts: &DispatchOptions) -> CommandOutcome {
    let models_path = root.join(MODELS_V1_FILENAME);
    let (catalog, from_file) = if models_path.is_file() {
        match ModelCatalog::load(&models_path) {
            Ok(cat) => (cat, true),
            Err(e) => return CommandOutcome::err("models-status", 1, opts.dry_run, e.to_string()),
        }
    } else if opts.dry_run {
        (ModelCatalog::default_pre_gpu(), false)
    } else {
        return CommandOutcome::err(
            "models-status",
            1,
            false,
            format!("missing {} at {}", MODELS_V1_FILENAME, models_path.display()),
        );
    };

    let data = json!({
        "status": if opts.dry_run && !from_file { "dry_run" } else { "ok" },
        "models_path": models_path.display().to_string(),
        "models_file_present": from_file,
        "schema": catalog.schema,
        "allow_live_gpu": catalog.allow_live_gpu,
        "active_backend": catalog.active_backend,
        "local_drop_dir": catalog.local_drop_dir,
        "stage_count": ModelStage::ALL.len(),
        "tier_count": QualityTier::ALL.len(),
        "profile_count": catalog.profiles.len(),
        "profiles": catalog.profiles,
        "tts_providers": catalog.tts_providers,
        "still_providers": catalog.still_providers,
    });
    let tts_ids: Vec<&str> = catalog.tts_providers.iter().map(|p| p.id.as_str()).collect();
    let still_ids: Vec<&str> = catalog.still_providers.iter().map(|p| p.id.as_str()).collect();
    let human = format!(
        "models-status: {}x{}={} profiles | active_backend={:?} | allow_live_gpu={} | drop_dir={} | tts=[{}] | still=[{}]",
        ModelStage::ALL.len(),
        QualityTier::ALL.len(),
        catalog.profiles.len(),
        catalog.active_backend,
        catalog.allow_live_gpu,
        catalog.local_drop_dir,
        tts_ids.join(","),
        still_ids.join(","),
    );
    CommandOutcome::ok("models-status", opts.dry_run, data, human)
}

pub(crate) fn cmd_tier_plan(root: &Path, opts: &DispatchOptions) -> CommandOutcome {
    let project_path = root.join(PROJECT_V4_FILENAME);
    if opts.dry_run && !project_path.is_file() {
        let data = json!({
            "status": "dry_run",
            "root": root.display().to_string(),
            "project_present": false,
        });
        let human = format!(
            "tier-plan (dry-run): root={} project_present=false",
            root.display()
        );
        return CommandOutcome::ok("tier-plan", true, data, human);
    }

    let (project, history) = match load_v4_workspace(root) {
        Ok(loaded) => loaded,
        Err(e) => return CommandOutcome::err("tier-plan", 1, opts.dry_run, e),
    };
    let catalog = match load_or_default_catalog(root) {
        Ok(cat) => cat,
        Err(e) => return CommandOutcome::err("tier-plan", 1, opts.dry_run, e),
    };

    let summary = audit_project_tiers_with_history(&project, Some(&history));
    let draft_plan = plan_production_phase(&project, &catalog, ProductionPhase::DraftPass);
    let standard_plan = plan_production_phase(&project, &catalog, ProductionPhase::StandardFillPass);
    let highlight_plan =
        plan_production_phase(&project, &catalog, ProductionPhase::HighlightHeroPass);
    let repair_plan = plan_production_phase(&project, &catalog, ProductionPhase::RepairPass);
    let export_plan = plan_production_phase(&project, &catalog, ProductionPhase::FinalMasterExport);

    let data = json!({
        "status": "ok",
        "chapter_id": project.chapter.id,
        "allow_live_gpu": catalog.allow_live_gpu,
        "tier_summary": summary,
        "phases": {
            "draft": draft_plan,
            "standard": standard_plan,
            "highlight": highlight_plan,
            "repair": repair_plan,
            "export": export_plan,
        }
    });
    let human = format!(
        "tier-plan ({}): draft={} std={} hi={} | ready={} below={} missing={} | jobs(draft={}, std={}, hi={}, repair={}) | rem_cost={}",
        project.chapter.id,
        summary.draft_shots,
        summary.standard_shots,
        summary.highlight_shots,
        summary.ready_shots,
        summary.below_target_shots,
        summary.missing_take_shots,
        draft_plan.jobs.len(),
        standard_plan.jobs.len(),
        highlight_plan.jobs.len(),
        repair_plan.jobs.len(),
        summary.estimated_remaining_cost_units
    );
    CommandOutcome::ok("tier-plan", opts.dry_run, data, human)
}

pub(crate) fn cmd_tier_set(root: &Path, args: &Value, opts: &DispatchOptions) -> CommandOutcome {
    let shot_opt = args.get("shot").and_then(|v| v.as_str());
    let tier_str_opt = args.get("tier").and_then(|v| v.as_str());

    let parsed_tier = match tier_str_opt {
        Some(raw) => match parse_tier_arg(raw) {
            Ok(t) => Some(t),
            Err(e) => return CommandOutcome::err("tier-set", 2, opts.dry_run, e),
        },
        None => None,
    };

    if opts.dry_run {
        let data = json!({
            "status": "dry_run",
            "shot": shot_opt,
            "tier": parsed_tier,
        });
        let human = format!(
            "tier-set (dry-run): shot={} tier={}",
            shot_opt.unwrap_or("<unset>"),
            parsed_tier.map(|t| t.as_str()).unwrap_or("<unset>")
        );
        return CommandOutcome::ok("tier-set", true, data, human);
    }

    let Some(shot_id) = shot_opt else {
        return CommandOutcome::err("tier-set", 2, false, "missing required flag --shot <id>");
    };
    let Some(target_tier) = parsed_tier else {
        return CommandOutcome::err(
            "tier-set",
            2,
            false,
            "missing required flag --tier draft|standard|highlight",
        );
    };

    match promote_shot_tier(root, shot_id, target_tier) {
        Ok(report) => {
            let human = format!(
                "tier-set: {} ({} -> {}) | ready={}/{} | {}",
                report.shot_id,
                report.previous_tier.as_str(),
                report.new_tier.as_str(),
                report.tier_summary.ready_shots,
                report.tier_summary.per_shot.len(),
                report.impact.summary_ko
            );
            CommandOutcome::ok(
                "tier-set",
                false,
                json!({"status": "ok", "report": report}),
                human,
            )
        }
        Err(e) => CommandOutcome::err("tier-set", 1, false, e),
    }
}

pub(crate) fn cmd_run_stage(root: &Path, args: &Value, opts: &DispatchOptions) -> CommandOutcome {
    let stage_opt = match args.get("stage").and_then(|v| v.as_str()) {
        Some(raw) => match parse_stage_arg(raw) {
            Ok(s) => Some(s),
            Err(e) => return CommandOutcome::err("run-stage", 2, opts.dry_run, e),
        },
        None => None,
    };
    let tier_override = match args.get("tier").and_then(|v| v.as_str()) {
        Some(raw) => match parse_tier_arg(raw) {
            Ok(t) => Some(t),
            Err(e) => return CommandOutcome::err("run-stage", 2, opts.dry_run, e),
        },
        None => None,
    };
    let backend_override = match args.get("backend").and_then(|v| v.as_str()) {
        Some(raw) => match parse_backend_arg(raw) {
            Ok(b) => Some(b),
            Err(e) => return CommandOutcome::err("run-stage", 2, opts.dry_run, e),
        },
        None => None,
    };
    let shot_id = args.get("shot").and_then(|v| v.as_str()).map(str::to_string);
    let max_items = args
        .get("limit")
        .and_then(|v| v.as_u64())
        .map(|n| n as usize);
    let provider_opt = args.get("provider").and_then(|v| v.as_str());
    let voice_profile_opt = args.get("voice_profile").and_then(|v| v.as_str());
    let fx_opt = args.get("fx").and_then(|v| v.as_str());
    let endpoint_opt = args.get("endpoint").and_then(|v| v.as_str());

    let use_tts_provider = stage_opt == Some(ModelStage::TtsVoice)
        && (provider_opt.is_some()
            || voice_profile_opt.is_some()
            || fx_opt.is_some()
            || endpoint_opt.is_some());
    if use_tts_provider && !matches!(provider_opt, Some("drop")) {
        return match run_stage_tts_with_provider(
            root,
            shot_id.as_deref(),
            tier_override,
            max_items,
            provider_opt,
            voice_profile_opt,
            fx_opt,
            endpoint_opt,
            opts.dry_run,
        ) {
            Ok((data, human)) => CommandOutcome::ok("run-stage", opts.dry_run, data, human),
            Err(e) => CommandOutcome::err("run-stage", 1, opts.dry_run, e),
        };
    }
    let backend_override = if matches!(provider_opt, Some("drop")) {
        Some(ModelBackendKind::LocalFileDrop)
    } else {
        backend_override
    };

    if opts.dry_run {
        let data = json!({
            "status": "dry_run",
            "stage": stage_opt,
            "tier_override": tier_override,
            "shot_id": shot_id,
            "backend_override": backend_override,
            "limit": max_items,
        });
        let human = format!(
            "run-stage (dry-run): stage={} tier={:?} shot={:?} backend={:?}",
            stage_opt.map(|s| s.as_str()).unwrap_or("<unset>"),
            tier_override,
            shot_id,
            backend_override
        );
        return CommandOutcome::ok("run-stage", true, data, human);
    }

    let Some(stage) = stage_opt else {
        return CommandOutcome::err(
            "run-stage",
            2,
            false,
            "missing required flag --stage tts|bgm|sheet|keyframe|video|repair|prefilter",
        );
    };

    let req = StageRunRequest {
        stage,
        tier_override,
        shot_id,
        backend_override,
        max_items,
    };
    match run_stage(root, &req) {
        Ok(report) => {
            let human = format!(
                "run-stage ({}, {:?}): executed={} skipped={} tickets={}",
                report.stage.as_str(),
                report.backend,
                report.executed_count,
                report.skipped_count,
                report.tickets_emitted.len()
            );
            CommandOutcome::ok(
                "run-stage",
                false,
                json!({"status": "ok", "report": report}),
                human,
            )
        }
        Err(e) => CommandOutcome::err("run-stage", 1, false, e),
    }
}

pub(crate) fn cmd_batch_phase(
    root: &Path,
    args: &Value,
    opts: &DispatchOptions,
) -> CommandOutcome {
    let phase_opt = match args.get("phase").and_then(|v| v.as_str()) {
        Some(raw) => match parse_phase_arg(raw) {
            Ok(p) => Some(p),
            Err(e) => return CommandOutcome::err("batch-phase", 2, opts.dry_run, e),
        },
        None => None,
    };
    let backend_override = match args.get("backend").and_then(|v| v.as_str()) {
        Some(raw) => match parse_backend_arg(raw) {
            Ok(b) => Some(b),
            Err(e) => return CommandOutcome::err("batch-phase", 2, opts.dry_run, e),
        },
        None => None,
    };
    let limit = args
        .get("limit")
        .and_then(|v| v.as_u64())
        .map(|n| n as usize);
    let shot_filter = args.get("shot").and_then(|v| v.as_str());

    if opts.dry_run {
        let phase = phase_opt.unwrap_or(ProductionPhase::DraftPass);
        let plan_json = if root.join(PROJECT_V4_FILENAME).is_file() {
            if let (Ok((project, _)), Ok(catalog)) =
                (load_v4_workspace(root), load_or_default_catalog(root))
            {
                Some(plan_production_phase(&project, &catalog, phase))
            } else {
                None
            }
        } else {
            None
        };
        let data = json!({
            "status": "dry_run",
            "phase": phase_opt,
            "backend_override": backend_override,
            "limit": limit,
            "shot": shot_filter,
            "plan": plan_json,
        });
        let human = format!(
            "batch-phase (dry-run): phase={:?} backend={:?} limit={:?}",
            phase_opt, backend_override, limit
        );
        return CommandOutcome::ok("batch-phase", true, data, human);
    }

    let Some(phase) = phase_opt else {
        return CommandOutcome::err(
            "batch-phase",
            2,
            false,
            "missing required flag --phase draft|standard|highlight|repair",
        );
    };

    match run_production_phase(root, phase, backend_override, shot_filter, limit) {
        Ok(report) => {
            let human = format!(
                "batch-phase ({:?}, {:?}): stages_run={} | ready={}/{} | below={} missing={}",
                report.phase,
                report.backend,
                report.stage_reports.len(),
                report.tier_summary.ready_shots,
                report.tier_summary.per_shot.len(),
                report.tier_summary.below_target_shots,
                report.tier_summary.missing_take_shots
            );
            CommandOutcome::ok(
                "batch-phase",
                false,
                json!({"status": "ok", "report": report}),
                human,
            )
        }
        Err(e) => CommandOutcome::err("batch-phase", 1, false, e),
    }
}

pub(crate) fn cmd_prefilter(root: &Path, args: &Value, opts: &DispatchOptions) -> CommandOutcome {
    let shot_filter = args.get("shot").and_then(|v| v.as_str());
    let project_path = root.join(PROJECT_V4_FILENAME);

    if opts.dry_run && !project_path.is_file() {
        let data = json!({
            "status": "dry_run",
            "root": root.display().to_string(),
            "shot": shot_filter,
            "project_present": false,
        });
        let human = format!(
            "prefilter (dry-run): root={} shot={:?} project_present=false",
            root.display(),
            shot_filter
        );
        return CommandOutcome::ok("prefilter", true, data, human);
    }

    match run_chapter_prefilter(root, shot_filter) {
        Ok(report) => {
            let human = format!(
                "prefilter ({}): evaluated={} passed={} review_needed={} missing_audio={} | external_stubs={}",
                report.chapter_id,
                report.total_evaluated,
                report.passed_count,
                report.review_needed_count,
                report.missing_audio_lines.len(),
                report.external_plugin_statuses.len()
            );
            CommandOutcome::ok(
                "prefilter",
                opts.dry_run,
                json!({"status": "ok", "report": report}),
                human,
            )
        }
        Err(e) => CommandOutcome::err("prefilter", 1, opts.dry_run, e),
    }
}

pub(crate) fn cmd_import_bgm_plan(
    root: &Path,
    args: &Value,
    opts: &DispatchOptions,
) -> CommandOutcome {
    let plan_opt = args.get("plan").and_then(|v| v.as_str());
    if opts.dry_run {
        let data = json!({
            "status": "dry_run",
            "root": root.display().to_string(),
            "plan": plan_opt,
        });
        let human = format!(
            "import-bgm-plan (dry-run): root={} plan={}",
            root.display(),
            plan_opt.unwrap_or("<unset>")
        );
        return CommandOutcome::ok("import-bgm-plan", true, data, human);
    }

    let Some(plan_str) = plan_opt.map(str::trim).filter(|s| !s.is_empty()) else {
        return CommandOutcome::err(
            "import-bgm-plan",
            2,
            false,
            "missing required flag --plan <bgm_pieces.json>",
        );
    };

    let raw_plan_path = PathBuf::from(plan_str);
    let plan_path = if raw_plan_path.is_file() || raw_plan_path.is_absolute() {
        raw_plan_path
    } else {
        root.join(raw_plan_path)
    };
    let text = match std::fs::read_to_string(&plan_path) {
        Ok(s) => s,
        Err(e) => {
            return CommandOutcome::err(
                "import-bgm-plan",
                1,
                false,
                format!("failed to read BGM plan '{}': {e}", plan_path.display()),
            );
        }
    };
    let plan: BgmPlanFile = match serde_json::from_str(&text) {
        Ok(p) => p,
        Err(e) => {
            return CommandOutcome::err(
                "import-bgm-plan",
                1,
                false,
                format!("invalid BGM plan JSON '{}': {e}", plan_path.display()),
            );
        }
    };

    let (mut project, mut history, base_project, base_sha) = match load_v4_workspace_for_merge(root) {
        Ok(loaded) => loaded,
        Err(e) => return CommandOutcome::err("import-bgm-plan", 1, false, e),
    };
    let count = match apply_bgm_plan_to_project(root, &mut project, &mut history, &plan) {
        Ok(n) => n,
        Err(e) => return CommandOutcome::err("import-bgm-plan", 1, false, e),
    };
    if let Err(e) = save_v4_workspace_pair_merging_disk(root, Some(&base_project), base_sha.as_deref(), &mut project, &mut history) {
        return CommandOutcome::err("import-bgm-plan", 1, false, e);
    }

    let human = format!(
        "import-bgm-plan ({}): applied {} BGM region(s) | main_track={}",
        project.chapter.id,
        count,
        project
            .chapter
            .selected_bgm_candidate_id
            .as_deref()
            .unwrap_or("<none>")
    );
    CommandOutcome::ok(
        "import-bgm-plan",
        false,
        json!({
            "status": "ok",
            "chapter_id": project.chapter.id,
            "region_count": count,
            "selected_bgm_candidate_id": project.chapter.selected_bgm_candidate_id,
            "bgm_regions": project.chapter.bgm_regions,
            "bgm_mix": project.chapter.bgm_mix,
            "bgm_dips": project.chapter.bgm_dips,
        }),
        human,
    )
}
