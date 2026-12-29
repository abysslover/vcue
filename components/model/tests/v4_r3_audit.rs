use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use vcue_model::*;

static DIR_SEQ: AtomicU64 = AtomicU64::new(1);

fn temp_dir(name: &str) -> PathBuf {
    let base = std::env::var("TMPDIR")
        .map(PathBuf::from)
        .unwrap_or_else(|_| std::env::temp_dir());
    let seq = DIR_SEQ.fetch_add(1, Ordering::Relaxed);
    let dir = base.join(format!("vcue_r3_audit_{name}_{}_{seq}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).expect("create temp dir");
    dir
}

fn write_asset(root: &Path, rel: &str, bytes: &[u8]) -> FileRef {
    let abs = root.join(rel);
    if let Some(parent) = abs.parent() {
        std::fs::create_dir_all(parent).expect("create asset parent");
    }
    std::fs::write(&abs, bytes).expect("write asset bytes");
    FileRef::from_file(&abs, rel).expect("hash asset")
}

fn build_disk_project(root: &Path) -> ProjectV4 {
    let line1_wav = write_asset(root, "audio/line_01.wav", b"RIFF_LINE_01_ORIG");
    let line2_wav = write_asset(root, "audio/line_02.wav", b"RIFF_LINE_02_ORIG");
    let noah_front = write_asset(root, "sheets/noah_front.png", b"PNG_NOAH_FRONT_ORIG");
    let bgm_wav = write_asset(root, "bgm/promise.wav", b"RIFF_BGM_PROMISE_ORIG");
    let t1_mp4 = write_asset(root, "takes/t1.mp4", b"MP4_T1_BASE");
    let t2_mp4 = write_asset(root, "takes/t2.mp4", b"MP4_T2_BASE");
    let t3_mp4 = write_asset(root, "takes/t3.mp4", b"MP4_T3_BASE");

    ProjectV4 {
        schema: SCHEMA_PROJECT_V4.to_string(),
        chapter: Chapter {
            schema: SCHEMA_PROJECT_V4.to_string(),
            id: "gen_09".to_string(),
            title: "무지개 언약".to_string(),
            fps: 24,
            width: 1344,
            height: 768,
            shot_ids: vec!["s1".to_string(), "s2".to_string(), "s3".to_string()],
            bgm_regions: vec![BgmRegion {
                id: "bgm_1".to_string(),
                audio: bgm_wav,
                start: ShotAnchor {
                    shot_id: "s2".to_string(),
                    offset_frames: 12,
                },
                end: ShotAnchor {
                    shot_id: "s3".to_string(),
                    offset_frames: 48,
                },
                source_in_ms: 0,
                source_out_ms: None,
                candidate_id: None,
                gain_db: -6.0,
                duck_db: -12.0,
                fade_in_ms: 300,
                fade_out_ms: 500,
            }],
            bgm_candidates: Vec::new(),
            selected_bgm_candidate_id: None,
            script: Vec::new(),
            bgm_mix: None,
            bgm_dips: Vec::new(),
        },
        lines: vec![
            Line {
                id: "l1".to_string(),
                speaker: "noah".to_string(),
                text: "무지개가 구름 속에 있나니".to_string(),
                tts_text: None,
                voice_id: "vc_noah".to_string(),
                audio: Some(line1_wav.clone()),
                audio_text_sha256: Some(sha256_bytes("무지개가 구름 속에 있나니".as_bytes())),
                subtitle_only: false,
            },
            Line {
                id: "l2".to_string(),
                speaker: "narrator".to_string(),
                text: "언약을 세우시니라".to_string(),
                tts_text: None,
                voice_id: "vc_narrator".to_string(),
                audio: Some(line2_wav.clone()),
                audio_text_sha256: Some(sha256_bytes("언약을 세우시니라".as_bytes())),
                subtitle_only: false,
            },
        ],
        shots: vec![
            Shot {
                id: "s1".to_string(),
                title: "언약의 하늘".to_string(),
                direction: "Wide shot".to_string(),
                duration_frames: 96,
                lines: vec![ShotLineRef {
                    line_id: "l1".to_string(),
                    offset_frames: 0,
                }],
                sheet_ids: vec!["sheet_noah".to_string()],
                selected_take_id: Some("t1".to_string()),
                approved_take_id: Some("t1".to_string()),
                quality_tier: QualityTier::Standard,
                blocking: None,
                first_frames: Vec::new(),
                selected_first_frame_id: None,
                approved_first_frame_id: None,
                no_first_frame: false,
                part_label: None, act_label: None,
            },
            Shot {
                id: "s2".to_string(),
                title: "노아의 시선".to_string(),
                direction: "Medium shot".to_string(),
                duration_frames: 96,
                lines: vec![ShotLineRef {
                    line_id: "l2".to_string(),
                    offset_frames: 0,
                }],
                sheet_ids: vec!["sheet_noah".to_string()],
                selected_take_id: Some("t2".to_string()),
                approved_take_id: Some("t2".to_string()),
                quality_tier: QualityTier::Standard,
                blocking: None,
                first_frames: Vec::new(),
                selected_first_frame_id: None,
                approved_first_frame_id: None,
                no_first_frame: false,
                part_label: None, act_label: None,
            },
            Shot {
                id: "s3".to_string(),
                title: "무지개".to_string(),
                direction: "Rainbow".to_string(),
                duration_frames: 72,
                lines: vec![],
                sheet_ids: vec![],
                selected_take_id: Some("t3".to_string()),
                approved_take_id: Some("t3".to_string()),
                quality_tier: QualityTier::Standard,
                blocking: None,
                first_frames: Vec::new(),
                selected_first_frame_id: None,
                approved_first_frame_id: None,
                no_first_frame: false,
                part_label: None, act_label: None,
            },
        ],
        takes: vec![
            Take {
                id: "t1".to_string(),
                shot_id: "s1".to_string(),
                origin: TakeOrigin::Generated,
                video: t1_mp4,
                in_frame: 0,
                frame_count: 96,
                parent_take_id: None,
                repair_id: None,
                recipe: Some(Recipe {
                    engine: "h3".to_string(),
                    workflow_sha: "wf1".to_string(),
                    prompt: "noah sky".to_string(),
                    seed: 1,
                    inputs: vec![line1_wav, noah_front.clone()],
                    steps: None, role_inputs: vec![],
                }),
                quality_tier: Some(QualityTier::Standard),
                first_frame_sha256: None,
            },
            Take {
                id: "t2".to_string(),
                shot_id: "s2".to_string(),
                origin: TakeOrigin::Generated,
                video: t2_mp4,
                in_frame: 0,
                frame_count: 96,
                parent_take_id: None,
                repair_id: None,
                recipe: Some(Recipe {
                    engine: "wan".to_string(),
                    workflow_sha: "wf2".to_string(),
                    prompt: "noah gaze".to_string(),
                    seed: 2,
                    inputs: vec![line2_wav, noah_front.clone()],
                    steps: None, role_inputs: vec![],
                }),
                quality_tier: Some(QualityTier::Standard),
                first_frame_sha256: None,
            },
            Take {
                id: "t3".to_string(),
                shot_id: "s3".to_string(),
                origin: TakeOrigin::Generated,
                video: t3_mp4,
                in_frame: 0,
                frame_count: 72,
                parent_take_id: None,
                repair_id: None,
                recipe: Some(Recipe {
                    engine: "h3".to_string(),
                    workflow_sha: "wf3".to_string(),
                    prompt: "rainbow".to_string(),
                    seed: 3,
                    inputs: vec![],
                    steps: None, role_inputs: vec![],
                }),
                quality_tier: Some(QualityTier::Standard),
                first_frame_sha256: None,
            },
        ],
        repairs: vec![],
        sheets: vec![Sheet {
            id: "sheet_noah".to_string(),
            character_id: "chr_noah".to_string(),
            age: "40s".to_string(),
            display_name: None,
            age_label: None,
            outfit: "raw hemp robe".to_string(),
            views: FourViews {
                face: None,
                front: Some(noah_front),
                left: None,
                right: None,
                back: None,
            },
            forbid: vec![],
            locked: true,
        }],
        sets: vec![],
    }
}

#[test]
fn p0_1_repair_immutability_and_shot_selected_approved_helpers() {
    let mut repair = Repair {
        id: "r1".to_string(),
        base_take_id: "t1".to_string(),
        defect: [20, 40],
        before_frame: 12,
        after: RepairAfter::KeepAfter { frame: 48 },
        instruction: "fix hand".to_string(),
        candidate_take_ids: vec![],
        chosen_take_id: None,
    };
    assert!(!repair.is_immutable());
    repair.candidate_take_ids.push("t1_r1_c1".to_string());
    assert!(repair.is_immutable());

    let mut shot = Shot {
        id: "s1".to_string(),
        title: "shot".to_string(),
        direction: "wide".to_string(),
        duration_frames: 48,
        lines: vec![],
        sheet_ids: vec![],
        selected_take_id: None,
        approved_take_id: None,
        quality_tier: QualityTier::Standard,
        blocking: None,
        first_frames: Vec::new(),
        selected_first_frame_id: None,
        approved_first_frame_id: None,
        no_first_frame: false,
        part_label: None, act_label: None,
    };
    assert!(!shot.is_selected_approved());

    shot.selected_take_id = Some("t1".to_string());
    assert!(!shot.is_selected_approved());

    shot.approved_take_id = Some("t1".to_string());
    assert!(shot.is_selected_approved());

    shot.selected_take_id = Some("t1_cand".to_string());
    assert!(!shot.is_selected_approved());

    shot.selected_take_id = None;
    assert!(!shot.is_selected_approved());
}

#[test]
fn p0_2_seam_verification_warning_gate_and_legacy_compat() {
    let dir = temp_dir("p0_2_seam");

    // Legacy SeamReviewProgress JSON without new fields must deserialize cleanly
    let legacy: SeamReviewProgress =
        serde_json::from_str(r#"{"before_checked":true,"after_checked":false}"#)
            .expect("legacy seam progress");
    assert!(legacy.before_checked);
    assert!(!legacy.after_checked);
    assert!(!legacy.seam_failed);
    assert!(!legacy.warning_acknowledged);
    assert_eq!(legacy.seam_detail, None);

    let keep_repair = Repair {
        id: "rep_1".to_string(),
        base_take_id: "t1".to_string(),
        defect: [24, 48],
        before_frame: 16,
        after: RepairAfter::KeepAfter { frame: 56 },
        instruction: "fix robe".to_string(),
        candidate_take_ids: vec!["t1_c1".to_string()],
        chosen_take_id: None,
    };

    let mut history = ProjectHistoryV4::new();
    assert_eq!(
        history.seam_progress("rep_1", "t1_c1"),
        SeamReviewProgress::default()
    );

    history.mark_before_checked("rep_1", "t1_c1");
    history.mark_after_checked("rep_1", "t1_c1");
    assert!(history.can_adopt_candidate(&keep_repair, "t1_c1").is_ok());

    // Record failed seam verification -> blocks adoption even though before & after are checked
    history.record_seam_verification(
        "rep_1",
        "t1_c1",
        false,
        "entry PSNR 19.4 dB < 26.0 dB threshold",
    );
    let prog = history.seam_progress("rep_1", "t1_c1");
    assert!(prog.seam_failed);
    assert!(!prog.warning_acknowledged);
    assert_eq!(
        prog.seam_detail.as_deref(),
        Some("entry PSNR 19.4 dB < 26.0 dB threshold")
    );

    let err = history
        .can_adopt_candidate(&keep_repair, "t1_c1")
        .expect_err("failed seam must block adoption until acknowledged");
    assert!(err.contains("entry PSNR 19.4 dB < 26.0 dB threshold"));

    // Explicit user warning acknowledgement unblocks adoption
    history.acknowledge_seam_warning("rep_1", "t1_c1");
    assert!(history.seam_progress("rep_1", "t1_c1").warning_acknowledged);
    assert!(history.can_adopt_candidate(&keep_repair, "t1_c1").is_ok());

    // Re-recording a failure resets warning_acknowledged to false
    history.record_seam_verification("rep_1", "t1_c1", false, "exit luma jump 24%");
    assert!(!history.seam_progress("rep_1", "t1_c1").warning_acknowledged);
    assert!(history.can_adopt_candidate(&keep_repair, "t1_c1").is_err());

    // Atomic save/load round-trip preserves new fields
    let hist_path = dir.join(HISTORY_V4_FILENAME);
    history.save_atomic(&hist_path).expect("save history");
    let loaded = ProjectHistoryV4::load(&hist_path).expect("load history");
    assert_eq!(loaded, history);

    // Passing verification clears seam_failed
    history.record_seam_verification("rep_1", "t1_c1", true, "entry 34.2 dB / exit 33.8 dB");
    assert!(!history.seam_progress("rep_1", "t1_c1").seam_failed);
    assert!(history.can_adopt_candidate(&keep_repair, "t1_c1").is_ok());

    // RegenerateToCut also enforces failed seam warning acknowledgement
    let regen_repair = Repair {
        id: "rep_2".to_string(),
        base_take_id: "t1".to_string(),
        defect: [24, 48],
        before_frame: 16,
        after: RepairAfter::RegenerateToCut {
            keyframe: FileRef {
                path: "kf/cut.png".to_string(),
                sha256: "sha_kf".to_string(),
            },
        },
        instruction: "regen tail".to_string(),
        candidate_take_ids: vec!["t1_c2".to_string()],
        chosen_take_id: None,
    };
    history.mark_before_checked("rep_2", "t1_c2");
    history.record_seam_verification("rep_2", "t1_c2", false, "entry edge mismatch");
    assert!(history.can_adopt_candidate(&regen_repair, "t1_c2").is_err());
    history.acknowledge_seam_warning("rep_2", "t1_c2");
    assert!(history.can_adopt_candidate(&regen_repair, "t1_c2").is_ok());

    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn p0_3_unapproved_shots_detects_selected_mismatch_against_approved() {
    let dir = temp_dir("p0_3_unapproved");
    let mut project = build_disk_project(&dir);

    let impact0 = project.compute_change_impact();
    assert!(impact0.unapproved_shot_ids.is_empty());
    let disk0 = project.compute_change_impact_on_disk(&dir);
    assert!(disk0.unapproved_shot_ids.is_empty());

    // Append candidate take for s1 and switch selected_take_id without re-approving
    let cand_mp4 = write_asset(&dir, "takes/t1_cand.mp4", b"MP4_T1_CAND");
    project
        .append_take(Take {
            id: "t1_cand".to_string(),
            shot_id: "s1".to_string(),
            origin: TakeOrigin::Generated,
            video: cand_mp4,
            in_frame: 0,
            frame_count: 96,
            parent_take_id: Some("t1".to_string()),
            repair_id: None,
            recipe: project.take("t1").unwrap().recipe.clone(),
            quality_tier: Some(QualityTier::Standard),
            first_frame_sha256: None,
        })
        .expect("append candidate");
    project.shot_mut("s1").unwrap().selected_take_id = Some("t1_cand".to_string());
    // approved_take_id is still Some("t1") != Some("t1_cand")!

    let impact1 = project.compute_change_impact();
    assert_eq!(impact1.unapproved_shot_ids, vec!["s1"]);

    let disk1 = project.compute_change_impact_on_disk(&dir);
    assert_eq!(disk1.unapproved_shot_ids, vec!["s1"]);

    // Also clearing approved_take_id on s3 flags both s1 and s3
    project.shot_mut("s3").unwrap().approved_take_id = None;
    let impact2 = project.compute_change_impact();
    assert_eq!(impact2.unapproved_shot_ids, vec!["s1", "s3"]);

    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn p1_10_repaired_candidate_fresh_after_splice_and_flips_on_disk_wav_or_bgm_edit() {
    let dir = temp_dir("p1_10_disk");
    let mut project = build_disk_project(&dir);

    // Create a freshly spliced repair candidate on s1 (with line WAV, sheet view, base take video,
    // and candidate bridge videos in repairs/ and candidates/)
    let bridge_mp4 = write_asset(&dir, "repairs/r1/cand_01/bridge.mp4", b"MP4_BRIDGE_01");
    let alt_bridge_mp4 = write_asset(&dir, "candidates/r1_bridge_aux.mp4", b"MP4_BRIDGE_AUX");
    let spliced_mp4 = write_asset(&dir, "takes/t1_r1_c1.mp4", b"MP4_T1_SPLICED_01");

    project.repairs.push(Repair {
        id: "r1".to_string(),
        base_take_id: "t1".to_string(),
        defect: [20, 44],
        before_frame: 12,
        after: RepairAfter::KeepAfter { frame: 52 },
        instruction: "fix sleeve fold".to_string(),
        candidate_take_ids: vec!["t1_r1_c1".to_string()],
        chosen_take_id: Some("t1_r1_c1".to_string()),
    });

    let line1_ref = project.line("l1").unwrap().audio.clone().unwrap();
    let sheet_front_ref = project.sheet("sheet_noah").unwrap().views.front.clone().unwrap();
    let base_video_ref = project.take("t1").unwrap().video.clone();

    project
        .append_take(Take {
            id: "t1_r1_c1".to_string(),
            shot_id: "s1".to_string(),
            origin: TakeOrigin::Repaired,
            video: spliced_mp4,
            in_frame: 0,
            frame_count: 96,
            parent_take_id: Some("t1".to_string()),
            repair_id: Some("r1".to_string()),
            recipe: Some(Recipe {
                engine: "h3".to_string(),
                workflow_sha: "repair_span_splice_5f".to_string(),
                prompt: "fix sleeve fold".to_string(),
                seed: 7,
                inputs: vec![
                    base_video_ref,
                    bridge_mp4,
                    alt_bridge_mp4,
                    line1_ref,
                    sheet_front_ref,
                ],
                steps: None, role_inputs: vec![],
            }),
            quality_tier: Some(QualityTier::Standard),
            first_frame_sha256: None,
        })
        .expect("append repaired candidate");

    project.shot_mut("s1").unwrap().selected_take_id = Some("t1_r1_c1".to_string());
    project.shot_mut("s1").unwrap().approved_take_id = Some("t1_r1_c1".to_string());
    project.validate().expect("valid project with repair");

    // 1. Immediately after splice: Fresh both in-memory AND on-disk!
    assert_eq!(
        project.compute_take_stale_status("t1_r1_c1"),
        StaleStatus::Fresh
    );
    assert_eq!(
        project.compute_take_stale_status_on_disk("t1_r1_c1", &dir),
        StaleStatus::Fresh
    );
    let clean_report = project.compute_change_impact_on_disk(&dir);
    assert_eq!(clean_report.stale_shot_count, 0);
    assert_eq!(clean_report.stale_line_count, 0);
    assert_eq!(clean_report.indeterminate_shot_count, 0);
    assert!(clean_report.missing_files.is_empty());
    assert!(clean_report.disk_changed_files.is_empty());
    assert_eq!(clean_report.summary_ko, "모두 최신 상태");

    // 2. Modify external line WAV on disk -> candidate flips to NeedsRefresh with disk-changed reason!
    std::fs::write(dir.join("audio/line_01.wav"), b"RIFF_LINE_01_MODIFIED_ON_DISK")
        .expect("modify line_01.wav");
    match project.compute_take_stale_status_on_disk("t1_r1_c1", &dir) {
        StaleStatus::NeedsRefresh { reasons } => {
            assert!(
                reasons.iter().any(|r| r.contains("디스크 파일 변경됨")),
                "expected disk changed reason, got {reasons:?}"
            );
        }
        other => panic!("expected NeedsRefresh on modified WAV, got {other:?}"),
    }
    let wav_mod_report = project.compute_change_impact_on_disk(&dir);
    assert_eq!(wav_mod_report.stale_line_count, 1);
    assert_eq!(wav_mod_report.stale_shot_count, 1);
    assert!(wav_mod_report
        .disk_changed_files
        .contains(&"audio/line_01.wav".to_string()));

    // 3. Delete line WAV on disk -> NeedsRefresh with missing reason & counted in stale_line_count
    std::fs::remove_file(dir.join("audio/line_01.wav")).expect("delete line_01.wav");
    match project.compute_take_stale_status_on_disk("t1_r1_c1", &dir) {
        StaleStatus::NeedsRefresh { reasons } => {
            assert!(
                reasons.iter().any(|r| r.contains("파일 누락")),
                "expected missing file reason, got {reasons:?}"
            );
        }
        other => panic!("expected NeedsRefresh on missing WAV, got {other:?}"),
    }
    let wav_missing_report = project.compute_change_impact_on_disk(&dir);
    assert_eq!(wav_missing_report.stale_line_count, 1);
    assert!(wav_missing_report
        .missing_files
        .contains(&"audio/line_01.wav".to_string()));

    // Restore line_01.wav
    std::fs::write(dir.join("audio/line_01.wav"), b"RIFF_LINE_01_ORIG").expect("restore line1");
    assert_eq!(
        project.compute_take_stale_status_on_disk("t1_r1_c1", &dir),
        StaleStatus::Fresh
    );

    // 4. Modify BGM WAV on disk -> overlapping shots (s2, s3) flip to NeedsRefresh, s1 stays Fresh!
    std::fs::write(dir.join("bgm/promise.wav"), b"RIFF_BGM_PROMISE_EDITED")
        .expect("modify bgm wav");
    assert_eq!(
        project.compute_take_stale_status_on_disk("t1_r1_c1", &dir),
        StaleStatus::Fresh
    );
    match project.compute_take_stale_status_on_disk("t2", &dir) {
        StaleStatus::NeedsRefresh { reasons } => {
            assert!(
                reasons
                    .iter()
                    .any(|r| r.contains("디스크 파일 변경됨") && r.contains("BGM")),
                "expected BGM disk changed reason, got {reasons:?}"
            );
        }
        other => panic!("expected NeedsRefresh for s2 overlapping BGM, got {other:?}"),
    }
    assert!(matches!(
        project.compute_take_stale_status_on_disk("t3", &dir),
        StaleStatus::NeedsRefresh { .. }
    ));
    let bgm_report = project.compute_change_impact_on_disk(&dir);
    assert_eq!(bgm_report.stale_shot_count, 2);
    assert!(bgm_report
        .disk_changed_files
        .contains(&"bgm/promise.wav".to_string()));

    // Restore BGM WAV
    std::fs::write(dir.join("bgm/promise.wav"), b"RIFF_BGM_PROMISE_ORIG").expect("restore bgm");

    // 5. Imported take with recipe: None -> Indeterminate when its video exists,
    //    NeedsRefresh when its own video file is missing on disk!
    let imp_mp4 = write_asset(&dir, "takes/t3_imported.mp4", b"MP4_IMPORTED");
    project
        .append_take(Take {
            id: "t3_imported".to_string(),
            shot_id: "s3".to_string(),
            origin: TakeOrigin::Imported,
            video: imp_mp4,
            in_frame: 0,
            frame_count: 72,
            parent_take_id: None,
            repair_id: None,
            recipe: None,
            quality_tier: None,
            first_frame_sha256: None,
        })
        .expect("append imported take");
    assert_eq!(
        project.compute_take_stale_status("t3_imported"),
        StaleStatus::Indeterminate
    );
    assert_eq!(
        project.compute_take_stale_status_on_disk("t3_imported", &dir),
        StaleStatus::Indeterminate
    );

    // Even if BGM changes on disk, recipe: None stays Indeterminate while its own video exists!
    std::fs::write(dir.join("bgm/promise.wav"), b"RIFF_BGM_OTHER").expect("change bgm");
    assert_eq!(
        project.compute_take_stale_status_on_disk("t3_imported", &dir),
        StaleStatus::Indeterminate
    );

    // Delete imported take's own video file -> NeedsRefresh (파일 누락)
    std::fs::remove_file(dir.join("takes/t3_imported.mp4")).expect("delete imported video");
    match project.compute_take_stale_status_on_disk("t3_imported", &dir) {
        StaleStatus::NeedsRefresh { reasons } => {
            assert!(reasons.iter().any(|r| r.contains("파일 누락")));
        }
        other => panic!("expected NeedsRefresh when recipe:None video missing, got {other:?}"),
    }

    // 6. Legacy ChangeImpactReport JSON without missing_files/disk_changed_files still deserializes
    let legacy_report_json = r#"{
        "shot_statuses": {},
        "unapproved_shot_ids": [],
        "stale_line_count": 0,
        "stale_shot_count": 0,
        "indeterminate_shot_count": 0,
        "summary_ko": "모두 최신 상태"
    }"#;
    let legacy_report: ChangeImpactReport =
        serde_json::from_str(legacy_report_json).expect("legacy ChangeImpactReport");
    assert!(legacy_report.missing_files.is_empty());
    assert!(legacy_report.disk_changed_files.is_empty());

    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn p1_10_in_memory_bgm_hash_mismatch_detected() {
    let dir = temp_dir("p1_10_bgm_mem");
    let mut project = build_disk_project(&dir);

    // Record current BGM in t2 recipe inputs -> still Fresh
    let bgm_ref = project.chapter.bgm_regions[0].audio.clone();
    project.takes[1]
        .recipe
        .as_mut()
        .unwrap()
        .inputs
        .push(bgm_ref);
    assert_eq!(project.compute_take_stale_status("t2"), StaleStatus::Fresh);

    // Update BGM sha256 -> t2 flips to NeedsRefresh with BGM hash reason
    project.chapter.bgm_regions[0].audio.sha256 = "new_bgm_sha".to_string();
    match project.compute_take_stale_status("t2") {
        StaleStatus::NeedsRefresh { reasons } => {
            assert!(
                reasons.iter().any(|r| r.contains("BGM 오디오 해시 변경됨")),
                "expected BGM hash changed reason, got {reasons:?}"
            );
        }
        other => panic!("expected NeedsRefresh on BGM hash mismatch, got {other:?}"),
    }

    let _ = std::fs::remove_dir_all(&dir);
}
