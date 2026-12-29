use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use vcue_model::*;

static DIR_SEQ: AtomicU64 = AtomicU64::new(1);

fn temp_dir(name: &str) -> PathBuf {
    let base = std::env::var("TMPDIR")
        .map(PathBuf::from)
        .unwrap_or_else(|_| std::env::temp_dir());
    let seq = DIR_SEQ.fetch_add(1, Ordering::Relaxed);
    let dir = base.join(format!("vcue_r4_audit_{name}_{}_{seq}", std::process::id()));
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

fn fref(path: &str, sha: &str) -> FileRef {
    FileRef {
        path: path.to_string(),
        sha256: sha.to_string(),
    }
}

fn build_r4_disk_project(root: &Path) -> ProjectV4 {
    let line1_text = "무지개가 구름 속에 있나니".to_string();
    let line1_wav = write_asset(root, "audio/l1.wav", b"RIFF_R4_L1_WAV");
    let bgm_wav = write_asset(root, "bgm/theme.wav", b"RIFF_R4_BGM_WAV");
    let t1_mp4 = write_asset(root, "takes/t1.mp4", b"MP4_R4_T1_IMPORTED");
    let t2_mp4 = write_asset(root, "takes/t2.mp4", b"MP4_R4_T2_IMPORTED");

    ProjectV4 {
        schema: SCHEMA_PROJECT_V4.to_string(),
        chapter: Chapter {
            schema: SCHEMA_PROJECT_V4.to_string(),
            id: "gen_09".to_string(),
            title: "무지개 언약".to_string(),
            fps: 24,
            width: 1280,
            height: 720,
            shot_ids: vec!["s1".to_string(), "s2".to_string()],
            bgm_regions: vec![BgmRegion {
                id: "bgm_1".to_string(),
                audio: bgm_wav,
                start: ShotAnchor {
                    shot_id: "s1".to_string(),
                    offset_frames: 0,
                },
                end: ShotAnchor {
                    shot_id: "s2".to_string(),
                    offset_frames: 48,
                },
                source_in_ms: 0,
                source_out_ms: None,
                candidate_id: None,
                gain_db: -6.0,
                duck_db: -12.0,
                fade_in_ms: 200,
                fade_out_ms: 200,
            }],
            bgm_candidates: Vec::new(),
            selected_bgm_candidate_id: None,
            script: Vec::new(),
            bgm_mix: None,
            bgm_dips: Vec::new(),
        },
        lines: vec![Line {
            id: "l1".to_string(),
            speaker: "noah".to_string(),
            audio_text_sha256: Some(sha256_bytes(line1_text.as_bytes())),
            text: line1_text,
            tts_text: None,
            voice_id: "vc_noah".to_string(),
            audio: Some(line1_wav),
            subtitle_only: false,
        }],
        shots: vec![
            Shot {
                id: "s1".to_string(),
                title: "노아 대사 샷".to_string(),
                direction: "Medium shot".to_string(),
                duration_frames: 72,
                lines: vec![ShotLineRef {
                    line_id: "l1".to_string(),
                    offset_frames: 0,
                }],
                sheet_ids: vec![],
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
                title: "무대사 샷".to_string(),
                direction: "Wide landscape".to_string(),
                duration_frames: 48,
                lines: vec![],
                sheet_ids: vec![],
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
        ],
        takes: vec![
            Take {
                id: "t1".to_string(),
                shot_id: "s1".to_string(),
                origin: TakeOrigin::Imported,
                video: t1_mp4,
                in_frame: 0,
                frame_count: 72,
                parent_take_id: None,
                repair_id: None,
                recipe: None,
                quality_tier: Some(QualityTier::Standard),
                first_frame_sha256: None,
            },
            Take {
                id: "t2".to_string(),
                shot_id: "s2".to_string(),
                origin: TakeOrigin::Imported,
                video: t2_mp4,
                in_frame: 0,
                frame_count: 48,
                parent_take_id: None,
                repair_id: None,
                recipe: None,
                quality_tier: Some(QualityTier::Standard),
                first_frame_sha256: None,
            },
        ],
        repairs: vec![],
        sheets: vec![],
        sets: vec![],
    }
}

#[test]
fn p0_4_and_p2_monotonic_counters_survive_undo_redo_and_legacy_deser() {
    let dir = temp_dir("p0_4_counters");
    let mut project = build_r4_disk_project(&dir);

    // Legacy vcue_history.json without new fields must deserialize cleanly
    let legacy_json = format!(
        r#"{{"schema":"{}","undo_stack":[],"redo_stack":[],"selected_shot_id":"s1","playhead_frame":10,"seam_reviews":{{}},"active_repair_id":null}}"#,
        SCHEMA_HISTORY_V4
    );
    let legacy: ProjectHistoryV4 = serde_json::from_str(&legacy_json).expect("legacy history");
    assert_eq!(legacy.next_take_seq, 0);
    assert_eq!(legacy.next_repair_seq, 0);
    assert_eq!(legacy.next_asset_seq, 0);
    assert_eq!(legacy.interrupted_job_note, None);
    let serialized = serde_json::to_string(&legacy).expect("serialize legacy");
    assert!(!serialized.contains("interrupted_job_note"));

    let mut history = ProjectHistoryV4::new();
    // Project has takes t1, t2 (max suffix = 2, count = 2) -> allocate_take_seq returns 3
    let t_seq1 = history.allocate_take_seq(&project);
    assert_eq!(t_seq1, 3);
    assert_eq!(history.next_take_seq, 3);

    // Push undo before adding t3_cand_10 (trailing numeric suffix 10)
    history.push_undo("add_take_10", project.clone());
    project
        .append_take(Take {
            id: "t3_cand_10".to_string(),
            shot_id: "s1".to_string(),
            origin: TakeOrigin::Generated,
            video: fref("takes/t3_cand_10.mp4", "sha_10"),
            in_frame: 0,
            frame_count: 72,
            parent_take_id: Some("t1".to_string()),
            repair_id: None,
            recipe: None,
            quality_tier: Some(QualityTier::Standard),
            first_frame_sha256: None,
        })
        .expect("append t3_cand_10");

    // Add a repair with suffix 5
    history.push_undo("add_rep_5", project.clone());
    project.repairs.push(Repair {
        id: "rep_s1_05".to_string(),
        base_take_id: "t1".to_string(),
        defect: [10, 20],
        before_frame: 4,
        after: RepairAfter::KeepAfter { frame: 30 },
        instruction: "fix fold".to_string(),
        candidate_take_ids: vec![],
        chosen_take_id: None,
    });

    let r_seq1 = history.allocate_repair_seq(&project);
    assert_eq!(r_seq1, 6);
    let a_seq1 = history.allocate_asset_seq();
    let a_seq2 = history.allocate_asset_seq();
    assert_eq!((a_seq1, a_seq2), (1, 2));

    // Undo BOTH mutations -> project goes back to 2 takes & 0 repairs,
    // while redo_stack holds t3_cand_10 & rep_s1_05.
    let (_, p_after_u1) = history.undo(project).expect("undo 1");
    let (_, p_after_u2) = history.undo(p_after_u1).expect("undo 2");
    assert_eq!(p_after_u2.takes.len(), 2);
    assert_eq!(p_after_u2.repairs.len(), 0);

    // Counters MUST NOT decrement on undo!
    assert_eq!(history.next_take_seq, 3);
    assert_eq!(history.next_repair_seq, 6);
    assert_eq!(history.next_asset_seq, 2);

    // allocate_take_seq MUST see t3_cand_10 in redo_stack and allocate >= 11!
    let t_seq2 = history.allocate_take_seq(&p_after_u2);
    assert_eq!(t_seq2, 11);
    let r_seq2 = history.allocate_repair_seq(&p_after_u2);
    assert_eq!(r_seq2, 7);

    // Redo MUST NOT reset or decrement any counter!
    let (_, p_redone) = history.redo(p_after_u2).expect("redo 1");
    assert_eq!(history.next_take_seq, 11);
    assert_eq!(history.next_repair_seq, 7);
    assert_eq!(history.next_asset_seq, 2);

    // Calling allocate_take_seq again strictly bumps above 11 -> 12
    assert_eq!(history.allocate_take_seq(&p_redone), 12);

    // P2 interrupted_job_note persists cleanly across atomic save/load
    history.interrupted_job_note = Some("이전 실행 중 내보내기 작업이 중단되었습니다".to_string());
    let hist_path = dir.join(HISTORY_V4_FILENAME);
    history.save_atomic(&hist_path).expect("save history");
    let loaded = ProjectHistoryV4::load(&hist_path).expect("load history");
    assert_eq!(loaded.undo_stack.len(), history.undo_stack.len());
    assert_eq!(loaded.redo_stack.len(), history.redo_stack.len());
    assert_eq!(loaded.next_take_seq, history.next_take_seq);
    assert_eq!(loaded.next_repair_seq, history.next_repair_seq);
    assert_eq!(loaded.next_asset_seq, history.next_asset_seq);
    for (l, h) in loaded.undo_stack.iter().zip(history.undo_stack.iter()) {
        assert_eq!(l.label, h.label);
        assert!(l.snapshot_file.is_some());
        assert_eq!(l.resolve_snapshot(Some(&dir)), h.resolve_snapshot(Some(&dir)));
    }
    for (l, h) in loaded.redo_stack.iter().zip(history.redo_stack.iter()) {
        assert_eq!(l.label, h.label);
        assert!(l.snapshot_file.is_some());
        assert_eq!(l.resolve_snapshot(Some(&dir)), h.resolve_snapshot(Some(&dir)));
    }
    assert_eq!(
        loaded.interrupted_job_note.as_deref(),
        Some("이전 실행 중 내보내기 작업이 중단되었습니다")
    );

    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn p0_4_hash_bound_seam_reviews_never_inherit_across_video_hashes() {
    let keep_repair = Repair {
        id: "rep_1".to_string(),
        base_take_id: "t1".to_string(),
        defect: [12, 36],
        before_frame: 6,
        after: RepairAfter::KeepAfter { frame: 44 },
        instruction: "fix sleeve".to_string(),
        candidate_take_ids: vec!["cand_1".to_string()],
        chosen_take_id: None,
    };

    let cand_v1 = Take {
        id: "cand_1".to_string(),
        shot_id: "s1".to_string(),
        origin: TakeOrigin::Repaired,
        video: fref("takes/cand_1.mp4", "sha_video_v1"),
        in_frame: 0,
        frame_count: 72,
        parent_take_id: Some("t1".to_string()),
        repair_id: Some("rep_1".to_string()),
        recipe: None,
        quality_tier: Some(QualityTier::Standard),
        first_frame_sha256: None,
    };
    let mut cand_v2_same_id = cand_v1.clone();
    cand_v2_same_id.video.sha256 = "sha_video_v2".to_string();

    assert_eq!(
        ProjectHistoryV4::seam_review_key_for_hash("rep_1", "cand_1", "sha_video_v1"),
        "rep_1:cand_1:sha_video_v1"
    );

    let mut history = ProjectHistoryV4::new();

    // Legacy 2-arg review MUST NOT satisfy hash-bound can_adopt_take!
    history.mark_before_checked("rep_1", "cand_1");
    history.mark_after_checked("rep_1", "cand_1");
    assert!(history.can_adopt_candidate(&keep_repair, "cand_1").is_ok());
    assert!(
        history.can_adopt_take(&keep_repair, &cand_v1).is_err(),
        "can_adopt_take must not inherit legacy 2-part key review"
    );

    // Review cand_v1 under sha_video_v1
    history.mark_before_checked_for_hash("rep_1", "cand_1", "sha_video_v1");
    assert!(history.can_adopt_take(&keep_repair, &cand_v1).is_err());
    history.mark_after_checked_for_hash("rep_1", "cand_1", "sha_video_v1");
    assert!(history.can_adopt_take(&keep_repair, &cand_v1).is_ok());

    // Same repair_id + candidate_take_id but DIFFERENT sha256 MUST be rejected!
    assert!(
        history.can_adopt_take(&keep_repair, &cand_v2_same_id).is_err(),
        "must never inherit seam review from a different video hash"
    );

    // Failed verification blocks v1 until explicitly acknowledged for sha_video_v1
    history.record_seam_verification_for_hash(
        "rep_1",
        "cand_1",
        "sha_video_v1",
        false,
        "entry PSNR 18.2 dB",
    );
    assert!(history.seam_progress_for_hash("rep_1", "cand_1", "sha_video_v1").seam_failed);
    assert!(!history.seam_progress_for_hash("rep_1", "cand_1", "sha_video_v2").seam_failed);
    assert!(history.can_adopt_take(&keep_repair, &cand_v1).is_err());

    history.acknowledge_seam_warning_for_hash("rep_1", "cand_1", "sha_video_v1");
    assert!(history.can_adopt_take(&keep_repair, &cand_v1).is_ok());
    // Still does NOT unlock v2
    assert!(history.can_adopt_take(&keep_repair, &cand_v2_same_id).is_err());

    // Empty sha256 is rejected
    let mut cand_empty_sha = cand_v1.clone();
    cand_empty_sha.video.sha256.clear();
    assert!(history.can_adopt_take(&keep_repair, &cand_empty_sha).is_err());
}

#[test]
fn p0_7_p1_4_p1_5_mock_detection_selected_only_and_seam_failed_tier_audit() {
    let dir = temp_dir("p0_7_tiers");
    let mut project = build_r4_disk_project(&dir);
    project.chapter.shot_ids.extend(["s3".to_string(), "s4".to_string(), "s5".to_string()]);
    project.shots.extend([
        Shot {
            id: "s3".to_string(),
            title: "목업 샷".to_string(),
            direction: "Mock video".to_string(),
            duration_frames: 48,
            lines: vec![],
            sheet_ids: vec![],
            selected_take_id: Some("s3_mock_take_1".to_string()),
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
            id: "s4".to_string(),
            title: "이음새 실패 샷".to_string(),
            direction: "Repaired shot".to_string(),
            duration_frames: 72,
            lines: vec![],
            sheet_ids: vec![],
            selected_take_id: Some("t4_rep_c1".to_string()),
            approved_take_id: None,
            quality_tier: QualityTier::Highlight,
            blocking: None,
            first_frames: Vec::new(),
            selected_first_frame_id: None,
            approved_first_frame_id: None,
            no_first_frame: false,
            part_label: None, act_label: None,
        },
        Shot {
            id: "s5".to_string(),
            title: "미채택 후보만 있는 샷".to_string(),
            direction: "Unselected highlight candidate".to_string(),
            duration_frames: 48,
            lines: vec![],
            sheet_ids: vec![],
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
    ]);

    // s1 has real Standard take selected, PLUS an unadopted Highlight candidate -> stays MeetsTarget (not ExceedsTarget)
    project
        .append_take(Take {
            id: "t1_unadopted_hi".to_string(),
            shot_id: "s1".to_string(),
            origin: TakeOrigin::Repaired,
            video: fref("takes/t1_unadopted_hi.mp4", "sha_unadopted_hi"),
            in_frame: 0,
            frame_count: 72,
            parent_take_id: Some("t1".to_string()),
            repair_id: None,
            recipe: None,
            quality_tier: Some(QualityTier::Highlight),
            first_frame_sha256: None,
        })
        .expect("append unadopted hi");

    // s2 uses synthetic engine recipe -> MockOnly!
    project.takes[1].recipe = Some(Recipe {
        engine: "SyntheticPreviewEngine".to_string(),
        workflow_sha: "wf_real".to_string(),
        prompt: "test".to_string(),
        seed: 1,
        inputs: vec![],
        steps: None, role_inputs: vec![],
    });

    // s3 uses _mock_ in ID -> MockOnly!
    let mock_take = Take {
        id: "s3_mock_take_1".to_string(),
        shot_id: "s3".to_string(),
        origin: TakeOrigin::Generated,
        video: fref("takes/s3_mock_take_1.mp4", "sha_s3_mock"),
        in_frame: 0,
        frame_count: 48,
        parent_take_id: None,
        repair_id: None,
        recipe: None,
        quality_tier: Some(QualityTier::Highlight),
        first_frame_sha256: None,
    };
    assert!(mock_take.is_mock_or_synthetic());
    project.append_take(mock_take).expect("append mock take");

    // Verify all Take::is_mock_or_synthetic triggers
    let real_take = project.take("t1").unwrap();
    assert!(!real_take.is_mock_or_synthetic());
    let mut path_mock = real_take.clone();
    path_mock.video.path = "takes/foo_mock_bar.mp4".to_string();
    assert!(path_mock.is_mock_or_synthetic());
    let mut wf_mock = real_take.clone();
    wf_mock.recipe = Some(Recipe {
        engine: "wan".to_string(),
        workflow_sha: "wf_MOCK_bridge".to_string(),
        prompt: "p".to_string(),
        seed: 1,
        inputs: vec![],
        steps: None, role_inputs: vec![],
    });
    assert!(wf_mock.is_mock_or_synthetic());

    // s4 has real Highlight base + repaired Highlight take whose seam failed in history
    project
        .append_take(Take {
            id: "t4_base".to_string(),
            shot_id: "s4".to_string(),
            origin: TakeOrigin::Generated,
            video: fref("takes/t4_base.mp4", "sha_t4_base"),
            in_frame: 0,
            frame_count: 72,
            parent_take_id: None,
            repair_id: None,
            recipe: None,
            quality_tier: Some(QualityTier::Highlight),
            first_frame_sha256: None,
        })
        .expect("append t4_base");
    project.repairs.push(Repair {
        id: "rep_s4".to_string(),
        base_take_id: "t4_base".to_string(),
        defect: [10, 30],
        before_frame: 5,
        after: RepairAfter::KeepAfter { frame: 40 },
        instruction: "fix seam".to_string(),
        candidate_take_ids: vec!["t4_rep_c1".to_string()],
        chosen_take_id: Some("t4_rep_c1".to_string()),
    });
    project
        .append_take(Take {
            id: "t4_rep_c1".to_string(),
            shot_id: "s4".to_string(),
            origin: TakeOrigin::Repaired,
            video: fref("takes/t4_rep_c1.mp4", "sha_t4_rep_c1"),
            in_frame: 0,
            frame_count: 72,
            parent_take_id: Some("t4_base".to_string()),
            repair_id: Some("rep_s4".to_string()),
            recipe: Some(Recipe {
                engine: "h3".to_string(),
                workflow_sha: "wf_h3_real".to_string(),
                prompt: "fix seam".to_string(),
                seed: 7,
                inputs: vec![],
                steps: None, role_inputs: vec![],
            }),
            quality_tier: Some(QualityTier::Highlight),
            first_frame_sha256: None,
        })
        .expect("append t4_rep_c1");

    // s5 has an unadopted Highlight take, but selected_take_id is None -> MUST be MissingTake!
    project
        .append_take(Take {
            id: "t5_unadopted".to_string(),
            shot_id: "s5".to_string(),
            origin: TakeOrigin::Generated,
            video: fref("takes/t5_unadopted.mp4", "sha_t5_unadopted"),
            in_frame: 0,
            frame_count: 48,
            parent_take_id: None,
            repair_id: None,
            recipe: None,
            quality_tier: Some(QualityTier::Highlight),
            first_frame_sha256: None,
        })
        .expect("append t5_unadopted");

    let mut history = ProjectHistoryV4::new();
    history.record_seam_verification_for_hash(
        "rep_s4",
        "t4_rep_c1",
        "sha_t4_rep_c1",
        false,
        "exit PSNR 20.1 dB",
    );

    let summary = audit_project_tiers_with_history(&project, Some(&history));
    assert_eq!(summary.per_shot.len(), 5);
    // Only s1 is ready! s2/s3 are MockOnly, s4 is SeamFailed, s5 is MissingTake.
    assert_eq!(summary.ready_shots, 1);
    assert_eq!(summary.missing_take_shots, 1);

    assert_eq!(
        summary.per_shot[0].status,
        ShotTierStatus::MeetsTarget {
            current: QualityTier::Standard,
            target: QualityTier::Standard,
        }
    );
    assert_eq!(summary.per_shot[0].active_take_id.as_deref(), Some("t1"));
    assert_eq!(summary.per_shot[0].status.badge_ko(), "충족");
    assert!(summary.per_shot[0].status.is_ready());

    assert_eq!(
        summary.per_shot[1].status,
        ShotTierStatus::MockOnly {
            current: QualityTier::Standard,
            target: QualityTier::Standard,
        }
    );
    assert_eq!(summary.per_shot[1].status.badge_ko(), "목업(미충족)");
    assert!(!summary.per_shot[1].status.is_ready());

    assert_eq!(
        summary.per_shot[2].status,
        ShotTierStatus::MockOnly {
            current: QualityTier::Highlight,
            target: QualityTier::Standard,
        }
    );
    assert!(!summary.per_shot[2].status.is_ready());

    assert_eq!(
        summary.per_shot[3].status,
        ShotTierStatus::SeamFailed {
            current: QualityTier::Highlight,
            target: QualityTier::Highlight,
        }
    );
    assert_eq!(summary.per_shot[3].status.badge_ko(), "이음새 실패");
    assert!(!summary.per_shot[3].status.is_ready());

    assert_eq!(summary.per_shot[4].status, ShotTierStatus::MissingTake);
    assert_eq!(summary.per_shot[4].status.badge_ko(), "영상 없음");
    assert!(!summary.per_shot[4].status.is_ready());

    assert_eq!(
        ShotTierStatus::BelowTarget {
            current: QualityTier::Draft,
            target: QualityTier::Highlight,
        }
        .badge_ko(),
        "승격 필요"
    );

    // Without history, audit_project_tiers delegates with None (so s4 is MeetsTarget, s2/s3 remain MockOnly)
    let no_hist = audit_project_tiers(&project);
    assert_eq!(no_hist.ready_shots, 2);
    assert_eq!(
        no_hist.per_shot[3].status,
        ShotTierStatus::MeetsTarget {
            current: QualityTier::Highlight,
            target: QualityTier::Highlight,
        }
    );

    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn p1_3_line_text_edit_and_disk_video_hash_change_caught_even_with_recipe_none() {
    let dir = temp_dir("p1_3_impact");
    let mut project = build_r4_disk_project(&dir);

    // Legacy Line JSON without audio_text_sha256 deserializes cleanly
    let legacy_line: Line = serde_json::from_str(
        r#"{"id":"lx","speaker":"noah","text":"hello","voice_id":"v1","audio":{"path":"a.wav","sha256":"abc"}}"#,
    )
    .expect("legacy line");
    assert_eq!(legacy_line.audio_text_sha256, None);
    assert!(!legacy_line.is_audio_stale_for_text());
    assert!(!serde_json::to_string(&legacy_line)
        .unwrap()
        .contains("audio_text_sha256"));

    // Baseline: line text matches audio_text_sha256, videos match disk -> Indeterminate (recipe: None), 0 stale lines
    assert!(!project.line("l1").unwrap().is_audio_stale_for_text());
    let base_mem = project.compute_change_impact();
    assert_eq!(base_mem.stale_line_count, 0);
    assert_eq!(base_mem.stale_shot_count, 0);
    assert_eq!(base_mem.indeterminate_shot_count, 2);

    let base_disk = project.compute_change_impact_on_disk(&dir);
    assert_eq!(base_disk.stale_line_count, 0);
    assert_eq!(base_disk.stale_shot_count, 0);
    assert!(base_disk.missing_files.is_empty());
    assert!(base_disk.disk_changed_files.is_empty());

    // 1. Edit line text -> l1.is_audio_stale_for_text() == true!
    //    Both compute_change_impact AND compute_change_impact_on_disk MUST count l1 as stale
    //    AND mark s1 NeedsRefresh EVEN THOUGH t1 has recipe: None!
    project.line_mut("l1").unwrap().text = "내가 내 무지개를 구름 속에 두었노라".to_string();
    assert!(project.line("l1").unwrap().is_audio_stale_for_text());

    for report in [
        project.compute_change_impact(),
        project.compute_change_impact_on_disk(&dir),
    ] {
        assert_eq!(report.stale_line_count, 1);
        assert_eq!(report.stale_shot_count, 1);
        match report.shot_statuses.get("s1").unwrap() {
            StaleStatus::NeedsRefresh { reasons } => {
                assert!(
                    reasons
                        .iter()
                        .any(|r| r.contains("대사 텍스트 변경으로 음성 갱신 필요")),
                    "expected text-stale reason, got {reasons:?}"
                );
            }
            other => panic!("expected s1 NeedsRefresh after text edit, got {other:?}"),
        }
        assert!(report.summary_ko.contains("갱신 필요"));
    }

    // Re-sync line text hash -> back to 0 stale lines
    let new_sha = sha256_bytes(project.line("l1").unwrap().text.as_bytes());
    project.line_mut("l1").unwrap().audio_text_sha256 = Some(new_sha);
    assert!(!project.line("l1").unwrap().is_audio_stale_for_text());

    // 2. Modify t2.mp4 (which has recipe: None!) on disk -> MUST flip to NeedsRefresh with video disk hash reason!
    std::fs::write(dir.join("takes/t2.mp4"), b"MP4_R4_T2_TAMPERED_ON_DISK")
        .expect("modify t2.mp4");
    match project.compute_take_stale_status_on_disk("t2", &dir) {
        StaleStatus::NeedsRefresh { reasons } => {
            assert!(
                reasons
                    .iter()
                    .any(|r| r.contains("영상 파일 디스크 해시 변경됨")),
                "expected video disk hash changed reason, got {reasons:?}"
            );
        }
        other => panic!("expected NeedsRefresh when recipe:None video changes on disk, got {other:?}"),
    }

    let disk_after_vid = project.compute_change_impact_on_disk(&dir);
    assert_eq!(disk_after_vid.stale_shot_count, 1);
    assert!(disk_after_vid
        .disk_changed_files
        .contains(&"takes/t2.mp4".to_string()));
    assert!(
        !disk_after_vid.summary_ko.contains("판단 불가")
            && !disk_after_vid.summary_ko.contains("모두 최신 상태"),
        "summary_ko must surface disk change, got: {}",
        disk_after_vid.summary_ko
    );

    // 3. Restore t2.mp4, tamper bgm/theme.wav while both shots are Indeterminate ->
    //    summary_ko MUST still surface disk_changed_files (never falsely "판단 불가"!)
    std::fs::write(dir.join("takes/t2.mp4"), b"MP4_R4_T2_IMPORTED").expect("restore t2.mp4");
    std::fs::write(dir.join("bgm/theme.wav"), b"RIFF_R4_BGM_MODIFIED").expect("modify bgm");
    let disk_bgm = project.compute_change_impact_on_disk(&dir);
    assert!(disk_bgm
        .disk_changed_files
        .contains(&"bgm/theme.wav".to_string()));
    assert!(
        disk_bgm.summary_ko.contains("갱신 필요")
            && !disk_bgm.summary_ko.contains("판단 불가"),
        "summary_ko must surface bgm disk change even with indeterminate shots, got: {}",
        disk_bgm.summary_ko
    );

    // 4. Clear l1 audio -> s1 (recipe: None) becomes NeedsRefresh with "대사 음성 누락"
    project.line_mut("l1").unwrap().audio = None;
    let missing_audio_rep = project.compute_change_impact();
    assert_eq!(missing_audio_rep.stale_line_count, 1);
    match missing_audio_rep.shot_statuses.get("s1").unwrap() {
        StaleStatus::NeedsRefresh { reasons } => {
            assert!(reasons.iter().any(|r| r.contains("대사 음성 누락")));
        }
        other => panic!("expected NeedsRefresh for missing line audio, got {other:?}"),
    }

    let _ = std::fs::remove_dir_all(&dir);
}
