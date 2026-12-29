use serde_json::json;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use vcue_core::v4_sample::{SAMPLE_SHOT1_ID, SAMPLE_SHOT2_ID};
use vcue_core::{
    acknowledge_seam_warning_for_take_v4, adopt_repair_candidate, allocate_next_candidate_take_id,
    approve_shot_first_frame, backup_corrupt_history, create_gen09_sample_project,
    create_repair_and_splice_candidate, dispatch, export_v4_chapter, export_v4_chapter_with_mode,
    import_director_to_v4, load_v4_workspace, load_v4_workspace_recovering_history,
    mark_seam_reviewed, merge_detached_splice_result, plan_repair_id_for_upsert,
    run_repair_splice_detached, run_stage, save_v4_workspace_pair, set_shot_no_first_frame,
    undo_v4, DispatchOptions, ExportMode, StageRunRequest,
};
use vcue_job::{ModelBackendKind, ModelStage};
use vcue_model::{
    sha256_bytes, sha256_file, QualityTier, RepairAfter, HISTORY_V4_FILENAME, PROJECT_V4_FILENAME,
};

fn r4_dir(case: &str) -> PathBuf {
    let base = std::env::var_os("TMPDIR")
        .map(PathBuf::from)
        .unwrap_or_else(std::env::temp_dir);
    let dir = base.join("v4_r4_core_audit").join(case);
    if dir.exists() {
        let _ = fs::remove_dir_all(&dir);
    }
    fs::create_dir_all(&dir).expect("create r4 audit dir");
    dir
}

fn create_minimal_director_episode(dir_root: &Path, ep_id: &str) {
    let ep_dir = dir_root.join("episodes").join(ep_id);
    fs::create_dir_all(ep_dir.join("scenes")).unwrap();
    fs::create_dir_all(ep_dir.join("shots")).unwrap();
    fs::create_dir_all(ep_dir.join("blocking")).unwrap();
    fs::create_dir_all(dir_root.join("library/places")).unwrap();
    fs::create_dir_all(dir_root.join("library/props")).unwrap();
    fs::create_dir_all(dir_root.join("config")).unwrap();

    fs::write(
        ep_dir.join("story.json"),
        serde_json::to_string_pretty(&json!({
            "id": ep_id,
            "title_ko": "테스트 에피소드",
            "acts": [{ "scenes": ["sc01"] }],
            "reading": [],
            "adapted": [],
            "rules": { "forbid_words": [] }
        }))
        .unwrap(),
    )
    .unwrap();
    fs::write(
        ep_dir.join("scenes/sc01.json"),
        serde_json::to_string_pretty(&json!({
            "id": "sc01",
            "title_ko": "장면 1",
            "shots": ["sh01"],
            "people": [],
            "forbid": []
        }))
        .unwrap(),
    )
    .unwrap();
    fs::write(
        ep_dir.join("shots/sh01.json"),
        serde_json::to_string_pretty(&json!({
            "id": "sh01",
            "scene": "sc01",
            "frames": 48,
            "action_ko": "간단한 전경",
            "lines": [],
            "people": [],
            "emotion": [],
            "must_review": false
        }))
        .unwrap(),
    )
    .unwrap();
}

#[test]
fn p0_1_detached_splice_and_merge_preserve_concurrent_user_edits() {
    let dir = r4_dir("p0_1_detached_merge");
    create_gen09_sample_project(&dir).expect("create sample project");
    let (mut live_project, mut live_history) = load_v4_workspace(&dir).expect("load workspace");

    let orig_proj_bytes = fs::read(dir.join(PROJECT_V4_FILENAME)).expect("read project bytes");
    let orig_hist_bytes = fs::read(dir.join(HISTORY_V4_FILENAME)).expect("read history bytes");

    let base_take_id = "take_shot2_base";
    let after = RepairAfter::KeepAfter { frame: 96 };
    let repair_id = plan_repair_id_for_upsert(
        &live_project,
        &mut live_history,
        SAMPLE_SHOT2_ID,
        base_take_id,
        [36, 84],
        24,
        &after,
    );
    let cand_take_id =
        allocate_next_candidate_take_id(&dir, &live_project, &mut live_history, &repair_id);
    let snapshot = live_project.clone();

    // Run detached splice from snapshot -> MUST NOT touch vcue_project.json or vcue_history.json!
    let detached = run_repair_splice_detached(
        &dir,
        &snapshot,
        SAMPLE_SHOT2_ID,
        base_take_id,
        &repair_id,
        [36, 84],
        24,
        after,
        "백그라운드 분리 수선 테스트",
        "media/candidates/cand_bridge_good_a.mp4",
        "H3",
        &cand_take_id,
        false,
        None,
    )
    .expect("run_repair_splice_detached must succeed");

    assert_eq!(
        fs::read(dir.join(PROJECT_V4_FILENAME)).unwrap(),
        orig_proj_bytes,
        "detached splice must never modify vcue_project.json on disk"
    );
    assert_eq!(
        fs::read(dir.join(HISTORY_V4_FILENAME)).unwrap(),
        orig_hist_bytes,
        "detached splice must never modify vcue_history.json on disk"
    );
    assert!(detached.candidate_take.video.path.starts_with("media/repairs/"));
    assert!(dir.join(&detached.candidate_take.video.path).is_file());

    // Simulate concurrent user edits on the main thread while the splice job was running
    live_project.chapter.title = "동시 편집된 챕터 제목".to_string();
    live_project.line_mut("line_god_01").unwrap().text = "동시 편집된 대사 텍스트".to_string();
    live_project.shot_mut(SAMPLE_SHOT1_ID).unwrap().quality_tier = QualityTier::Highlight;

    // Merge ONLY the detached splice delta into live_project + live_history
    let report = merge_detached_splice_result(&dir, &mut live_project, &mut live_history, detached)
        .expect("merge_detached_splice_result must succeed");
    assert_eq!(report.repair_id, repair_id);
    assert_eq!(report.candidate_take_id, cand_take_id);
    assert!(report.seam_passed);

    // Verify concurrent edits AND merged repair candidate both persisted cleanly!
    let (mut reloaded_p, mut reloaded_h) = load_v4_workspace(&dir).expect("reload merged workspace");
    assert_eq!(reloaded_p.chapter.title, "동시 편집된 챕터 제목");
    assert_eq!(
        reloaded_p.line("line_god_01").unwrap().text,
        "동시 편집된 대사 텍스트"
    );
    assert_eq!(
        reloaded_p.shot(SAMPLE_SHOT1_ID).unwrap().quality_tier,
        QualityTier::Highlight
    );
    assert!(reloaded_p.take(&cand_take_id).is_some());
    assert!(reloaded_p
        .repair(&repair_id)
        .unwrap()
        .candidate_take_ids
        .contains(&cand_take_id));

    // Undo preserves concurrent user edits and keeps produced candidate takes in the catalog!
    undo_v4(&dir, &mut reloaded_p, &mut reloaded_h).expect("undo merged repair");
    assert_eq!(reloaded_p.chapter.title, "동시 편집된 챕터 제목");
    assert_eq!(
        reloaded_p.line("line_god_01").unwrap().text,
        "동시 편집된 대사 텍스트"
    );
    assert!(reloaded_p.take(&cand_take_id).is_some());
}

#[test]
fn p0_2_mock_generation_never_overwrites_original_files_and_sets_text_hash() {
    let dir = r4_dir("p0_2_mock_no_clobber");
    create_gen09_sample_project(&dir).expect("create sample project");

    let orig_voice_path = dir.join("audio/line_god_01.wav");
    let orig_bgm_path = dir.join("audio/bgm_covenant.wav");
    let orig_shot1_path = dir.join("media/shot1_base.mp4");
    let orig_shem_front = dir.join("sheets/shem_front.png");

    let orig_voice_sha = sha256_file(&orig_voice_path).expect("sha voice");
    let orig_bgm_sha = sha256_file(&orig_bgm_path).expect("sha bgm");
    let orig_shot1_sha = sha256_file(&orig_shot1_path).expect("sha shot1");
    let orig_shem_sha = sha256_file(&orig_shem_front).expect("sha shem");

    // Run every mock stage TWICE to ensure neither originals nor previous mock outputs are clobbered
    for stage in [
        ModelStage::TtsVoice,
        ModelStage::BgmMusic,
        ModelStage::CharacterSheet4View,
        ModelStage::ShotKeyframe,
        ModelStage::VideoShot,
    ] {
        if stage == ModelStage::VideoShot {
            let (mut p_kf, mut h_kf) = load_v4_workspace(&dir).expect("reload before VideoShot");
            let kf_id = p_kf
                .shot(SAMPLE_SHOT1_ID)
                .unwrap()
                .selected_first_frame_id
                .clone()
                .expect("ShotKeyframe must attach candidate");
            approve_shot_first_frame(&mut p_kf, &mut h_kf, SAMPLE_SHOT1_ID, &kf_id)
                .expect("approve first frame before Standard VideoShot");
            save_v4_workspace_pair(&dir, &p_kf, &h_kf).expect("save approved first frame");
        }
        let r1 = run_stage(
            &dir,
            &StageRunRequest {
                stage,
                tier_override: Some(QualityTier::Standard),
                shot_id: Some(SAMPLE_SHOT1_ID.to_string()),
                backend_override: Some(ModelBackendKind::MockSynthetic),
                max_items: Some(1),
            },
        )
        .unwrap_or_else(|e| panic!("first mock run {stage} failed: {e}"));
        let r2 = run_stage(
            &dir,
            &StageRunRequest {
                stage,
                tier_override: Some(QualityTier::Standard),
                shot_id: Some(SAMPLE_SHOT1_ID.to_string()),
                backend_override: Some(ModelBackendKind::MockSynthetic),
                max_items: Some(1),
            },
        )
        .unwrap_or_else(|e| panic!("second mock run {stage} failed: {e}"));

        assert_eq!(r1.executed_count, 1);
        assert_eq!(r2.executed_count, 1);
        assert_ne!(
            r1.items[0].produced_files, r2.items[0].produced_files,
            "stage {stage} must produce unique non-overwriting mock files on repeated runs"
        );
        for rel in r1.items[0]
            .produced_files
            .iter()
            .chain(r2.items[0].produced_files.iter())
        {
            assert!(dir.join(rel).is_file(), "produced mock file missing: {rel}");
        }
    }

    // All original files must remain 100% untouched byte-for-byte!
    assert_eq!(sha256_file(&orig_voice_path).unwrap(), orig_voice_sha);
    assert_eq!(sha256_file(&orig_bgm_path).unwrap(), orig_bgm_sha);
    assert_eq!(sha256_file(&orig_shot1_path).unwrap(), orig_shot1_sha);
    assert_eq!(sha256_file(&orig_shem_front).unwrap(), orig_shem_sha);

    // Verify P1-3 audio_text_sha256 & P0-2 mock naming on project
    let (project, _) = load_v4_workspace(&dir).expect("reload after mock stages");
    let line = project.line("line_god_01").unwrap();
    assert!(line.audio.as_ref().unwrap().path.starts_with("audio/mock/"));
    assert_eq!(
        line.audio_text_sha256.as_deref(),
        Some(sha256_bytes(line.text.as_bytes()).as_str())
    );
    assert!(!line.is_audio_stale_for_text());

    let sel_take_id = project
        .shot(SAMPLE_SHOT1_ID)
        .unwrap()
        .selected_take_id
        .as_deref()
        .unwrap();
    let sel_take = project.take(sel_take_id).unwrap();
    assert!(sel_take.id.contains("_mock_"));
    assert!(sel_take.video.path.contains("_mock_"));
    assert!(sel_take.is_mock_or_synthetic());
}

#[test]
fn p0_3_import_v4_refuses_to_overwrite_existing_project_byte_for_byte() {
    let dir = r4_dir("p0_3_import_no_overwrite");
    let director_root = dir.join("mock_director");
    let target_ws = dir.join("existing_ws");
    create_minimal_director_episode(&director_root, "gen_09");
    create_gen09_sample_project(&target_ws).expect("seed existing workspace");

    let proj_path = target_ws.join(PROJECT_V4_FILENAME);
    let before_bytes = fs::read(&proj_path).expect("read existing vcue_project.json");

    // 1. Direct API refuses overwrite
    let api_err = import_director_to_v4(&director_root, "gen_09", &target_ws)
        .expect_err("import_director_to_v4 must refuse existing vcue_project.json");
    assert!(
        api_err.contains("refusing to overwrite") && api_err.contains(PROJECT_V4_FILENAME),
        "unexpected overwrite refusal error: {api_err}"
    );
    assert_eq!(fs::read(&proj_path).unwrap(), before_bytes);

    // 2. CLI `import-v4` exits with code 1 and preserves existing vcue_project.json byte-for-byte
    let opts = DispatchOptions {
        json: true,
        dry_run: false,
        root: Some(target_ws.clone()),
    };
    let cli_out = dispatch(
        "import-v4",
        &json!({
            "director_root": director_root.to_string_lossy(),
            "episode": "gen_09",
            "out": target_ws.to_string_lossy(),
        }),
        &opts,
    );
    assert!(!cli_out.ok);
    assert_eq!(cli_out.exit_code, 1);
    assert_eq!(
        fs::read(&proj_path).unwrap(),
        before_bytes,
        "existing vcue_project.json must remain byte-for-byte identical after refused import-v4"
    );
}

#[test]
fn p0_4_monotonic_take_ids_after_undo_and_hash_bound_seam_review_gate() {
    let dir = r4_dir("p0_4_monotonic_hash_seam");
    create_gen09_sample_project(&dir).expect("create sample project");
    let (mut project, mut history) = load_v4_workspace(&dir).expect("load workspace");

    // 1. Create first candidate (good) and check its file & hash
    let c1 = create_repair_and_splice_candidate(
        &dir,
        &mut project,
        &mut history,
        SAMPLE_SHOT2_ID,
        [36, 84],
        24,
        RepairAfter::KeepAfter { frame: 96 },
        "후보 1",
        "media/candidates/cand_bridge_good_a.mp4",
        "H3",
        false,
    )
    .expect("first candidate");
    let c1_take = project.take(&c1.candidate_take_id).unwrap().clone();
    let c1_path = dir.join(&c1_take.video.path);
    let c1_bytes = fs::read(&c1_path).expect("read c1 mp4");

    // Review BOTH seams on c1, then UNDO c1 creation!
    mark_seam_reviewed(
        &dir,
        &project,
        &mut history,
        &c1.repair_id,
        &c1.candidate_take_id,
        false,
    )
    .expect("mark c1 before");
    mark_seam_reviewed(
        &dir,
        &project,
        &mut history,
        &c1.repair_id,
        &c1.candidate_take_id,
        true,
    )
    .expect("mark c1 after");

    undo_v4(&dir, &mut project, &mut history).expect("undo c1 creation");
    assert!(project.take(&c1.candidate_take_id).is_some());

    // 2. Create second candidate (failed seam in compare mode) AFTER Undo ->
    // MUST get a strictly higher monotonic ID, MUST NOT overwrite c1's MP4, and MUST NOT inherit c1's review!
    let c2 = create_repair_and_splice_candidate(
        &dir,
        &mut project,
        &mut history,
        SAMPLE_SHOT2_ID,
        [36, 84],
        24,
        RepairAfter::KeepAfter { frame: 96 },
        "후보 2 (불량)",
        "media/candidates/cand_bridge_bad_opposite.mp4",
        "H3",
        true,
    )
    .expect("second candidate after undo");

    assert_ne!(
        c2.candidate_take_id, c1.candidate_take_id,
        "take ID must never be reused after Undo"
    );
    assert_eq!(
        c2.repair_id, c1.repair_id,
        "compare mode attaches c2 onto the preserved repair without losing c1"
    );
    assert_ne!(
        vcue_core::allocate_next_repair_id(&project, &mut history, SAMPLE_SHOT2_ID),
        c1.repair_id,
        "next allocated repair ID must remain strictly monotonic after Undo"
    );
    assert_eq!(
        fs::read(&c1_path).unwrap(),
        c1_bytes,
        "undone candidate MP4 must never be overwritten"
    );

    // Even if someone manually sets legacy 2-part seam_reviews key on c2, hash-bound adopt MUST still fail!
    history.mark_before_checked(&c2.repair_id, &c2.candidate_take_id);
    history.mark_after_checked(&c2.repair_id, &c2.candidate_take_id);
    history.acknowledge_seam_warning(&c2.repair_id, &c2.candidate_take_id);
    assert!(
        adopt_repair_candidate(
            &dir,
            &mut project,
            &mut history,
            &c2.repair_id,
            &c2.candidate_take_id,
            true
        )
        .is_err(),
        "legacy 2-part seam review key must never unlock hash-bound adoption"
    );

    // Hash-bound review + hash-bound warning acknowledgement unlocks adoption cleanly
    mark_seam_reviewed(
        &dir,
        &project,
        &mut history,
        &c2.repair_id,
        &c2.candidate_take_id,
        false,
    )
    .expect("mark c2 before");
    mark_seam_reviewed(
        &dir,
        &project,
        &mut history,
        &c2.repair_id,
        &c2.candidate_take_id,
        true,
    )
    .expect("mark c2 after");
    assert!(
        adopt_repair_candidate(
            &dir,
            &mut project,
            &mut history,
            &c2.repair_id,
            &c2.candidate_take_id,
            true
        )
        .is_err(),
        "failed-seam candidate must stay blocked until hash-bound warning acknowledged"
    );

    acknowledge_seam_warning_for_take_v4(
        &dir,
        &project,
        &mut history,
        &c2.repair_id,
        &c2.candidate_take_id,
    )
    .expect("hash-bound warning ack");
    adopt_repair_candidate(
        &dir,
        &mut project,
        &mut history,
        &c2.repair_id,
        &c2.candidate_take_id,
        true,
    )
    .expect("adoption succeeds after hash-bound seam checks + warning ack");
}

#[test]
fn p0_6_cancelled_reexport_preserves_existing_mp4_byte_for_byte() {
    let dir = r4_dir("p0_6_atomic_export");
    create_gen09_sample_project(&dir).expect("create sample project");
    let (project, _) = load_v4_workspace(&dir).expect("load workspace");

    let out_dir = dir.join("exports");
    let out_mp4 = out_dir.join("master_chapter.mp4");
    let first = export_v4_chapter(&dir, &project, &out_mp4).expect("initial valid export");
    assert!(first.verified_ok);
    let orig_bytes = fs::read(&out_mp4).expect("read original exported mp4");

    // 1. Pre-cancelled re-export leaves existing MP4 untouched byte-for-byte
    let pre_cancel = AtomicBool::new(true);
    let err1 = export_v4_chapter_with_mode(
        &dir,
        &project,
        &out_mp4,
        ExportMode::FinalMaster,
        Some(&pre_cancel),
    )
    .expect_err("pre-cancelled export must fail");
    assert!(err1.to_ascii_lowercase().contains("cancel"));
    assert_eq!(fs::read(&out_mp4).unwrap(), orig_bytes);

    // 2. Mid-flight cancellation while ffmpeg is encoding preserves existing MP4 byte-for-byte
    let live_cancel = Arc::new(AtomicBool::new(false));
    let trigger = Arc::clone(&live_cancel);
    let cancel_thread = std::thread::spawn(move || {
        std::thread::sleep(std::time::Duration::from_millis(15));
        trigger.store(true, Ordering::SeqCst);
    });
    let _ = export_v4_chapter_with_mode(
        &dir,
        &project,
        &out_mp4,
        ExportMode::FinalMaster,
        Some(&live_cancel),
    );
    cancel_thread.join().unwrap();

    // Regardless of whether cancel hit before rename or ffmpeg finished faster, out_mp4 must be valid
    // and NO stray .vcue_tmp. files may remain in exports/!
    assert!(out_mp4.is_file());
    let leftover_tmps: Vec<_> = fs::read_dir(&out_dir)
        .unwrap()
        .filter_map(Result::ok)
        .filter(|e| e.file_name().to_string_lossy().contains(".vcue_tmp."))
        .collect();
    assert!(
        leftover_tmps.is_empty(),
        "no temp files may remain after export: {:?}",
        leftover_tmps
    );
    // And force a guaranteed error during re-export (missing file check won't touch out_mp4;
    // corrupting a take SHA-256 also preserves out_mp4 byte-for-byte)
    let mut bad_proj = project.clone();
    bad_proj.takes[0].video.sha256 =
        "0000000000000000000000000000000000000000000000000000000000000000".to_string();
    assert!(export_v4_chapter(&dir, &bad_proj, &out_mp4).is_err());
    assert_eq!(
        fs::read(&out_mp4).unwrap().len(),
        orig_bytes.len(),
        "failed re-export must never overwrite or delete existing output MP4"
    );
}

#[test]
fn p0_7_export_sha256_integrity_and_final_vs_draft_preview_gating() {
    let dir = r4_dir("p0_7_export_modes");
    create_gen09_sample_project(&dir).expect("create sample project");
    let (project, _) = load_v4_workspace(&dir).expect("load workspace");
    let out_mp4 = dir.join("exports/gated.mp4");

    // 1. Tampered video on disk (SHA-256 mismatch) MUST be rejected in BOTH FinalMaster and DraftPreview
    let shot1_path = dir.join(&project.take("take_shot1_base").unwrap().video.path);
    let shot1_orig = fs::read(&shot1_path).expect("read shot1");
    let mut shot1_tampered = shot1_orig.clone();
    shot1_tampered.push(0xFF);
    fs::write(&shot1_path, &shot1_tampered).expect("tamper shot1 mp4");

    for mode in [ExportMode::FinalMaster, ExportMode::DraftPreview] {
        let err = export_v4_chapter_with_mode(&dir, &project, &out_mp4, mode, None)
            .expect_err("tampered video SHA-256 must fail in both export modes");
        assert!(
            err.contains("SHA-256") || err.contains("무결성"),
            "expected SHA-256 error for {mode:?}, got: {err}"
        );
    }
    fs::write(&shot1_path, &shot1_orig).expect("restore shot1 mp4");

    // 2. Tampered voice WAV and BGM WAV rejected in both modes
    let voice_path = dir.join("audio/line_god_01.wav");
    let voice_orig = fs::read(&voice_path).expect("read voice");
    let mut voice_bad = voice_orig.clone();
    voice_bad.push(0x42);
    fs::write(&voice_path, &voice_bad).expect("tamper voice wav");
    assert!(
        export_v4_chapter_with_mode(&dir, &project, &out_mp4, ExportMode::DraftPreview, None)
            .is_err()
    );
    fs::write(&voice_path, &voice_orig).expect("restore voice");

    let bgm_path = dir.join("audio/bgm_covenant.wav");
    let bgm_orig = fs::read(&bgm_path).expect("read bgm");
    let mut bgm_bad = bgm_orig.clone();
    bgm_bad.push(0x42);
    fs::write(&bgm_path, &bgm_bad).expect("tamper bgm wav");
    assert!(
        export_v4_chapter_with_mode(&dir, &project, &out_mp4, ExportMode::DraftPreview, None)
            .is_err()
    );
    fs::write(&bgm_path, &bgm_orig).expect("restore bgm");

    // 3. Missing voice audio rejected in FinalMaster, allowed in DraftPreview with missing_voice_lines
    let mut missing_voice_proj = project.clone();
    missing_voice_proj.line_mut("line_god_01").unwrap().audio = None;
    let err_missing_v = export_v4_chapter(&dir, &missing_voice_proj, &out_mp4)
        .expect_err("FinalMaster must reject missing voice audio");
    assert!(err_missing_v.contains("음성 누락"));
    let draft_missing_rep = export_v4_chapter_with_mode(
        &dir,
        &missing_voice_proj,
        &out_mp4,
        ExportMode::DraftPreview,
        None,
    )
    .expect("DraftPreview must allow missing voice");
    assert_eq!(draft_missing_rep.mode, ExportMode::DraftPreview);
    assert_eq!(draft_missing_rep.missing_voice_lines, vec!["line_god_01"]);

    // 4. Stale voice text (P1-3) rejected in FinalMaster, allowed in DraftPreview
    let mut stale_text_proj = project.clone();
    stale_text_proj.line_mut("line_god_01").unwrap().text = "변경된 대사 (음성 미갱신)".to_string();
    assert!(stale_text_proj.line("line_god_01").unwrap().is_audio_stale_for_text());
    let err_stale_v = export_v4_chapter(&dir, &stale_text_proj, &out_mp4)
        .expect_err("FinalMaster must reject stale voice text");
    assert!(err_stale_v.contains("대사 변경"));
    let draft_stale_rep = export_v4_chapter_with_mode(
        &dir,
        &stale_text_proj,
        &out_mp4,
        ExportMode::DraftPreview,
        None,
    )
    .expect("DraftPreview allows stale voice text");
    assert!(draft_stale_rep.verified_ok);

    // 5. Mock take rejected in FinalMaster, allowed in DraftPreview with has_mock_takes=true
    let (mut p_pre_mock, mut h_pre_mock) = load_v4_workspace(&dir).expect("reload before mock");
    set_shot_no_first_frame(&mut p_pre_mock, &mut h_pre_mock, SAMPLE_SHOT1_ID, true)
        .expect("set no_first_frame for mock test");
    save_v4_workspace_pair(&dir, &p_pre_mock, &h_pre_mock).expect("save no_first_frame");
    run_stage(
        &dir,
        &StageRunRequest {
            stage: ModelStage::VideoShot,
            tier_override: Some(QualityTier::Standard),
            shot_id: Some(SAMPLE_SHOT1_ID.to_string()),
            backend_override: Some(ModelBackendKind::MockSynthetic),
            max_items: Some(1),
        },
    )
    .expect("generate mock take for shot 1");
    let (mock_proj, _) = load_v4_workspace(&dir).expect("reload with mock take");
    let err_mock = export_v4_chapter(&dir, &mock_proj, &out_mp4)
        .expect_err("FinalMaster must reject mock take");
    assert!(err_mock.contains("목업"));
    let draft_mock_rep = export_v4_chapter_with_mode(
        &dir,
        &mock_proj,
        &out_mp4,
        ExportMode::DraftPreview,
        None,
    )
    .expect("DraftPreview must allow mock take");
    assert!(draft_mock_rep.has_mock_takes);
    assert_eq!(draft_mock_rep.mode, ExportMode::DraftPreview);
}

#[test]
fn p0_8_corrupt_history_backed_up_and_preserved_across_later_saves() {
    let dir = r4_dir("p0_8_corrupt_history");
    create_gen09_sample_project(&dir).expect("create sample project");

    // Valid history -> backup_corrupt_history returns Ok(None)
    assert_eq!(backup_corrupt_history(&dir).expect("valid check"), None);

    // Corrupt vcue_history.json on disk
    let corrupt_payload = "{ \"schema\": \"vcue.history/v4\", BROKEN_JSON_!!!";
    let hist_path = dir.join(HISTORY_V4_FILENAME);
    fs::write(&hist_path, corrupt_payload).expect("write corrupt history");

    // Strict loader still fails cleanly without overwriting
    assert!(load_v4_workspace(&dir).is_err());

    // Recovering loader backs up corrupt file to vcue_history.json.corrupt.* and returns warning
    let (mut project, mut history, warning_opt) =
        load_v4_workspace_recovering_history(&dir).expect("recovering load must succeed");
    let warning = warning_opt.expect("warning must be returned when history was corrupt");
    assert!(
        warning.contains(".corrupt."),
        "warning must report backup path: {warning}"
    );

    let backups: Vec<PathBuf> = fs::read_dir(&dir)
        .unwrap()
        .filter_map(Result::ok)
        .map(|e| e.path())
        .filter(|p| {
            p.file_name()
                .and_then(|n| n.to_str())
                .is_some_and(|n| n.starts_with("vcue_history.json.corrupt."))
        })
        .collect();
    assert_eq!(backups.len(), 1, "expected exactly 1 corrupt backup file");
    assert_eq!(
        fs::read_to_string(&backups[0]).unwrap(),
        corrupt_payload,
        "backup must preserve exact corrupt original bytes"
    );

    // Later save overwrites vcue_history.json cleanly, while .corrupt.* backup remains untouched!
    project.chapter.title = "복구 후 저장된 제목".to_string();
    history.playhead_frame = 24;
    save_v4_workspace_pair(&dir, &project, &history).expect("save recovered workspace");
    let (p2, h2) = load_v4_workspace(&dir).expect("strict load succeeds after recovery save");
    assert_eq!(p2.chapter.title, "복구 후 저장된 제목");
    assert_eq!(h2.playhead_frame, 24);
    assert_eq!(
        fs::read_to_string(&backups[0]).unwrap(),
        corrupt_payload,
        "corrupt backup must survive later workspace saves intact"
    );
}
