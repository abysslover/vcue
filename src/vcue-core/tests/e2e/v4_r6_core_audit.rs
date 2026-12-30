//! R6 external audit Wave 1 verification suite (`vcue-core`):
//! - P0-2: Non-project overwrite guard outside `exports/` unless `--overwrite` / `allow_overwrite`,
//!         re-export inside `exports/` allowed without `--overwrite`, and unconditional protection
//!         of project-referenced assets and `vcue_*.json` even with `--overwrite`.
//! - P0-3: Independent generated (`TakeOrigin::Generated`) and dropped (`TakeOrigin::Imported`)
//!         takes ALWAYS set `parent_take_id == None` (no mock provenance taint across independent takes).
//! - P0-4: Chapter dialogue line timing validation (duplicate line assignment across shots or within
//!         one shot, overlapping voices within a shot, and voice exceeding shot duration) blocking
//!         `FinalMaster` while allowing `DraftPreview`, plus `line_audio_duration_frames`,
//!         `next_free_line_offset_frames`, `line_assigned_shot_id`, and `set_shot_line_offset`.
//! - P0-5: `update_line_text_safely` clears stale `tts_text = None` and triggers
//!         `is_audio_stale_for_text()`, and `run_stage` TTS cleanly uses updated `&line.text`.
//! - BGM-only mock FinalMaster test: real video + real voice + mock BGM (`audio/mock/bgm_0001.wav`)
//!   is strictly blocked by `FinalMaster` and allowed by `DraftPreview`.

use serde_json::json;
use std::f32::consts::PI;
use std::fs;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};
use vcue_audio::{write_wav_pcm16, WavAudio};
use vcue_core::v4_sample::{SAMPLE_SHOT1_ID, SAMPLE_SHOT2_ID};
use vcue_core::{
    assign_line_to_shot, create_gen09_sample_project, dispatch, export_v4_chapter,
    export_v4_chapter_with_mode, export_v4_chapter_with_options, line_assigned_shot_id,
    line_audio_duration_frames, load_v4_workspace, next_free_line_offset_frames, run_cli,
    run_stage, save_v4_workspace_pair, set_shot_line_offset, set_shot_no_first_frame, undo_v4,
    update_line_text_safely,
    validate_chapter_line_timings, DispatchOptions, ExportMode, StageRunRequest,
};
use vcue_job::{ModelBackendKind, ModelCatalog, ModelStage, MODELS_V1_FILENAME};
use vcue_model::{
    is_mock_asset_path, sha256_bytes, sha256_file, FileRef, Line, QualityTier, ShotLineRef,
    TakeOrigin, PROJECT_V4_FILENAME,
};

fn r6_dir(tag: &str) -> PathBuf {
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    let dir = crate::base_temp_dir().join(format!(
        "vcue_r6_core_{tag}_{}_{}",
        std::process::id(),
        nanos
    ));
    let _ = fs::remove_dir_all(&dir);
    dir
}

fn write_short_voice_wav(path: &Path, duration_sec: f32, freq_hz: f32) -> FileRef {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).expect("create audio parent dir");
    }
    let sr = 48_000u32;
    let total = ((sr as f32) * duration_sec).round() as usize;
    let samples: Vec<f32> = (0..total)
        .map(|i| {
            let t = (i as f32) / (sr as f32);
            0.22 * (2.0 * PI * freq_hz * t).sin()
        })
        .collect();
    write_wav_pcm16(
        path,
        &WavAudio {
            sample_rate: sr,
            channels: 1,
            samples,
        },
    )
    .expect("write short voice wav");
    FileRef {
        path: path.to_string_lossy().into_owned(),
        sha256: sha256_file(path).expect("sha256 short voice wav"),
    }
}

#[test]
fn p0_2_export_overwrite_guard_outside_exports_and_project_asset_protection() {
    let dir = r6_dir("p0_2_overwrite_guard");
    create_gen09_sample_project(&dir).expect("create sample project");
    let (project, _) = load_v4_workspace(&dir).expect("load workspace");

    let cand_abs = dir.join("media/candidates/cand_bridge_good_a.mp4");
    let cand_orig_sha = sha256_file(&cand_abs).expect("sha256 cand_bridge_good_a.mp4");
    let shot1_abs = dir.join("media/shot1_base.mp4");
    let shot1_orig_sha = sha256_file(&shot1_abs).expect("sha256 shot1_base.mp4");
    let proj_json_abs = dir.join(PROJECT_V4_FILENAME);
    let proj_orig_sha = sha256_file(&proj_json_abs).expect("sha256 vcue_project.json");

    // 1. CLI `v4-export` targeting existing non-project candidate outside `exports/` MUST fail
    //    without `--overwrite` (exit 1) and preserve SHA-256 without leaving temp files.
    let cli_denied = dispatch(
        "v4-export",
        &json!({ "out": cand_abs.to_string_lossy() }),
        &DispatchOptions {
            root: Some(dir.clone()),
            json: true,
            dry_run: false,
        },
    );
    assert_eq!(cli_denied.exit_code, 1, "expected exit 1 without --overwrite");
    assert!(
        cli_denied.human_text.contains("outside exports/")
            && cli_denied.human_text.contains("--overwrite"),
        "unexpected error: {}",
        cli_denied.human_text
    );
    assert_eq!(
        sha256_file(&cand_abs).expect("re-hash cand"),
        cand_orig_sha,
        "cand_bridge_good_a.mp4 SHA-256 must be unchanged"
    );
    let cand_tmps: Vec<_> = fs::read_dir(dir.join("media/candidates"))
        .unwrap()
        .filter_map(Result::ok)
        .filter(|e| e.file_name().to_string_lossy().contains(".vcue_tmp."))
        .collect();
    assert!(cand_tmps.is_empty(), "must fail before creating any temp file");

    // Also verify `run_cli` exit code 1 and `exports/../` traversal guard
    let dotdot_cand = dir
        .join("exports")
        .join("..")
        .join("media")
        .join("candidates")
        .join("cand_bridge_good_a.mp4");
    let rc_denied = run_cli(&[
        "v4-export".to_string(),
        "--root".to_string(),
        dir.to_string_lossy().into_owned(),
        "--out".to_string(),
        dotdot_cand.to_string_lossy().into_owned(),
    ]);
    assert_eq!(rc_denied, 1, "run_cli without --overwrite must exit 1");
    assert_eq!(sha256_file(&cand_abs).unwrap(), cand_orig_sha);

    // 2. Exporting into `exports/chapter_export.mp4` succeeds initially AND on re-export without --overwrite
    let exports_mp4 = dir.join("exports/chapter_export.mp4");
    let rep1 = export_v4_chapter(&dir, &project, &exports_mp4)
        .expect("initial export inside exports/ must succeed");
    assert!(rep1.verified_ok);
    let rep2 = export_v4_chapter(&dir, &project, &exports_mp4)
        .expect("re-export inside exports/ must succeed without allow_overwrite");
    assert!(rep2.verified_ok);

    // 3. `--overwrite` allows replacing an unreferenced non-project file outside `exports/`
    let rc_allowed = run_cli(&[
        "v4-export".to_string(),
        "--root".to_string(),
        dir.to_string_lossy().into_owned(),
        "--out".to_string(),
        cand_abs.to_string_lossy().into_owned(),
        "--overwrite".to_string(),
    ]);
    assert_eq!(rc_allowed, 0, "run_cli with --overwrite must replace non-project file");
    assert_ne!(
        sha256_file(&cand_abs).unwrap(),
        cand_orig_sha,
        "cand_bridge_good_a.mp4 should now contain the exported chapter MP4"
    );

    // 4. Even WITH `--overwrite` / `allow_overwrite = true`, project-referenced assets and
    //    `vcue_*.json` MUST STILL BE REFUSED unconditionally!
    let cli_proj_asset = dispatch(
        "v4-export",
        &json!({ "out": shot1_abs.to_string_lossy(), "overwrite": true }),
        &DispatchOptions {
            root: Some(dir.clone()),
            json: true,
            dry_run: false,
        },
    );
    assert_eq!(
        cli_proj_asset.exit_code, 1,
        "project-referenced media/shot1_base.mp4 must NEVER be overwritten even with --overwrite"
    );
    assert!(
        cli_proj_asset
            .human_text
            .contains("refusing to export over project-referenced asset file"),
        "unexpected error: {}",
        cli_proj_asset.human_text
    );
    assert_eq!(sha256_file(&shot1_abs).unwrap(), shot1_orig_sha);

    let err_json = export_v4_chapter_with_options(
        &dir,
        &project,
        &proj_json_abs,
        ExportMode::DraftPreview,
        true,
        None,
    )
    .expect_err("vcue_project.json must never be overwritten even with allow_overwrite=true");
    assert!(err_json.contains("refusing to export over project-referenced asset file"));
    assert_eq!(sha256_file(&proj_json_abs).unwrap(), proj_orig_sha);

    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn p0_3_pipeline_video_generated_and_imported_takes_have_none_parent_take_id() {
    let dir = r6_dir("p0_3_parent_take_id");
    create_gen09_sample_project(&dir).expect("create sample project");
    let (mut p0, mut h0) = load_v4_workspace(&dir).expect("load sample");
    set_shot_no_first_frame(&mut p0, &mut h0, SAMPLE_SHOT2_ID, true)
        .expect("allow text-only on shot 2");
    save_v4_workspace_pair(&dir, &p0, &h0).expect("save shot 2 mode");

    // 1. Run VideoShot MockSynthetic at Highlight tier (2 independent generated candidates)
    let gen_rep = run_stage(
        &dir,
        &StageRunRequest {
            stage: ModelStage::VideoShot,
            tier_override: Some(QualityTier::Highlight),
            shot_id: Some(SAMPLE_SHOT2_ID.to_string()),
            backend_override: Some(ModelBackendKind::MockSynthetic),
            max_items: None,
        },
    )
    .expect("run VideoShot MockSynthetic");
    assert_eq!(gen_rep.executed_count, 1);
    let produced_ids = &gen_rep.items[0].produced_take_ids;
    assert_eq!(produced_ids.len(), 2, "Highlight tier produces 2 independent takes");

    let (proj_after_gen, _) = load_v4_workspace(&dir).expect("reload after gen");
    for take in &proj_after_gen.takes {
        if matches!(take.origin, TakeOrigin::Generated | TakeOrigin::Imported) {
            assert_eq!(
                take.parent_take_id, None,
                "independent {:?} take '{}' must have parent_take_id == None",
                take.origin, take.id
            );
        }
    }
    // Currently selected take on shot 2 is a mock generated take
    let mock_sel = proj_after_gen
        .shot(SAMPLE_SHOT2_ID)
        .unwrap()
        .selected_take_id
        .as_deref()
        .unwrap();
    assert!(proj_after_gen.is_take_mock_or_derived(mock_sel));

    // 2. Drop an independent real MP4 onto the same shot (replacing mock take selection)
    let catalog = ModelCatalog::load(&dir.join(MODELS_V1_FILENAME)).expect("load catalog");
    let drop_dir = dir.join(&catalog.local_drop_dir);
    fs::create_dir_all(&drop_dir).expect("create drop dir");
    let drop_file = drop_dir.join(format!("{SAMPLE_SHOT2_ID}_video_shot_highlight.mp4"));
    fs::copy(dir.join("media/shot2_base.mp4"), &drop_file).expect("copy drop mp4");

    let drop_rep = run_stage(
        &dir,
        &StageRunRequest {
            stage: ModelStage::VideoShot,
            tier_override: Some(QualityTier::Highlight),
            shot_id: Some(SAMPLE_SHOT2_ID.to_string()),
            backend_override: Some(ModelBackendKind::LocalFileDrop),
            max_items: None,
        },
    )
    .expect("run VideoShot LocalFileDrop");
    assert_eq!(drop_rep.executed_count, 1);

    let (proj_after_drop, _) = load_v4_workspace(&dir).expect("reload after drop");
    let drop_take_id = proj_after_drop
        .shot(SAMPLE_SHOT2_ID)
        .unwrap()
        .selected_take_id
        .as_deref()
        .unwrap();
    let drop_take = proj_after_drop.take(drop_take_id).expect("dropped take");
    assert_eq!(drop_take.origin, TakeOrigin::Imported);
    assert_eq!(
        drop_take.parent_take_id, None,
        "independent dropped take must NOT inherit mock parent_take_id"
    );
    assert!(
        !proj_after_drop.is_take_mock_or_derived(drop_take_id),
        "independent dropped real take must NOT be tainted by previous mock take"
    );

    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn p0_4_line_timing_validation_blocks_final_master_and_helpers_place_cleanly() {
    let dir = r6_dir("p0_4_line_timings");
    create_gen09_sample_project(&dir).expect("create sample project");
    let (base_proj, _) = load_v4_workspace(&dir).expect("load workspace");
    let out_mp4 = dir.join("exports/p0_4.mp4");

    // Prepare 2 short real 1.0s (24f @ 24fps) voice WAVs inside workspace
    let wav_a_rel = "audio/line_short_a.wav";
    let wav_b_rel = "audio/line_short_b.wav";
    let mut ref_a = write_short_voice_wav(&dir.join(wav_a_rel), 1.0, 140.0);
    ref_a.path = wav_a_rel.to_string();
    let mut ref_b = write_short_voice_wav(&dir.join(wav_b_rel), 1.0, 170.0);
    ref_b.path = wav_b_rel.to_string();

    let text_a = "첫 번째 짧은 대사";
    let text_b = "두 번째 짧은 대사";
    let line_a = Line {
        id: "line_short_a".to_string(),
        speaker: "셈".to_string(),
        text: text_a.to_string(),
        tts_text: None,
        voice_id: "voice_shem".to_string(),
        audio: Some(ref_a),
        audio_text_sha256: Some(sha256_bytes(text_a.as_bytes())),
        subtitle_only: false,
    };
    let line_b = Line {
        id: "line_short_b".to_string(),
        speaker: "야벳".to_string(),
        text: text_b.to_string(),
        tts_text: None,
        voice_id: "voice_japheth".to_string(),
        audio: Some(ref_b),
        audio_text_sha256: Some(sha256_bytes(text_b.as_bytes())),
        subtitle_only: false,
    };
    assert_eq!(line_audio_duration_frames(&dir, &line_a, 24), Some(24));
    assert_eq!(line_audio_duration_frames(&dir, &line_b, 24), Some(24));

    // (a) Duplicate line assignment across 2 shots -> rejected by FinalMaster, allowed by DraftPreview
    {
        let mut dup_proj = base_proj.clone();
        dup_proj
            .shot_mut(SAMPLE_SHOT2_ID)
            .unwrap()
            .lines
            .push(ShotLineRef {
                line_id: "line_god_01".to_string(),
                offset_frames: 0,
            });
        let violations = validate_chapter_line_timings(&dir, &dup_proj);
        assert!(
            violations
                .iter()
                .any(|v| v.message_ko.contains("중복 배정") && v.message_ko.contains("line_god_01")),
            "expected duplicate violation, got: {violations:?}"
        );
        let err = export_v4_chapter(&dir, &dup_proj, &out_mp4)
            .expect_err("FinalMaster must reject duplicate line across 2 shots");
        assert!(err.contains("최종본 내보내기 차단") && err.contains("중복 배정"));
        let draft = export_v4_chapter_with_mode(
            &dir,
            &dup_proj,
            &out_mp4,
            ExportMode::DraftPreview,
            None,
        )
        .expect("DraftPreview allows duplicate line timing warning");
        assert!(draft.verified_ok);
    }

    // (b) 2 overlapping voice lines in 1 shot -> rejected by FinalMaster
    {
        let mut ov_proj = base_proj.clone();
        ov_proj.lines.push(line_a.clone());
        ov_proj.lines.push(line_b.clone());
        assert_eq!(assign_line_to_shot(&mut ov_proj, SAMPLE_SHOT2_ID, "line_short_a", 0), Ok(true));
        assert_eq!(assign_line_to_shot(&mut ov_proj, SAMPLE_SHOT2_ID, "line_short_b", 12), Ok(true));

        let violations = validate_chapter_line_timings(&dir, &ov_proj);
        assert!(
            violations.iter().any(|v| {
                v.shot_id == SAMPLE_SHOT2_ID && v.message_ko.contains("음성이 겹칩니다")
            }),
            "expected overlap violation, got: {violations:?}"
        );
        let err = export_v4_chapter(&dir, &ov_proj, &out_mp4)
            .expect_err("FinalMaster must reject overlapping voice lines in 1 shot");
        assert!(err.contains("최종본 내보내기 차단") && err.contains("음성이 겹칩니다"));
    }

    // (c) Voice line exceeding shot duration (110..134f > 120f) -> rejected by FinalMaster
    {
        let mut over_proj = base_proj.clone();
        over_proj.lines.push(line_a.clone());
        assert_eq!(
            assign_line_to_shot(&mut over_proj, SAMPLE_SHOT2_ID, "line_short_a", 110),
            Ok(true)
        );
        let violations = validate_chapter_line_timings(&dir, &over_proj);
        assert!(
            violations
                .iter()
                .any(|v| v.shot_id == SAMPLE_SHOT2_ID && v.message_ko.contains("초과합니다")),
            "expected duration overflow violation, got: {violations:?}"
        );
        let err = export_v4_chapter(&dir, &over_proj, &out_mp4)
            .expect_err("FinalMaster must reject voice line exceeding shot duration");
        assert!(err.contains("최종본 내보내기 차단") && err.contains("초과합니다"));
    }

    // (d) 2 short non-overlapping voice lines placed via `next_free_line_offset_frames` +
    //     `set_shot_line_offset` PASS `FinalMaster`!
    {
        let mut ok_proj = base_proj.clone();
        ok_proj.lines.push(line_a);
        ok_proj.lines.push(line_b);

        assert_eq!(next_free_line_offset_frames(&dir, &ok_proj, SAMPLE_SHOT2_ID), 0);
        assert_eq!(line_assigned_shot_id(&ok_proj, "line_short_a"), None);

        let off_a = next_free_line_offset_frames(&dir, &ok_proj, SAMPLE_SHOT2_ID);
        assert_eq!(assign_line_to_shot(&mut ok_proj, SAMPLE_SHOT2_ID, "line_short_a", off_a), Ok(true));
        assert_eq!(
            line_assigned_shot_id(&ok_proj, "line_short_a").as_deref(),
            Some(SAMPLE_SHOT2_ID)
        );

        let off_b = next_free_line_offset_frames(&dir, &ok_proj, SAMPLE_SHOT2_ID);
        assert_eq!(off_b, 24, "next free offset after 0..24f line must be 24");
        assert_eq!(assign_line_to_shot(&mut ok_proj, SAMPLE_SHOT2_ID, "line_short_b", off_b), Ok(true));

        // set_shot_line_offset edge cases + adjustment
        assert!(set_shot_line_offset(&mut ok_proj, "no_such_shot", "line_short_b", 30).is_err());
        assert!(set_shot_line_offset(&mut ok_proj, SAMPLE_SHOT1_ID, "line_short_b", 30).is_err());
        assert_eq!(set_shot_line_offset(&mut ok_proj, SAMPLE_SHOT2_ID, "line_short_b", 24), Ok(false));
        assert_eq!(set_shot_line_offset(&mut ok_proj, SAMPLE_SHOT2_ID, "line_short_b", 30), Ok(true));

        assert!(
            validate_chapter_line_timings(&dir, &ok_proj).is_empty(),
            "cleanly placed non-overlapping lines must have 0 timing violations"
        );
        let rep = export_v4_chapter(&dir, &ok_proj, &out_mp4)
            .expect("FinalMaster must pass for non-overlapping lines within shot bounds");
        assert!(rep.verified_ok);
        assert_eq!(rep.voice_count, 3);
    }

    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn p0_5_update_line_text_safely_clears_stale_tts_text_and_triggers_stale_audio() {
    let dir = r6_dir("p0_5_update_line_text");
    create_gen09_sample_project(&dir).expect("create sample project");
    let (mut proj, hist) = load_v4_workspace(&dir).expect("load workspace");

    // 1. Legacy line (audio_text_sha256: None) with stale tts_text
    let line = proj.line_mut("line_god_01").unwrap();
    line.tts_text = Some("옛 발음 대본".to_string());
    line.audio_text_sha256 = None;
    assert!(!line.is_audio_stale_for_text());

    // No-op edit returns false and keeps tts_text untouched
    let same = line.text.clone();
    assert!(!update_line_text_safely(line, same));
    assert_eq!(line.tts_text.as_deref(), Some("옛 발음 대본"));

    // Actual edit returns true, updates text, clears tts_text = None, and marks audio stale
    let new_text = "내가 내 무지개를 구름 사이에 두었나니".to_string();
    assert!(update_line_text_safely(line, new_text.clone()));
    assert_eq!(line.text, new_text);
    assert_eq!(line.tts_text, None, "stale tts_text MUST be cleared to None");
    assert!(
        line.is_audio_stale_for_text(),
        "editing text via update_line_text_safely must trigger is_audio_stale_for_text()"
    );
    save_v4_workspace_pair(&dir, &proj, &hist).expect("save edited line");

    // 2. Verify run_stage TtsVoice (ComfyUiWorkflow dry-run ticket) reads updated `&line.text`
    let ticket_rep = run_stage(
        &dir,
        &StageRunRequest {
            stage: ModelStage::TtsVoice,
            tier_override: Some(QualityTier::Standard),
            shot_id: Some(SAMPLE_SHOT1_ID.to_string()),
            backend_override: Some(ModelBackendKind::ComfyUiWorkflow),
            max_items: None,
        },
    )
    .expect("emit ComfyUI dry-run TTS ticket");
    let ticket_rel = ticket_rep.tickets_emitted.first().expect("ticket emitted");
    let ticket_json = fs::read_to_string(dir.join(ticket_rel)).expect("read ticket json");
    assert!(
        ticket_json.contains(&new_text),
        "TTS ticket must use updated line.text: {ticket_json}"
    );
    assert!(
        !ticket_json.contains("옛 발음 대본"),
        "TTS ticket must NEVER contain cleared stale tts_text"
    );

    // 3. Verify MockSynthetic TTS refresh updates audio_text_sha256 and clears staleness
    run_stage(
        &dir,
        &StageRunRequest {
            stage: ModelStage::TtsVoice,
            tier_override: Some(QualityTier::Standard),
            shot_id: Some(SAMPLE_SHOT1_ID.to_string()),
            backend_override: Some(ModelBackendKind::MockSynthetic),
            max_items: None,
        },
    )
    .expect("run MockSynthetic TTS");
    let (reloaded, _) = load_v4_workspace(&dir).expect("reload after TTS");
    let refreshed = reloaded.line("line_god_01").unwrap();
    assert_eq!(refreshed.tts_text, None);
    assert!(!refreshed.is_audio_stale_for_text());

    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn bgm_only_mock_blocked_by_final_master_allowed_by_draft_preview() {
    let dir = r6_dir("bgm_only_mock_final_master");
    create_gen09_sample_project(&dir).expect("create sample project");

    // Run ONLY BgmMusic MockSynthetic on a clean real-video + real-voice sample project
    let bgm_rep = run_stage(
        &dir,
        &StageRunRequest {
            stage: ModelStage::BgmMusic,
            tier_override: Some(QualityTier::Standard),
            shot_id: None,
            backend_override: Some(ModelBackendKind::MockSynthetic),
            max_items: None,
        },
    )
    .expect("run MockSynthetic BGM stage");
    assert_eq!(bgm_rep.executed_count, 1);

    let (proj, _) = load_v4_workspace(&dir).expect("reload workspace with mock BGM");

    // Verify video takes and voice lines are ALL real (non-mock), ONLY BGM is mock
    for shot in &proj.shots {
        let sel = shot.selected_take_id.as_deref().expect("selected take");
        assert!(
            !proj.is_take_mock_or_derived(sel),
            "video take '{sel}' must be real (non-mock)"
        );
    }
    for line in &proj.lines {
        let audio = line.audio.as_ref().expect("voice audio");
        assert!(
            !is_mock_asset_path(&audio.path),
            "voice '{}' must be real (non-mock)",
            audio.path
        );
    }
    let bgm_path = &proj.chapter.bgm_regions[0].audio.path;
    assert_eq!(bgm_path, "audio/mock/bgm_0001.wav");
    assert!(is_mock_asset_path(bgm_path));

    // FinalMaster MUST strictly block when ONLY BGM is mock!
    let out_final = dir.join("exports/bgm_mock_final.mp4");
    let err = export_v4_chapter(&dir, &proj, &out_final)
        .expect_err("FinalMaster MUST strictly block mock BGM even with real video + real voice");
    assert!(
        err.contains("목업") && err.contains("audio/mock/bgm_0001.wav"),
        "expected mock BGM block message, got: {err}"
    );
    assert!(!out_final.exists(), "blocked FinalMaster must not create output MP4");

    // DraftPreview MUST succeed and report mock flags honestly
    let out_draft = dir.join("exports/bgm_mock_draft.mp4");
    let draft = export_v4_chapter_with_mode(
        &dir,
        &proj,
        &out_draft,
        ExportMode::DraftPreview,
        None,
    )
    .expect("DraftPreview must allow BGM-only mock");
    assert!(draft.verified_ok);
    assert!(draft.has_mock_takes);
    assert!(draft.has_mock_assets);
    assert!(out_draft.is_file());

    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn p1_drop_redrop_preserves_first_file_bytes_and_undo_passes_final_master() {
    let dir = r6_dir("p1_drop_redrop_preserve");
    create_gen09_sample_project(&dir).expect("create sample project");

    let catalog = ModelCatalog::load(&dir.join(MODELS_V1_FILENAME)).expect("load catalog");
    let drop_dir = dir.join(&catalog.local_drop_dir);
    fs::create_dir_all(&drop_dir).expect("create drop_inbox");

    let (init_proj, _) = load_v4_workspace(&dir).expect("load initial workspace");
    let chapter_id = init_proj.chapter.id.clone();

    // 1. Voice line drop #1 -> saved to fixed drop filename with wav1_sha
    let voice_drop = drop_dir.join("line_god_01_tts_voice_standard.wav");
    write_short_voice_wav(&voice_drop, 1.0, 145.0);
    let wav1_bytes = fs::read(&voice_drop).expect("read voice wav1 bytes");
    let wav1_sha = sha256_file(&voice_drop).expect("sha256 voice wav1");

    let voice_rep1 = run_stage(
        &dir,
        &StageRunRequest {
            stage: ModelStage::TtsVoice,
            tier_override: Some(QualityTier::Standard),
            shot_id: Some(SAMPLE_SHOT1_ID.to_string()),
            backend_override: Some(ModelBackendKind::LocalFileDrop),
            max_items: None,
        },
    )
    .expect("voice drop #1");
    assert_eq!(voice_rep1.executed_count, 1);
    let (proj_v1, _) = load_v4_workspace(&dir).expect("reload after voice drop #1");
    let v1_ref = proj_v1
        .line("line_god_01")
        .unwrap()
        .audio
        .clone()
        .expect("voice drop #1 FileRef");
    assert_eq!(v1_ref.sha256, wav1_sha);
    assert_eq!(voice_rep1.items[0].produced_files, vec![v1_ref.path.clone()]);

    // Re-dropping IDENTICAL bytes reuses the existing destination without allocating a sibling
    let voice_rep1_same = run_stage(
        &dir,
        &StageRunRequest {
            stage: ModelStage::TtsVoice,
            tier_override: Some(QualityTier::Standard),
            shot_id: Some(SAMPLE_SHOT1_ID.to_string()),
            backend_override: Some(ModelBackendKind::LocalFileDrop),
            max_items: None,
        },
    )
    .expect("voice idempotent re-drop");
    assert_eq!(
        voice_rep1_same.items[0].produced_files,
        vec![v1_ref.path.clone()],
        "identical re-drop must reuse existing destination cleanly"
    );

    // 2. Voice line drop #2 with DIFFERENT bytes -> must NEVER overwrite drop #1!
    write_short_voice_wav(&voice_drop, 1.1, 235.0);
    let wav2_bytes = fs::read(&voice_drop).expect("read voice wav2 bytes");
    let wav2_sha = sha256_file(&voice_drop).expect("sha256 voice wav2");
    assert_ne!(wav1_sha, wav2_sha);

    let voice_rep2 = run_stage(
        &dir,
        &StageRunRequest {
            stage: ModelStage::TtsVoice,
            tier_override: Some(QualityTier::Standard),
            shot_id: Some(SAMPLE_SHOT1_ID.to_string()),
            backend_override: Some(ModelBackendKind::LocalFileDrop),
            max_items: None,
        },
    )
    .expect("voice drop #2");
    assert_eq!(voice_rep2.executed_count, 1);
    let (proj_v2, _) = load_v4_workspace(&dir).expect("reload after voice drop #2");
    let v2_ref = proj_v2
        .line("line_god_01")
        .unwrap()
        .audio
        .clone()
        .expect("voice drop #2 FileRef");
    assert_ne!(v2_ref.path, v1_ref.path, "drop #2 must allocate distinct filename");
    assert_eq!(v2_ref.sha256, wav2_sha);
    assert_eq!(voice_rep2.items[0].produced_files, vec![v2_ref.path.clone()]);
    assert_eq!(
        fs::read(dir.join(&v1_ref.path)).expect("read preserved voice #1"),
        wav1_bytes,
        "first voice drop file must be preserved byte-for-byte"
    );
    assert_eq!(sha256_file(&dir.join(&v1_ref.path)).unwrap(), wav1_sha);
    assert_eq!(
        fs::read(dir.join(&v2_ref.path)).expect("read voice #2"),
        wav2_bytes
    );

    // 3. BGM drop #1 & #2 with DIFFERENT bytes -> both preserved under distinct paths
    let bgm_drop = drop_dir.join(format!("{chapter_id}_bgm_music_standard.wav"));
    write_short_voice_wav(&bgm_drop, 3.0, 165.0);
    let bgm1_bytes = fs::read(&bgm_drop).expect("read bgm1 bytes");
    let bgm1_sha = sha256_file(&bgm_drop).expect("sha256 bgm1");
    let bgm_rep1 = run_stage(
        &dir,
        &StageRunRequest {
            stage: ModelStage::BgmMusic,
            tier_override: Some(QualityTier::Standard),
            shot_id: None,
            backend_override: Some(ModelBackendKind::LocalFileDrop),
            max_items: None,
        },
    )
    .expect("bgm drop #1");
    assert_eq!(bgm_rep1.executed_count, 1);
    let (proj_b1, _) = load_v4_workspace(&dir).expect("reload after bgm drop #1");
    let b1_ref = proj_b1.chapter.bgm_regions[0].audio.clone();
    assert_eq!(b1_ref.sha256, bgm1_sha);

    write_short_voice_wav(&bgm_drop, 3.0, 260.0);
    let bgm2_sha = sha256_file(&bgm_drop).expect("sha256 bgm2");
    assert_ne!(bgm1_sha, bgm2_sha);
    let bgm_rep2 = run_stage(
        &dir,
        &StageRunRequest {
            stage: ModelStage::BgmMusic,
            tier_override: Some(QualityTier::Standard),
            shot_id: None,
            backend_override: Some(ModelBackendKind::LocalFileDrop),
            max_items: None,
        },
    )
    .expect("bgm drop #2");
    assert_eq!(bgm_rep2.executed_count, 1);
    let (mut cur_proj, mut cur_hist) = load_v4_workspace(&dir).expect("reload after bgm drop #2");
    let b2_ref = cur_proj.chapter.bgm_regions[0].audio.clone();
    assert_ne!(b2_ref.path, b1_ref.path, "BGM drop #2 must allocate distinct filename");
    assert_eq!(b2_ref.sha256, bgm2_sha);
    assert_eq!(bgm_rep2.items[0].produced_files, vec![b2_ref.path.clone()]);
    assert_eq!(
        fs::read(dir.join(&b1_ref.path)).expect("read preserved bgm1"),
        bgm1_bytes
    );
    assert_eq!(sha256_file(&dir.join(&b1_ref.path)).unwrap(), bgm1_sha);

    // 4. Keyframe drop #1 & #2 with DIFFERENT bytes -> both preserved under distinct paths
    let kf_drop = drop_dir.join(format!("{SAMPLE_SHOT1_ID}_shot_keyframe_standard.png"));
    let kf1_bytes = b"\x89PNG\r\n\x1a\nkeyframe-v1-payload".to_vec();
    fs::write(&kf_drop, &kf1_bytes).expect("write kf1");
    let kf1_sha = sha256_file(&kf_drop).expect("sha256 kf1");
    let kf_rep1 = run_stage(
        &dir,
        &StageRunRequest {
            stage: ModelStage::ShotKeyframe,
            tier_override: Some(QualityTier::Standard),
            shot_id: Some(SAMPLE_SHOT1_ID.to_string()),
            backend_override: Some(ModelBackendKind::LocalFileDrop),
            max_items: None,
        },
    )
    .expect("keyframe drop #1");
    let kf1_path = kf_rep1.items[0].produced_files[0].clone();

    let kf2_bytes = b"\x89PNG\r\n\x1a\nkeyframe-v2-different-payload".to_vec();
    fs::write(&kf_drop, &kf2_bytes).expect("write kf2");
    let kf2_sha = sha256_file(&kf_drop).expect("sha256 kf2");
    let kf_rep2 = run_stage(
        &dir,
        &StageRunRequest {
            stage: ModelStage::ShotKeyframe,
            tier_override: Some(QualityTier::Standard),
            shot_id: Some(SAMPLE_SHOT1_ID.to_string()),
            backend_override: Some(ModelBackendKind::LocalFileDrop),
            max_items: None,
        },
    )
    .expect("keyframe drop #2");
    let kf2_path = kf_rep2.items[0].produced_files[0].clone();
    assert_ne!(kf2_path, kf1_path, "keyframe drop #2 must allocate distinct filename");
    assert_eq!(fs::read(dir.join(&kf1_path)).unwrap(), kf1_bytes);
    assert_eq!(sha256_file(&dir.join(&kf1_path)).unwrap(), kf1_sha);
    assert_eq!(sha256_file(&dir.join(&kf2_path)).unwrap(), kf2_sha);

    // 5. Latest snapshot passes FinalMaster export
    let latest_out = dir.join("exports/p1_latest_final.mp4");
    let latest_exp = export_v4_chapter(&dir, &cur_proj, &latest_out)
        .expect("latest snapshot must pass FinalMaster export");
    assert!(latest_exp.verified_ok);

    // 6. Undo back to BGM #1 -> SHA-256 matches and FinalMaster passes
    undo_v4(&dir, &mut cur_proj, &mut cur_hist).expect("undo BGM #2 -> BGM #1");
    assert_eq!(cur_proj.chapter.bgm_regions[0].audio, b1_ref);
    assert_eq!(
        sha256_file(&dir.join(&b1_ref.path)).unwrap(),
        cur_proj.chapter.bgm_regions[0].audio.sha256
    );
    let undo_bgm1_out = dir.join("exports/p1_undo_bgm1_final.mp4");
    let undo_bgm1_exp = export_v4_chapter(&dir, &cur_proj, &undo_bgm1_out)
        .expect("rolled-back BGM #1 snapshot must pass FinalMaster export");
    assert!(undo_bgm1_exp.verified_ok);

    // 7. Undo back through BGM #1 and Voice #2 to Voice #1 snapshot -> SHA-256 & FinalMaster pass!
    undo_v4(&dir, &mut cur_proj, &mut cur_hist).expect("undo BGM #1");
    undo_v4(&dir, &mut cur_proj, &mut cur_hist).expect("undo Voice #2 -> Voice #1");
    let restored_voice = cur_proj
        .line("line_god_01")
        .unwrap()
        .audio
        .as_ref()
        .expect("restored voice #1 FileRef");
    assert_eq!(restored_voice, &v1_ref);
    assert_eq!(sha256_file(&dir.join(&restored_voice.path)).unwrap(), wav1_sha);

    let undo_v1_out = dir.join("exports/p1_undo_voice1_final.mp4");
    let undo_v1_exp = export_v4_chapter(&dir, &cur_proj, &undo_v1_out)
        .expect("rolled-back Voice #1 snapshot must pass FinalMaster export");
    assert!(undo_v1_exp.verified_ok);

    let _ = fs::remove_dir_all(&dir);
}
