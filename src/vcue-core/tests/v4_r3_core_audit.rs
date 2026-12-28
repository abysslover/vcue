use serde_json::json;
use std::fs;
use std::path::PathBuf;
use std::process::Command;
use std::sync::atomic::AtomicBool;
use vcue_core::v4_sample::{SAMPLE_SHOT1_ID, SAMPLE_SHOT2_ID};
use vcue_core::{
    acknowledge_seam_warning_v4, adopt_repair_candidate, approve_selected_take,
    create_gen09_sample_project, create_repair_and_splice_candidate, dispatch, export_v4_chapter,
    export_v4_chapter_with_cancel, load_v4_workspace, mark_seam_reviewed, save_v4_workspace_pair,
    upsert_or_fork_repair, DispatchOptions,
};
use vcue_model::{
    sha256_file, Chapter, FileRef, ProjectHistoryV4, ProjectV4, QualityTier, RepairAfter, Shot,
    StaleStatus, Take, TakeOrigin, HISTORY_V4_FILENAME, PROJECT_V4_FILENAME, SCHEMA_PROJECT_V4,
};
use vcue_splice::{
    find_ffmpeg_bin, synthesize_repair_bridge_mp4, ProxyDecoder, SynthTierStyle,
};

fn r3_dir(case: &str) -> PathBuf {
    let base = std::env::var_os("TMPDIR")
        .map(PathBuf::from)
        .unwrap_or_else(std::env::temp_dir);
    let dir = base.join("v4_r3_core_audit").join(case);
    if dir.exists() {
        let _ = fs::remove_dir_all(&dir);
    }
    fs::create_dir_all(&dir).expect("create r3 audit dir");
    dir
}

#[test]
fn p0_1_repair_immutability_and_auto_fork_on_bounds_and_branch_change() {
    let dir = r3_dir("p0_1_fork");
    create_gen09_sample_project(&dir).expect("create sample project");
    let (mut project, mut history) = load_v4_workspace(&dir).expect("load workspace");

    let base_take_id = "take_shot2_base";
    // 1. Create mutable repair (0 candidates) -> updates in place when bounds change
    let r1 = upsert_or_fork_repair(
        &mut project,
        &mut history,
        SAMPLE_SHOT2_ID,
        base_take_id,
        [36, 84],
        24,
        RepairAfter::KeepAfter { frame: 96 },
        "초기 수리 구간",
    )
    .expect("create initial repair");
    assert_eq!(history.active_repair_id.as_deref(), Some(r1.as_str()));
    assert_eq!(project.repairs.len(), 1);
    assert!(!project.repair(&r1).unwrap().is_immutable());

    let r1_updated = upsert_or_fork_repair(
        &mut project,
        &mut history,
        SAMPLE_SHOT2_ID,
        base_take_id,
        [40, 80],
        24,
        RepairAfter::KeepAfter { frame: 96 },
        "구간 미세 조정",
    )
    .expect("update mutable repair in place");
    assert_eq!(r1_updated, r1, "mutable repair must update in place");
    assert_eq!(project.repairs.len(), 1);
    assert_eq!(project.repair(&r1).unwrap().defect, [40, 80]);

    // 2. Splice a candidate -> repair becomes immutable
    let cand = create_repair_and_splice_candidate(
        &dir,
        &mut project,
        &mut history,
        SAMPLE_SHOT2_ID,
        [40, 80],
        24,
        RepairAfter::KeepAfter { frame: 96 },
        "후보 1",
        "media/candidates/cand_bridge_good_a.mp4",
        "H3",
        false,
    )
    .expect("splice candidate");
    assert_eq!(cand.repair_id, r1);
    let immutable_snapshot = project.repair(&r1).unwrap().clone();
    assert!(immutable_snapshot.is_immutable());

    // 3. Changing defect bounds MUST fork a brand-new Repair and NEVER mutate r1
    let r2 = upsert_or_fork_repair(
        &mut project,
        &mut history,
        SAMPLE_SHOT2_ID,
        base_take_id,
        [36, 84],
        24,
        RepairAfter::KeepAfter { frame: 96 },
        "결함 범위 변경 포크",
    )
    .expect("fork repair on defect change");
    assert_ne!(r2, r1, "immutable repair must fork on defect change");
    assert_eq!(history.active_repair_id.as_deref(), Some(r2.as_str()));
    assert_eq!(project.repair(&r1), Some(&immutable_snapshot));
    assert_eq!(project.repairs.len(), 2);

    // 4. Changing branch on immutable r1 also forks cleanly
    history.active_repair_id = Some(r1.clone());
    let kf_rel = "media/candidates/keyframe_regen_to_cut.png";
    let kf_ref = FileRef {
        path: kf_rel.to_string(),
        sha256: sha256_file(&dir.join(kf_rel)).expect("sha256 keyframe"),
    };
    let r3 = upsert_or_fork_repair(
        &mut project,
        &mut history,
        SAMPLE_SHOT2_ID,
        base_take_id,
        [40, 80],
        24,
        RepairAfter::RegenerateToCut { keyframe: kf_ref },
        "분기 변경 포크",
    )
    .expect("fork repair on branch change");
    assert_ne!(r3, r1);
    assert_ne!(r3, r2);
    assert_eq!(project.repair(&r1), Some(&immutable_snapshot));
    assert_eq!(history.active_repair_id.as_deref(), Some(r3.as_str()));
}

#[test]
fn p0_2_failed_seam_warning_blocks_adoption_until_acknowledged() {
    let dir = r3_dir("p0_2_seam_ack");
    create_gen09_sample_project(&dir).expect("create sample project");
    let (mut project, mut history) = load_v4_workspace(&dir).expect("load workspace");

    let bad = create_repair_and_splice_candidate(
        &dir,
        &mut project,
        &mut history,
        SAMPLE_SHOT2_ID,
        [36, 84],
        24,
        RepairAfter::KeepAfter { frame: 96 },
        "불량 이음새 비교 후보",
        "media/candidates/cand_bridge_bad_opposite.mp4",
        "H3",
        true,
    )
    .expect("compare-mode splice must produce candidate MP4");
    assert!(!bad.seam_passed);
    assert!(!bad.entry_seam.passed);

    let bad_take_sha = project
        .take(&bad.candidate_take_id)
        .expect("bad candidate take must exist")
        .video
        .sha256
        .clone();
    let progress = history.seam_progress_for_hash(
        &bad.repair_id,
        &bad.candidate_take_id,
        &bad_take_sha,
    );
    assert!(progress.seam_failed);
    assert!(!progress.warning_acknowledged);
    let detail = progress
        .seam_detail
        .as_deref()
        .expect("seam_detail must be recorded");
    assert!(detail.contains("psnr="), "detail missing psnr: {detail}");
    assert!(detail.contains("motion="), "detail missing motion: {detail}");
    assert!(detail.contains("luma="), "detail missing luma: {detail}");

    // Even after checking BOTH before and after loops, adoption must remain blocked
    mark_seam_reviewed(
        &dir,
        &project,
        &mut history,
        &bad.repair_id,
        &bad.candidate_take_id,
        false,
    )
    .expect("mark before seam");
    mark_seam_reviewed(
        &dir,
        &project,
        &mut history,
        &bad.repair_id,
        &bad.candidate_take_id,
        true,
    )
    .expect("mark after seam");

    let blocked = adopt_repair_candidate(
        &dir,
        &mut project,
        &mut history,
        &bad.repair_id,
        &bad.candidate_take_id,
        true,
    );
    assert!(
        blocked.is_err(),
        "adoption of failed-seam candidate must be blocked before warning acknowledgement"
    );

    // Acknowledge warning, reload from disk to prove persistence, then adopt succeeds
    acknowledge_seam_warning_v4(&dir, &mut history, &bad.repair_id, &bad.candidate_take_id)
        .expect("acknowledge_seam_warning_v4");
    let (mut reloaded_proj, mut reloaded_hist) =
        load_v4_workspace(&dir).expect("reload after ack");
    assert!(
        reloaded_hist
            .seam_progress_for_hash(&bad.repair_id, &bad.candidate_take_id, &bad_take_sha)
            .warning_acknowledged
    );

    adopt_repair_candidate(
        &dir,
        &mut reloaded_proj,
        &mut reloaded_hist,
        &bad.repair_id,
        &bad.candidate_take_id,
        true,
    )
    .expect("adopt must succeed after loop checks + explicit warning acknowledgement");
}

#[test]
fn p0_3_approval_consistency_and_p0_4_strict_export_file_checks() {
    let dir = r3_dir("p0_3_p0_4_export");
    create_gen09_sample_project(&dir).expect("create sample project");
    let (mut project, mut history) = load_v4_workspace(&dir).expect("load workspace");

    // P0-3: Shot with selected_take_id=None and approved_take_id=None is NOT approved
    let mut none_proj = project.clone();
    none_proj.shot_mut(SAMPLE_SHOT2_ID).unwrap().selected_take_id = None;
    none_proj.shot_mut(SAMPLE_SHOT2_ID).unwrap().approved_take_id = None;
    assert!(!none_proj.shot(SAMPLE_SHOT2_ID).unwrap().is_selected_approved());
    let none_dir = r3_dir("p0_3_none_unapproved");
    save_v4_workspace_pair(&none_dir, &none_proj, &history).expect("save none_proj");
    let opts_none = DispatchOptions {
        json: true,
        dry_run: false,
        root: Some(none_dir),
    };
    let st_none = dispatch("v4-status", &json!({}), &opts_none);
    assert!(st_none.ok);
    assert_eq!(st_none.data["unapproved_shots"], json!([SAMPLE_SHOT2_ID]));

    // P0-3: approve_selected_take aligns shot.is_selected_approved() across status & export
    let approved_id = approve_selected_take(&dir, &mut project, &mut history, SAMPLE_SHOT2_ID)
        .expect("approve_selected_take");
    assert_eq!(approved_id, "take_shot2_base");
    assert!(project.shot(SAMPLE_SHOT2_ID).unwrap().is_selected_approved());

    let opts = DispatchOptions {
        json: true,
        dry_run: false,
        root: Some(dir.clone()),
    };
    let st_ok = dispatch("v4-status", &json!({}), &opts);
    assert!(st_ok.ok);
    assert_eq!(st_ok.data["unapproved_shots"], json!([]));

    // P0-4: Missing voice WAV MUST cause explicit Err (never silently skip)
    let voice_path = dir.join("audio/line_god_01.wav");
    let voice_backup = fs::read(&voice_path).expect("read voice wav");
    fs::remove_file(&voice_path).expect("remove voice wav");
    let out_mp4 = dir.join("exports/should_fail.mp4");
    let err_voice = export_v4_chapter(&dir, &project, &out_mp4)
        .expect_err("export must fail when referenced voice WAV is missing");
    assert!(
        err_voice.contains("line_god_01") || err_voice.contains("missing"),
        "unexpected voice error: {err_voice}"
    );
    fs::write(&voice_path, &voice_backup).expect("restore voice wav");

    // P0-4: Missing BGM WAV MUST cause explicit Err (never silently skip)
    let bgm_rel = project.chapter.bgm_regions[0].audio.path.clone();
    let bgm_id = project.chapter.bgm_regions[0].id.clone();
    let bgm_path = dir.join(&bgm_rel);
    let bgm_backup = fs::read(&bgm_path).expect("read bgm wav");
    fs::remove_file(&bgm_path).expect("remove bgm wav");
    let err_bgm = export_v4_chapter(&dir, &project, &out_mp4)
        .expect_err("export must fail when BGM WAV is missing");
    assert!(
        err_bgm.contains(&bgm_id) || err_bgm.contains("missing"),
        "unexpected bgm error: {err_bgm}"
    );
    fs::write(&bgm_path, &bgm_backup).expect("restore bgm wav");

    // P1-8: Pre-cancelled export aborts immediately and leaves no output MP4
    let cancelled = AtomicBool::new(true);
    let cancel_out = dir.join("exports/cancelled.mp4");
    let err_cancel = export_v4_chapter_with_cancel(&dir, &project, &cancel_out, Some(&cancelled))
        .expect_err("cancelled export must return Err");
    assert!(err_cancel.to_ascii_lowercase().contains("cancel"));
    assert!(!cancel_out.exists());

    // Valid export succeeds with exact frame equality & counts
    let valid_out = dir.join("exports/valid_chapter.mp4");
    let rep = export_v4_chapter(&dir, &project, &valid_out).expect("valid export must succeed");
    assert!(rep.verified_ok);
    assert_eq!(rep.probed_frames, rep.total_frames);
    assert_eq!(rep.voice_count, 1);
    assert_eq!(rep.bgm_count, 1);
    assert!(rep.unapproved_shots.is_empty());
}

#[test]
fn p0_5_export_respects_take_in_frame_without_preroll_leak() {
    let dir = r3_dir("p0_5_in_frame_export");
    let ffmpeg = find_ffmpeg_bin().expect("ffmpeg binary must exist");

    // Build a 72-frame (3s @ 24fps) MP4: frames 0..24 solid BLACK, frames 24..72 solid WHITE
    let takes_dir = dir.join("media/takes");
    fs::create_dir_all(&takes_dir).expect("create media/takes");
    let src_rel = "media/takes/black24_white48.mp4";
    let src_abs = dir.join(src_rel);

    let out = Command::new(&ffmpeg)
        .args([
            "-y",
            "-v",
            "error",
            "-threads",
            "1",
            "-f",
            "lavfi",
            "-i",
            "color=c=black:s=160x90:r=24:d=1",
            "-f",
            "lavfi",
            "-i",
            "color=c=white:s=160x90:r=24:d=2",
            "-filter_complex",
            "[0:v][1:v]concat=n=2:v=1:a=0,format=yuv420p[v]",
            "-map",
            "[v]",
            "-c:v",
            "libx264",
            "-preset",
            "ultrafast",
            "-crf",
            "14",
            "-r",
            "24",
            "-fps_mode",
            "cfr",
            "-frames:v",
            "72",
            src_abs.to_str().unwrap(),
        ])
        .output()
        .expect("spawn ffmpeg to generate black+white mp4");
    assert!(
        out.status.success(),
        "ffmpeg failed: {}",
        String::from_utf8_lossy(&out.stderr)
    );

    let src_sha = sha256_file(&src_abs).expect("sha256 src");
    let project = ProjectV4 {
        schema: SCHEMA_PROJECT_V4.to_string(),
        chapter: Chapter {
            schema: "vcue.chapter/v4".to_string(),
            id: "ch_in_frame".to_string(),
            title: "in_frame 테스트".to_string(),
            fps: 24,
            width: 160,
            height: 90,
            shot_ids: vec!["s1".to_string()],
            bgm_regions: Vec::new(),
            bgm_candidates: Vec::new(),
            selected_bgm_candidate_id: None,
            script: Vec::new(),
            bgm_mix: None,
            bgm_dips: Vec::new(),
        },
        lines: Vec::new(),
        shots: vec![Shot {
            id: "s1".to_string(),
            title: "화이트 샷".to_string(),
            direction: "in_frame=24 이후 흰색 프레임만 내보내기".to_string(),
            duration_frames: 48,
            lines: Vec::new(),
            sheet_ids: Vec::new(),
            selected_take_id: Some("t1".to_string()),
            approved_take_id: Some("t1".to_string()),
            quality_tier: QualityTier::Standard,
            blocking: None,
            first_frames: Vec::new(),
            selected_first_frame_id: None,
            approved_first_frame_id: None,
            no_first_frame: false,
            part_label: None, act_label: None,
        }],
        takes: vec![Take {
            id: "t1".to_string(),
            shot_id: "s1".to_string(),
            origin: TakeOrigin::Imported,
            video: FileRef {
                path: src_rel.to_string(),
                sha256: src_sha,
            },
            in_frame: 24,
            frame_count: 48,
            parent_take_id: None,
            repair_id: None,
            recipe: None,
            quality_tier: Some(QualityTier::Standard),
            first_frame_sha256: None,
        }],
        repairs: Vec::new(),
        sheets: Vec::new(),
        sets: Vec::new(),
    };

    let out_mp4 = dir.join("exports/in_frame_white.mp4");
    let rep = export_v4_chapter(&dir, &project, &out_mp4).expect("export in_frame chapter");
    assert!(rep.verified_ok);
    assert_eq!(rep.total_frames, 48);
    assert_eq!(rep.probed_frames, 48);

    // Decode exported frame 0 and assert it is WHITE (>= 200), NOT black pre-roll (0..24)!
    let dec = ProxyDecoder::open(&out_mp4, 48)
        .expect("open exported mp4")
        .with_dimensions(160, 90);
    let frames = dec.decode_window(0, 2).expect("decode exported frames 0..2");
    let px = &frames[0].pixels[0..3];
    assert!(
        px[0] >= 200 && px[1] >= 200 && px[2] >= 200,
        "exported shot start frame with in_frame=24 leaked black pre-roll! got RGB={px:?}"
    );
}

#[test]
fn p0_6_fabricated_or_missing_regenerate_to_cut_keyframe_is_refused() {
    let dir = r3_dir("p0_6_keyframe");
    create_gen09_sample_project(&dir).expect("create sample project");
    let (mut project, mut history) = load_v4_workspace(&dir).expect("load workspace");

    // 1. Non-existent keyframe file
    let missing_kf = FileRef {
        path: "media/candidates/does_not_exist_kf.png".to_string(),
        sha256: "0000000000000000000000000000000000000000000000000000000000000000".to_string(),
    };
    let err_missing = create_repair_and_splice_candidate(
        &dir,
        &mut project,
        &mut history,
        SAMPLE_SHOT2_ID,
        [48, 120],
        24,
        RepairAfter::RegenerateToCut {
            keyframe: missing_kf,
        },
        "존재하지 않는 키프레임 거부",
        "media/candidates/cand_bridge_good_a.mp4",
        "Wan",
        false,
    )
    .expect_err("non-existent RegenerateToCut keyframe must be refused");
    assert!(err_missing.contains("missing") || err_missing.contains("keyframe"));
    assert!(project.repairs.is_empty());

    // 2. Existing keyframe file with fabricated SHA-256
    let fake_sha_kf = FileRef {
        path: "media/candidates/keyframe_regen_to_cut.png".to_string(),
        sha256: "ffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffff".to_string(),
    };
    let err_sha = create_repair_and_splice_candidate(
        &dir,
        &mut project,
        &mut history,
        SAMPLE_SHOT2_ID,
        [48, 120],
        24,
        RepairAfter::RegenerateToCut {
            keyframe: fake_sha_kf,
        },
        "위조 해시 키프레임 거부",
        "media/candidates/cand_bridge_good_a.mp4",
        "Wan",
        false,
    )
    .expect_err("sha256-mismatched RegenerateToCut keyframe must be refused");
    assert!(err_sha.contains("sha256 mismatch"));
    assert!(project.repairs.is_empty());
}

#[test]
fn p1_10_spliced_candidate_fresh_on_disk_and_flips_stale_on_wav_or_bgm_edit() {
    let dir = r3_dir("p1_10_honest_recipe");
    create_gen09_sample_project(&dir).expect("create sample project");
    let (mut project, mut history) = load_v4_workspace(&dir).expect("load workspace");

    // Shot 1 has voice line (line_god_01.wav), 2 sheets, AND overlapping BGM (bgm_covenant_01.wav)!
    let base_abs = dir.join(&project.take("take_shot1_base").unwrap().video.path);
    let bridge_rel = "media/candidates/shot1_honest_bridge.mp4";
    synthesize_repair_bridge_mp4(
        &base_abs,
        12,
        Some(72),
        60,
        17,
        42,
        SynthTierStyle::Standard,
        &dir.join(bridge_rel),
    )
    .expect("synthesize shot1 bridge");

    let rep = create_repair_and_splice_candidate(
        &dir,
        &mut project,
        &mut history,
        SAMPLE_SHOT1_ID,
        [24, 60],
        12,
        RepairAfter::KeepAfter { frame: 72 },
        "샷1 정직한 레시피 검증",
        bridge_rel,
        "Wan",
        false,
    )
    .expect("splice shot1 repair candidate");

    // Immediately after splicing, on-disk stale status MUST be Fresh!
    let status_fresh = project.compute_take_stale_status_on_disk(&rep.candidate_take_id, &dir);
    assert_eq!(
        status_fresh,
        StaleStatus::Fresh,
        "freshly spliced candidate must evaluate to StaleStatus::Fresh on disk, got {status_fresh:?}"
    );

    // Verify recipe.inputs includes voice WAV, BGM WAV, base video, and candidate bridge
    let bgm_rel = project.chapter.bgm_regions[0].audio.path.clone();
    let cand_inputs = &project
        .take(&rep.candidate_take_id)
        .unwrap()
        .recipe
        .as_ref()
        .unwrap()
        .inputs;
    assert!(cand_inputs.iter().any(|f| f.path == "audio/line_god_01.wav"));
    assert!(cand_inputs.iter().any(|f| f.path == bgm_rel));
    assert!(cand_inputs.iter().any(|f| f.path == bridge_rel));

    // Modify referenced voice WAV on disk -> flips to NeedsRefresh!
    let voice_path = dir.join("audio/line_god_01.wav");
    let voice_orig = fs::read(&voice_path).expect("read voice");
    let mut voice_mod = voice_orig.clone();
    voice_mod.push(0xAA);
    fs::write(&voice_path, &voice_mod).expect("modify voice on disk");
    assert!(matches!(
        project.compute_take_stale_status_on_disk(&rep.candidate_take_id, &dir),
        StaleStatus::NeedsRefresh { .. }
    ));
    fs::write(&voice_path, &voice_orig).expect("restore voice");
    assert_eq!(
        project.compute_take_stale_status_on_disk(&rep.candidate_take_id, &dir),
        StaleStatus::Fresh
    );

    // Modify referenced overlapping BGM WAV on disk -> flips to NeedsRefresh!
    let bgm_path = dir.join(&bgm_rel);
    let bgm_orig = fs::read(&bgm_path).expect("read bgm");
    let mut bgm_mod = bgm_orig.clone();
    bgm_mod.push(0x55);
    fs::write(&bgm_path, &bgm_mod).expect("modify bgm on disk");
    assert!(matches!(
        project.compute_take_stale_status_on_disk(&rep.candidate_take_id, &dir),
        StaleStatus::NeedsRefresh { .. }
    ));
}

#[test]
fn p2_save_v4_workspace_pair_rolls_back_project_when_history_save_fails() {
    let dir = r3_dir("p2_atomic_pair");
    create_gen09_sample_project(&dir).expect("create sample project");
    let (mut project, history) = load_v4_workspace(&dir).expect("load workspace");

    let proj_path = dir.join(PROJECT_V4_FILENAME);
    let hist_path = dir.join(HISTORY_V4_FILENAME);
    let orig_proj_bytes = fs::read(&proj_path).expect("read original project bytes");
    let orig_title = project.chapter.title.clone();

    // Replace vcue_history.json with a directory so renaming the temp history file over it fails!
    fs::remove_file(&hist_path).expect("remove history file");
    fs::create_dir(&hist_path).expect("create blocking dir at history path");

    project.chapter.title = "MUTATED_TITLE_MUST_ROLL_BACK".to_string();
    let res = save_v4_workspace_pair(&dir, &project, &history);
    assert!(
        res.is_err(),
        "save_v4_workspace_pair must fail when history save fails"
    );

    // vcue_project.json must be rolled back to the exact original bytes!
    let after_bytes = fs::read(&proj_path).expect("read project bytes after failed pair save");
    assert_eq!(
        after_bytes, orig_proj_bytes,
        "vcue_project.json must roll back identically when vcue_history.json save fails"
    );
    let reloaded_proj = ProjectV4::load(&proj_path).expect("reload rolled-back project");
    assert_eq!(reloaded_proj.chapter.title, orig_title);

    // Clean up blocking dir and verify normal save_v4_workspace_pair succeeds
    fs::remove_dir(&hist_path).expect("remove blocking dir");
    let mut fresh_hist = ProjectHistoryV4::new();
    fresh_hist.playhead_frame = 12;
    save_v4_workspace_pair(&dir, &project, &fresh_hist).expect("normal pair save succeeds");
    let (p2, h2) = load_v4_workspace(&dir).expect("reload after normal pair save");
    assert_eq!(p2.chapter.title, "MUTATED_TITLE_MUST_ROLL_BACK");
    assert_eq!(h2.playhead_frame, 12);
}
