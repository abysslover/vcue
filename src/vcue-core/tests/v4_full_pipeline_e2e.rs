use serde_json::json;
use std::fs;
use std::path::{Path, PathBuf};
use vcue_core::v4_pipeline_audio::{synthesize_voice_line_wav, PIPELINE_AUDIO_SAMPLE_RATE};
use vcue_core::{
    adopt_repair_candidate, approve_shot_first_frame, dispatch, export_v4_chapter,
    export_v4_chapter_with_mode, import_director_to_v4, load_v4_workspace, mark_seam_reviewed,
    prepare_live_gpu_ticket_guarded, promote_shot_tier, run_chapter_prefilter,
    run_production_phase, run_stage, save_v4_workspace, set_shot_no_first_frame, undo_v4,
    DispatchOptions, ExportMode, StageRunRequest,
};
use vcue_job::{
    ComfyUiPayloadRequest, GpuJobTicket, GpuTicketMode, ModelBackendKind, ModelCatalog,
    ModelStage, ProductionPhase, MODELS_V1_FILENAME,
};
use vcue_model::{
    audit_project_tiers, load_json, Chapter, ComputeClusterConfig, FourViews, Line,
    ProjectHistoryV4, ProjectV4, QualityTier, Repair, RepairAfter, Sheet, Shot, ShotLineRef,
    ShotTierStatus, TakeOrigin, HISTORY_V4_FILENAME, PROJECT_V4_FILENAME, SCHEMA_PROJECT_V4,
};
use vcue_splice::{
    find_ffmpeg_bin, probe_video_info, synthesize_four_view_sheet_pngs, synthesize_keyframe_png,
    synthesize_repair_bridge_mp4, synthesize_shot_mp4, SynthTierStyle, SynthVisualSpec,
    MIN_SEAM_PSNR_DB,
};

fn director_root_from_env() -> Option<PathBuf> {
    std::env::var("VCUE_DIRECTOR_ROOT")
        .ok()
        .filter(|s| !s.trim().is_empty())
        .map(PathBuf::from)
}

fn test_workspace(name: &str) -> PathBuf {
    let base = std::env::var_os("TMPDIR")
        .map(PathBuf::from)
        .unwrap_or_else(std::env::temp_dir);
    let dir = base.join("v4_full_pipeline_e2e").join(name);
    if dir.exists() {
        let _ = fs::remove_dir_all(&dir);
    }
    fs::create_dir_all(&dir).expect("create e2e workspace dir");
    dir
}

fn seed_three_tier_workspace(dir: &Path) {
    let project = ProjectV4 {
        schema: SCHEMA_PROJECT_V4.to_string(),
        chapter: Chapter {
            schema: "vcue.chapter/v4".to_string(),
            id: "ch_gen09_e2e".to_string(),
            title: "창세기 9장 3단계 파이프라인 검증".to_string(),
            fps: 24,
            width: 672,
            height: 384,
            shot_ids: vec![
                "sh_draft".to_string(),
                "sh_std".to_string(),
                "sh_hero".to_string(),
            ],
            bgm_regions: Vec::new(),
            bgm_candidates: Vec::new(),
            selected_bgm_candidate_id: None,
            script: Vec::new(),
            bgm_mix: None,
            bgm_dips: Vec::new(),
        },
        lines: vec![
            Line {
                id: "line_god_01".to_string(),
                speaker: "하나님".to_string(),
                text: "내가 내 무지개를 구름 속에 두었나니 이것이 영원한 언약의 증거니라".to_string(),
                tts_text: None,
                voice_id: "voice_god".to_string(),
                audio: None,
                audio_text_sha256: None,
                subtitle_only: false,
            },
            Line {
                id: "line_noah_01".to_string(),
                speaker: "노아".to_string(),
                text: "셈의 하나님 여호와를 찬송하리로다".to_string(),
                tts_text: None,
                voice_id: "voice_noah".to_string(),
                audio: None,
                audio_text_sha256: None,
                subtitle_only: false,
            },
        ],
        shots: vec![
            Shot {
                id: "sh_draft".to_string(),
                title: "초안 전환 샷".to_string(),
                direction: "rough placeholder transition shot".to_string(),
                duration_frames: 36,
                lines: Vec::new(),
                sheet_ids: Vec::new(),
                selected_take_id: None,
                approved_take_id: None,
                quality_tier: QualityTier::Draft,
                blocking: None,
                first_frames: Vec::new(),
                selected_first_frame_id: None,
                approved_first_frame_id: None,
                no_first_frame: false,
                part_label: None, act_label: None,
            },
            Shot {
                id: "sh_std".to_string(),
                title: "무지개 언약 전경".to_string(),
                direction: "돌 제단과 동쪽 하늘의 무지개".to_string(),
                duration_frames: 48,
                lines: vec![ShotLineRef {
                    line_id: "line_god_01".to_string(),
                    offset_frames: 6,
                }],
                sheet_ids: vec!["sheet_noah_young33".to_string()],
                selected_take_id: None,
                approved_take_id: None,
                quality_tier: QualityTier::Standard,
                blocking: None,
                first_frames: Vec::new(),
                selected_first_frame_id: None,
                approved_first_frame_id: None,
                no_first_frame: false,
                part_label: None, act_label: None,
            },
            Shot {
                id: "sh_hero".to_string(),
                title: "뒷걸음의 경건 (하이라이트)".to_string(),
                direction: "must_review: 셈과 야벳의 뒷걸음 표정 클로즈업".to_string(),
                duration_frames: 60,
                lines: vec![ShotLineRef {
                    line_id: "line_noah_01".to_string(),
                    offset_frames: 10,
                }],
                sheet_ids: vec!["sheet_shem_30s".to_string()],
                selected_take_id: None,
                approved_take_id: None,
                quality_tier: QualityTier::Highlight,
                blocking: None,
                first_frames: Vec::new(),
                selected_first_frame_id: None,
                approved_first_frame_id: None,
                no_first_frame: false,
                part_label: None, act_label: None,
            },
        ],
        takes: Vec::new(),
        repairs: Vec::new(),
        sheets: vec![
            Sheet {
                id: "sheet_noah_young33".to_string(),
                character_id: "chr_era1_noah".to_string(),
                age: "young33".to_string(),
                display_name: None,
                age_label: None,
                outfit: "거친 생삼베 겉옷".to_string(),
                views: FourViews::default(),
                forbid: vec!["철물 금지".to_string(), "현대 의복 금지".to_string()],
                locked: false,
            },
            Sheet {
                id: "sheet_shem_30s".to_string(),
                character_id: "chr_era1_shem".to_string(),
                age: "30s".to_string(),
                display_name: None,
                age_label: None,
                outfit: "크림 생삼베 겉옷".to_string(),
                views: FourViews::default(),
                forbid: vec!["곁눈질 금지".to_string(), "유리 금지".to_string()],
                locked: false,
            },
        ],
        sets: Vec::new(),
    };

    let history = ProjectHistoryV4::new();
    save_v4_workspace(dir, &project, &history).expect("save seeded workspace");
    let catalog = ModelCatalog::default_pre_gpu();
    catalog
        .save_atomic(dir.join(MODELS_V1_FILENAME))
        .expect("save default vcue_models.json");
}

#[test]
fn test1_real_gen09_import_v4_and_strict_gen08_refusal() {
    let guard_dir = test_workspace("gen08_guard");
    let env_root = director_root_from_env();
    let src_buf = env_root
        .clone()
        .unwrap_or_else(|| guard_dir.join("director_fixture"));
    let src: &Path = &src_buf;

    // 1. Always strictly refuse gen_08 and path traversal (direct API & CLI & --dry-run)
    for bad in ["gen_08", "GEN_08", "gen08", "../gen_08", "gen_09/../gen_08", ""] {
        let err = import_director_to_v4(src, bad, &guard_dir)
            .expect_err(&format!("must refuse unsafe episode_id '{bad}'"));
        assert!(
            err.to_ascii_lowercase().contains("gen_08")
                || err.to_ascii_lowercase().contains("forbidden"),
            "unexpected error for '{bad}': {err}"
        );
    }

    let opts = DispatchOptions {
        json: true,
        dry_run: false,
        root: Some(guard_dir.clone()),
    };
    let cli_refuse = dispatch(
        "import-v4",
        &json!({
            "director_root": src.display().to_string(),
            "episode": "gen_08",
            "out": guard_dir.to_string_lossy(),
        }),
        &opts,
    );
    assert!(!cli_refuse.ok && cli_refuse.exit_code != 0);

    let dry_refuse = dispatch(
        "import-v4",
        &json!({
            "director_root": src.display().to_string(),
            "episode": "gen_08",
            "out": guard_dir.to_string_lossy(),
        }),
        &DispatchOptions {
            dry_run: true,
            ..opts.clone()
        },
    );
    assert!(!dry_refuse.ok && dry_refuse.exit_code != 0);

    // 2. If VCUE_DIRECTOR_ROOT is set and episodes/gen_09 exists, verify full v4 import & CLI queries
    let Some(real_root) = env_root else {
        return;
    };
    if !real_root.join("episodes/gen_09/story.json").is_file() {
        return;
    }

    let out_dir = test_workspace("gen09_v4_real");
    let cli_opts = DispatchOptions {
        json: true,
        dry_run: false,
        root: Some(out_dir.clone()),
    };
    let imp = dispatch(
        "import-v4",
        &json!({
            "director_root": real_root.display().to_string(),
            "episode": "gen_09",
            "out": out_dir.to_string_lossy(),
        }),
        &cli_opts,
    );
    assert!(imp.ok, "import-v4 failed: {}", imp.human_text);
    assert!(out_dir.join(PROJECT_V4_FILENAME).is_file());
    assert!(out_dir.join(HISTORY_V4_FILENAME).is_file());
    assert!(out_dir.join(MODELS_V1_FILENAME).is_file());
    assert!(out_dir.join("vcue_cluster.json").is_file());

    let (project, _) = load_v4_workspace(&out_dir).expect("load imported gen_09 v4 project");
    assert_eq!(project.shots.len(), 6);
    assert_eq!(project.lines.len(), 3);
    assert!(project.sheets.len() >= 4);

    let summary = audit_project_tiers(&project);
    assert!(
        summary.standard_shots >= 2 && summary.highlight_shots >= 2,
        "gen_09 should classify both Standard and Highlight shots: {:?}",
        summary
    );

    // Verify must_review shots classified as Highlight
    assert_eq!(
        project.shot("gen09.a4.03a").unwrap().quality_tier,
        QualityTier::Highlight
    );
    assert_eq!(
        project.shot("gen09.a4.03b").unwrap().quality_tier,
        QualityTier::Highlight
    );
    assert_eq!(
        project.shot("gen09.a5.03").unwrap().quality_tier,
        QualityTier::Highlight
    );

    // Verify models & cluster safety invariants
    let models = ModelCatalog::load(out_dir.join(MODELS_V1_FILENAME)).expect("load vcue_models.json");
    assert!(!models.allow_live_gpu);
    assert_eq!(models.profiles.len(), 21);

    let cluster: ComputeClusterConfig =
        load_json(out_dir.join("vcue_cluster.json")).expect("load vcue_cluster.json");
    assert!(cluster.is_forbidden_gpu("reserved-llm", 7));

    // Verify models-status and tier-plan CLI commands
    let ms = dispatch("models-status", &json!({}), &cli_opts);
    assert!(ms.ok, "models-status failed: {}", ms.human_text);
    assert_eq!(ms.data["allow_live_gpu"], false);
    assert_eq!(ms.data["profile_count"], 21);

    let tp = dispatch("tier-plan", &json!({}), &cli_opts);
    assert!(tp.ok, "tier-plan failed: {}", tp.human_text);
    assert_eq!(tp.data["tier_summary"]["missing_take_shots"], 6);
}

#[test]
fn test2_full_three_tier_lifecycle_repair_prefilter_and_zero_drift_export() {
    let dir = test_workspace("full_lifecycle");
    seed_three_tier_workspace(&dir);
    let opts = DispatchOptions {
        json: true,
        dry_run: false,
        root: Some(dir.clone()),
    };

    // 1. Test tier-set + persistent undo/redo
    let promo = promote_shot_tier(&dir, "sh_draft", QualityTier::Standard).expect("promote tier");
    assert_eq!(promo.previous_tier, QualityTier::Draft);
    assert_eq!(promo.new_tier, QualityTier::Standard);
    let (mut p_undo, mut h_undo) = load_v4_workspace(&dir).expect("reload");
    undo_v4(&dir, &mut p_undo, &mut h_undo).expect("undo tier promote");
    assert_eq!(p_undo.shot("sh_draft").unwrap().quality_tier, QualityTier::Draft);

    // 2. Phase 1: DraftPass (TTS + Draft Video across all 3 shots)
    let draft_cli = dispatch("batch-phase", &json!({"phase": "draft"}), &opts);
    assert!(draft_cli.ok, "DraftPass failed: {}", draft_cli.human_text);
    let (proj_after_draft, _) = load_v4_workspace(&dir).expect("load after draft");
    assert!(proj_after_draft.lines.iter().all(|l| l.audio.is_some()));
    assert_eq!(proj_after_draft.takes.len(), 3);
    for take in &proj_after_draft.takes {
        assert_eq!(take.quality_tier, Some(QualityTier::Draft));
    }
    let draft_take_ids: Vec<String> = proj_after_draft.takes.iter().map(|t| t.id.clone()).collect();

    // Synthesize stereo 48kHz BGM too
    let bgm_cli = dispatch("run-stage", &json!({"stage": "bgm", "tier": "standard"}), &opts);
    assert!(bgm_cli.ok, "BgmMusic stage failed: {}", bgm_cli.human_text);

    // 3. Phase 2: StandardFillPass (mark sh_std text-only; generate & approve sh_hero first frame)
    let (mut p_gate, mut h_gate) = load_v4_workspace(&dir).expect("reload before std pass");
    set_shot_no_first_frame(&mut p_gate, &mut h_gate, "sh_std", true).expect("sh_std text-only");
    save_v4_workspace(&dir, &p_gate, &h_gate).expect("save sh_std mode");
    run_stage(&dir, &StageRunRequest {
        stage: ModelStage::ShotKeyframe,
        tier_override: Some(QualityTier::Highlight),
        shot_id: Some("sh_hero".to_string()),
        backend_override: Some(ModelBackendKind::MockSynthetic),
        max_items: Some(1),
    }).expect("generate sh_hero keyframe candidate");
    let (mut p_kf, mut h_kf) = load_v4_workspace(&dir).expect("reload after sh_hero keyframe");
    let hero_kf_id = p_kf.shot("sh_hero").unwrap().selected_first_frame_id.clone().expect("kf");
    approve_shot_first_frame(&mut p_kf, &mut h_kf, "sh_hero", &hero_kf_id).expect("approve kf");
    save_v4_workspace(&dir, &p_kf, &h_kf).expect("save sh_hero approval");

    // Under R4 honesty rules, MockSynthetic takes are flagged as MockOnly (not production-ready).
    let std_rep = run_production_phase(
        &dir,
        ProductionPhase::StandardFillPass,
        Some(ModelBackendKind::MockSynthetic),
        None,
        None,
    )
    .expect("StandardFillPass");
    assert_eq!(std_rep.tier_summary.missing_take_shots, 0);
    assert!(std_rep
        .tier_summary
        .per_shot
        .iter()
        .all(|s| matches!(s.status, ShotTierStatus::MockOnly { .. })));

    // 4. Phase 3: HighlightHeroPass (locks 4-view sheets, generates keyframe, creates 2-3 Highlight takes)
    let hi_rep = run_production_phase(
        &dir,
        ProductionPhase::HighlightHeroPass,
        Some(ModelBackendKind::MockSynthetic),
        None,
        None,
    )
    .expect("HighlightHeroPass");
    assert_eq!(hi_rep.tier_summary.missing_take_shots, 0);
    assert_eq!(hi_rep.tier_summary.ready_shots, 0);
    assert!(hi_rep
        .tier_summary
        .per_shot
        .iter()
        .all(|s| matches!(s.status, ShotTierStatus::MockOnly { .. })));

    let (mut proj_after_hi, hist_after_hi) = load_v4_workspace(&dir).expect("load after highlight");
    // Sheet for sh_hero must have all 4 views AND be locked!
    let shem_sheet = proj_after_hi.sheet("sheet_shem_30s").expect("sheet_shem_30s");
    assert_eq!(shem_sheet.views.iter_named().count(), 4);
    assert!(shem_sheet.locked, "HighlightHeroPass must lock 4-view sheet");
    // Mock keyframe PNG must exist in isolated keyframes/mock/ without overwriting originals
    let kf_mock_dir = dir.join("keyframes/mock");
    assert!(kf_mock_dir.is_dir(), "keyframes/mock dir must exist");
    let has_hero_kf = fs::read_dir(&kf_mock_dir)
        .expect("read keyframes/mock")
        .filter_map(Result::ok)
        .any(|e| {
            let n = e.file_name().to_string_lossy().into_owned();
            n.starts_with("sh_hero_highlight_mock_") && n.ends_with(".png")
        });
    assert!(has_hero_kf, "mock highlight keyframe PNG must exist in keyframes/mock/");
    // Multiple distinct-seed Highlight takes created for sh_hero; older Draft takes remain immutable!
    let hero_hi_takes: Vec<_> = proj_after_hi
        .takes
        .iter()
        .filter(|t| t.shot_id == "sh_hero" && t.quality_tier == Some(QualityTier::Highlight))
        .collect();
    assert!(
        hero_hi_takes.len() >= 2,
        "Highlight must generate multi-candidate takes, got {}",
        hero_hi_takes.len()
    );
    assert_ne!(
        hero_hi_takes[0].recipe.as_ref().unwrap().seed,
        hero_hi_takes[1].recipe.as_ref().unwrap().seed,
        "Highlight candidates must use distinct seeds"
    );
    for old_id in &draft_take_ids {
        assert!(
            proj_after_hi.take(old_id).is_some(),
            "prior Draft take '{old_id}' must remain immutable"
        );
    }

    // 5. Phase 4: RepairPass on sh_hero (KeepAfter dual-seam verification at Highlight 22f overlap)
    let hero_base_id = proj_after_hi
        .shot("sh_hero")
        .unwrap()
        .selected_take_id
        .clone()
        .expect("sh_hero selected take");
    proj_after_hi.repairs.push(Repair {
        id: "rep_hero_01".to_string(),
        base_take_id: hero_base_id,
        defect: [22, 38],
        before_frame: 6,
        after: RepairAfter::KeepAfter { frame: 56 },
        instruction: "하이라이트 뒷걸음 손동작 자연스럽게 수선".to_string(),
        candidate_take_ids: Vec::new(),
        chosen_take_id: None,
    });
    save_v4_workspace(&dir, &proj_after_hi, &hist_after_hi).expect("save active repair");

    let rep_phase = run_production_phase(
        &dir,
        ProductionPhase::RepairPass,
        Some(ModelBackendKind::MockSynthetic),
        Some("sh_hero"),
        None,
    )
    .expect("RepairPass");
    assert_eq!(rep_phase.stage_reports.len(), 1);
    assert_eq!(rep_phase.stage_reports[0].executed_count, 1);
    let cand_take_id = rep_phase.stage_reports[0].items[0].produced_take_ids[0].clone();
    assert!(
        rep_phase.stage_reports[0].items[0]
            .note
            .contains("entry=")
            && rep_phase.stage_reports[0].items[0]
                .note
                .contains("exit="),
        "KeepAfter repair must report both entry and exit seam verification"
    );

    // Review both seams and adopt non-destructively
    let (mut proj_rep, mut hist_rep) = load_v4_workspace(&dir).expect("reload after repair");
    mark_seam_reviewed(&dir, &proj_rep, &mut hist_rep, "rep_hero_01", &cand_take_id, false)
        .expect("mark entry seam");
    mark_seam_reviewed(&dir, &proj_rep, &mut hist_rep, "rep_hero_01", &cand_take_id, true)
        .expect("mark exit seam");
    adopt_repair_candidate(&dir, &mut proj_rep, &mut hist_rep, "rep_hero_01", &cand_take_id, true)
        .expect("adopt verified highlight repair candidate");

    // 6. Run Audio Prefilter across chapter lines + BGM
    let pf = run_chapter_prefilter(&dir, None).expect("run_chapter_prefilter");
    assert_eq!(pf.line_reports.len(), 2);
    assert_eq!(pf.bgm_reports.len(), 1);
    assert_eq!(
        pf.review_needed_count, 0,
        "synthesized 48kHz voice/BGM must pass DSP prefilter: {:?}",
        pf.line_reports
    );
    assert_eq!(pf.external_plugin_statuses.len(), 4);
    for st in &pf.external_plugin_statuses {
        assert!(!st.allow_live_gpu);
        assert_eq!(st.status, "gpu_locked");
    }

    let pf_cli = dispatch("prefilter", &json!({}), &opts);
    assert!(pf_cli.ok, "prefilter CLI failed: {}", pf_cli.human_text);

    // 7. FinalMaster export MUST refuse mock takes, while DraftPreview exports with 0-frame drift!
    let out_mp4 = dir.join("exports/gen09_e2e_final.mp4");
    let (final_proj, _) = load_v4_workspace(&dir).expect("reload before export");
    let final_err = export_v4_chapter(&dir, &final_proj, &out_mp4)
        .expect_err("FinalMaster export must reject mock takes");
    assert!(
        final_err.contains("목업"),
        "expected mock refusal message, got: {final_err}"
    );
    let exp = export_v4_chapter_with_mode(
        &dir,
        &final_proj,
        &out_mp4,
        ExportMode::DraftPreview,
        None,
    )
    .expect("DraftPreview export_v4_chapter_with_mode");
    assert!(exp.has_mock_takes);
    assert_eq!(exp.mode, ExportMode::DraftPreview);
    assert!(exp.output_mp4.is_file());
    let expected_frames = 36 + 48 + 60;
    assert_eq!(exp.total_frames, expected_frames);
    assert_eq!(
        exp.probed_frames, expected_frames,
        "final exported MP4 must have 0-frame drift"
    );
    let ffmpeg = find_ffmpeg_bin().expect("locate ffmpeg");
    let probed = probe_video_info(&ffmpeg, &out_mp4).expect("probe exported mp4");
    assert_eq!(probed.frame_count, expected_frames);
}

#[test]
fn test3_comfyui_dry_run_tickets_refuse_live_gpu_and_gpu7() {
    let dir = test_workspace("comfyui_dry_run");
    seed_three_tier_workspace(&dir);
    let (mut p_dry, mut h_dry) = load_v4_workspace(&dir).expect("load comfyui dry-run ws");
    set_shot_no_first_frame(&mut p_dry, &mut h_dry, "sh_draft", true)
        .expect("allow text-only on sh_draft for highlight ticket test");
    save_v4_workspace(&dir, &p_dry, &h_dry).expect("save dry-run mode");
    let opts = DispatchOptions {
        json: true,
        dry_run: false,
        root: Some(dir.clone()),
    };

    // Emit dry-run tickets for stages without ever touching live GPU
    for stage in ["tts", "bgm", "sheet", "keyframe", "video", "prefilter"] {
        let out = dispatch(
            "run-stage",
            &json!({
                "stage": stage,
                "tier": "highlight",
                "backend": "comfyui",
                "limit": 1,
            }),
            &opts,
        );
        assert!(out.ok, "comfyui dry-run stage '{stage}' failed: {}", out.human_text);
        let tickets = out.data["report"]["tickets_emitted"]
            .as_array()
            .expect("tickets_emitted array");
        assert!(
            !tickets.is_empty(),
            "stage '{stage}' must emit a ComfyUI dry-run ticket in jobs/"
        );
        for t in tickets {
            let rel = t.as_str().unwrap();
            let abs = dir.join(rel);
            assert!(abs.is_file(), "ticket file missing: {}", abs.display());
            let ticket: GpuJobTicket = load_json(&abs).expect("valid GpuJobTicket JSON");
            assert_eq!(ticket.mode, GpuTicketMode::DryRunQueued);
            assert!(!ticket.live_submission_allowed);
            assert_ne!(ticket.target_endpoint.gpu_key, "reserved-llm:gpu7");
            assert!(!ticket.payload_sha256.is_empty());
            assert!(ticket.payload.get("1").is_some());
            assert!(ticket.payload.get("8").is_some());
        }
    }

    // Strict live GPU submission MUST be refused while allow_live_gpu == false
    let req = ComfyUiPayloadRequest {
        shot_id: Some("sh_hero".to_string()),
        prompt: "genesis ch09 reverse walk".to_string(),
        negative_prompt: vec!["modern clothes".to_string()],
        seed: 42,
        frame_count: 96,
        inputs: Vec::new(),
    };
    let live_err = prepare_live_gpu_ticket_guarded(
        &dir,
        ModelStage::VideoShot,
        QualityTier::Highlight,
        &req,
        None,
        None,
    )
    .expect_err("live GPU submission must be refused while allow_live_gpu=false");
    assert!(
        live_err.contains("allow_live_gpu") || live_err.contains("refused"),
        "unexpected live refusal error: {live_err}"
    );

    // Targeting reserved-llm:gpu7 MUST ALWAYS be refused
    let gpu7_err = prepare_live_gpu_ticket_guarded(
        &dir,
        ModelStage::VideoShot,
        QualityTier::Highlight,
        &req,
        Some("reserved-llm"),
        Some(7),
    )
    .expect_err("reserved-llm:gpu7 must always be refused");
    assert!(
        gpu7_err.contains("gpu7") || gpu7_err.contains("refused"),
        "unexpected gpu7 refusal error: {gpu7_err}"
    );
}

#[test]
fn test4_local_file_drop_ingestion_e2e_and_honest_cli_errors() {
    let dir = test_workspace("local_file_drop");
    seed_three_tier_workspace(&dir);
    let drop_dir = dir.join("drop_inbox");
    fs::create_dir_all(&drop_dir).expect("create drop_inbox");

    // 1. Seed real drop-in files into drop_inbox/ following `{id}_{stage}_{tier}*` naming
    let (project, _) = load_v4_workspace(&dir).expect("load seeded workspace");
    let line1 = project.line("line_god_01").unwrap();
    synthesize_voice_line_wav(
        &drop_dir.join("line_god_01_tts_voice_standard.wav"),
        line1,
        QualityTier::Standard,
        77,
    )
    .expect("synth drop voice wav");

    // 4-view sheet drop files
    let tmp_sheets = dir.join("tmp_drop_sheets");
    let sheet_paths = synthesize_four_view_sheet_pngs(
        &tmp_sheets,
        "noah",
        88,
        SynthTierStyle::Standard,
    )
    .expect("synth drop 4-view pngs");
    fs::copy(
        &sheet_paths.front,
        drop_dir.join("sheet_noah_young33_character_sheet_4view_standard_front.png"),
    )
    .unwrap();
    fs::copy(
        &sheet_paths.left,
        drop_dir.join("sheet_noah_young33_character_sheet_4view_standard_left.png"),
    )
    .unwrap();
    fs::copy(
        &sheet_paths.right,
        drop_dir.join("sheet_noah_young33_character_sheet_4view_standard_right.png"),
    )
    .unwrap();
    fs::copy(
        &sheet_paths.back,
        drop_dir.join("sheet_noah_young33_character_sheet_4view_standard_back.png"),
    )
    .unwrap();

    // Keyframe + VideoShot drop files for sh_std
    synthesize_keyframe_png(
        &drop_dir.join("sh_std_shot_keyframe_standard.png"),
        672,
        384,
        99,
        SynthTierStyle::Standard,
    )
    .expect("synth drop keyframe");
    let drop_mp4 = drop_dir.join("sh_std_video_shot_standard.mp4");
    synthesize_shot_mp4(
        &drop_mp4,
        &SynthVisualSpec::new(672, 384, 24, 48, 99, SynthTierStyle::Standard, "drop_std"),
    )
    .expect("synth drop shot mp4");

    // 2. Run LocalFileDrop stages for TTS, Sheet, Keyframe -> approve keyframe -> VideoShot
    for (stage, shot_opt) in [
        (ModelStage::TtsVoice, Some("sh_std")),
        (ModelStage::CharacterSheet4View, Some("sh_std")),
        (ModelStage::ShotKeyframe, Some("sh_std")),
    ] {
        let rep = run_stage(
            &dir,
            &StageRunRequest {
                stage,
                tier_override: Some(QualityTier::Standard),
                shot_id: shot_opt.map(str::to_string),
                backend_override: Some(ModelBackendKind::LocalFileDrop),
                max_items: None,
            },
        )
        .unwrap_or_else(|e| panic!("drop stage {stage} failed: {e}"));
        assert_eq!(rep.executed_count, 1, "expected 1 executed for {stage}");
    }
    let (mut p_kf_drop, mut h_kf_drop) = load_v4_workspace(&dir).expect("reload after kf drop");
    let drop_kf_id = p_kf_drop.shot("sh_std").unwrap().selected_first_frame_id.clone().expect("kf");
    assert!(p_kf_drop.shot("sh_std").unwrap().approved_first_frame_id.is_none());
    approve_shot_first_frame(&mut p_kf_drop, &mut h_kf_drop, "sh_std", &drop_kf_id).expect("approve");
    save_v4_workspace(&dir, &p_kf_drop, &h_kf_drop).expect("save approved keyframe");
    let vid_drop_rep = run_stage(&dir, &StageRunRequest {
        stage: ModelStage::VideoShot,
        tier_override: Some(QualityTier::Standard),
        shot_id: Some("sh_std".to_string()),
        backend_override: Some(ModelBackendKind::LocalFileDrop),
        max_items: None,
    }).expect("drop stage VideoShot after keyframe approval");
    assert_eq!(vid_drop_rep.executed_count, 1);

    let (mut p_after_drop, hist_after_drop) = load_v4_workspace(&dir).expect("reload after drop");
    let line_audio = p_after_drop.line("line_god_01").unwrap().audio.as_ref().unwrap();
    assert!(dir.join(&line_audio.path).is_file());
    assert_eq!(
        p_after_drop.sheet("sheet_noah_young33").unwrap().views.iter_named().count(),
        4
    );
    let drop_take_id = p_after_drop
        .shot("sh_std")
        .unwrap()
        .selected_take_id
        .clone()
        .expect("dropped take selected");
    let drop_take = p_after_drop.take(&drop_take_id).unwrap();
    assert_eq!(drop_take.origin, TakeOrigin::Imported);
    assert_eq!(drop_take.quality_tier, Some(QualityTier::Standard));
    assert_eq!(drop_take.frame_count, 48);

    // 3. Also verify LocalFileDrop for VideoRepairBridge (Standard = Wan 17f overlap)
    let base_abs = dir.join(&drop_take.video.path);
    synthesize_repair_bridge_mp4(
        &base_abs,
        4,
        Some(44),
        40,
        17,
        555,
        SynthTierStyle::Standard,
        &drop_dir.join("sh_std_video_repair_bridge_standard.mp4"),
    )
    .expect("synth drop repair bridge");
    p_after_drop.repairs.push(Repair {
        id: "rep_drop_01".to_string(),
        base_take_id: drop_take_id,
        defect: [16, 30],
        before_frame: 4,
        after: RepairAfter::KeepAfter { frame: 44 },
        instruction: "드롭 브리지 수선 검증".to_string(),
        candidate_take_ids: Vec::new(),
        chosen_take_id: None,
    });
    save_v4_workspace(&dir, &p_after_drop, &hist_after_drop).expect("save drop repair");

    let rep_drop = run_stage(
        &dir,
        &StageRunRequest {
            stage: ModelStage::VideoRepairBridge,
            tier_override: Some(QualityTier::Standard),
            shot_id: Some("sh_std".to_string()),
            backend_override: Some(ModelBackendKind::LocalFileDrop),
            max_items: None,
        },
    )
    .expect("drop repair bridge stage");
    assert_eq!(rep_drop.executed_count, 1);
    assert!(MIN_SEAM_PSNR_DB >= 38.0);
    assert_eq!(PIPELINE_AUDIO_SAMPLE_RATE, 48_000);

    // 4. Honest CLI errors on invalid/missing arguments
    let opts = DispatchOptions {
        json: true,
        dry_run: false,
        root: Some(dir),
    };
    for (cmd, args) in [
        ("tier-set", json!({"shot": "sh_std"})),
        ("tier-set", json!({"shot": "sh_std", "tier": "ultra"})),
        ("run-stage", json!({})),
        ("run-stage", json!({"stage": "bogus"})),
        ("batch-phase", json!({})),
        ("batch-phase", json!({"phase": "bogus"})),
        ("import-v4", json!({})),
    ] {
        let out = dispatch(cmd, &args, &opts);
        assert!(
            !out.ok && out.exit_code != 0,
            "command '{cmd}' with invalid args {args} must fail honestly"
        );
    }
}
