use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use vcue_model::*;

static DIR_SEQ: AtomicU64 = AtomicU64::new(1);

fn temp_dir(name: &str) -> PathBuf {
    let base = std::env::var("TMPDIR")
        .map(PathBuf::from)
        .unwrap_or_else(|_| std::env::temp_dir());
    let seq = DIR_SEQ.fetch_add(1, Ordering::Relaxed);
    let dir = base.join(format!("vcue_v4_{name}_{}_{seq}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).expect("create temp dir");
    dir
}

fn fref(path: &str, sha: &str) -> FileRef {
    FileRef {
        path: path.to_string(),
        sha256: sha.to_string(),
    }
}

fn sample_project() -> ProjectV4 {
    let line_audio = fref("audio/line_01.wav", "sha_line_01");
    let noah_front = fref("sheets/noah_front.png", "sha_noah_front");
    let noah_left = fref("sheets/noah_left.png", "sha_noah_left");
    let bgm_audio = fref("bgm/promise.wav", "sha_bgm_promise");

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
                audio: bgm_audio,
                start: ShotAnchor {
                    shot_id: "s2".to_string(),
                    offset_frames: 12,
                },
                end: ShotAnchor {
                    shot_id: "s3".to_string(),
                    offset_frames: 48,
                },
                source_in_ms: 1500,
                source_out_ms: None,
                candidate_id: None,
                gain_db: -6.0,
                duck_db: -12.0,
                fade_in_ms: 500,
                fade_out_ms: 800,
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
                tts_text: Some("무지개가, 구름 속에 있나니".to_string()),
                voice_id: "vc_noah".to_string(),
                audio: Some(line_audio.clone()),
                audio_text_sha256: Some(sha256_bytes("무지개가 구름 속에 있나니".as_bytes())),
                subtitle_only: false,
            },
            Line {
                id: "l2".to_string(),
                speaker: "narrator".to_string(),
                text: "하나님이 노아와 언약을 세우시니라".to_string(),
                tts_text: None,
                voice_id: "vc_narrator".to_string(),
                audio: Some(fref("audio/line_02.wav", "sha_line_02")),
                audio_text_sha256: Some(sha256_bytes(
                    "하나님이 노아와 언약을 세우시니라".as_bytes(),
                )),
                subtitle_only: false,
            },
        ],
        shots: vec![
            Shot {
                id: "s1".to_string(),
                title: "언약의 하늘".to_string(),
                direction: "Wide shot of wet hills under clearing sky".to_string(),
                duration_frames: 96,
                lines: vec![ShotLineRef {
                    line_id: "l1".to_string(),
                    offset_frames: 6,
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
                direction: "Medium shot of Noah looking up".to_string(),
                duration_frames: 120,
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
                direction: "Rainbow arching over river valley".to_string(),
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
                video: fref("takes/t1.mp4", "sha_t1"),
                in_frame: 0,
                frame_count: 96,
                parent_take_id: None,
                repair_id: None,
                recipe: Some(Recipe {
                    engine: "h3".to_string(),
                    workflow_sha: "wf_sha_1".to_string(),
                    prompt: "noah under clearing sky".to_string(),
                    seed: 42,
                    inputs: vec![line_audio.clone(), noah_front.clone(), noah_left.clone()],
                    steps: None, role_inputs: vec![],
                }),
                quality_tier: None,
                first_frame_sha256: None,
            },
            Take {
                id: "t2".to_string(),
                shot_id: "s2".to_string(),
                origin: TakeOrigin::Generated,
                video: fref("takes/t2.mp4", "sha_t2"),
                in_frame: 0,
                frame_count: 120,
                parent_take_id: None,
                repair_id: None,
                recipe: Some(Recipe {
                    engine: "wan".to_string(),
                    workflow_sha: "wf_sha_2".to_string(),
                    prompt: "noah looking up".to_string(),
                    seed: 99,
                    inputs: vec![
                        fref("audio/line_02.wav", "sha_line_02"),
                        noah_front.clone(),
                        noah_left.clone(),
                    ],
                    steps: None, role_inputs: vec![],
                }),
                quality_tier: None,
                first_frame_sha256: None,
            },
            Take {
                id: "t3".to_string(),
                shot_id: "s3".to_string(),
                origin: TakeOrigin::Generated,
                video: fref("takes/t3.mp4", "sha_t3"),
                in_frame: 0,
                frame_count: 72,
                parent_take_id: None,
                repair_id: None,
                recipe: Some(Recipe {
                    engine: "h3".to_string(),
                    workflow_sha: "wf_sha_3".to_string(),
                    prompt: "rainbow over valley".to_string(),
                    seed: 7,
                    inputs: vec![],
                    steps: None, role_inputs: vec![],
                }),
                quality_tier: None,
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
            outfit: "oatmeal raw hemp robe".to_string(),
            views: FourViews {
                face: None,
                front: Some(noah_front),
                left: Some(noah_left),
                right: None,
                back: None,
            },
            forbid: vec!["저고리".to_string()],
            locked: true,
        }],
        sets: vec![],
    }
}

#[test]
fn sha256_matches_nist_vectors_and_streams_large_files() {
    assert_eq!(
        sha256_bytes(b""),
        "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855"
    );
    assert_eq!(
        sha256_bytes(b"abc"),
        "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
    );
    assert_eq!(
        sha256_bytes(b"abcdbcdecdefdefgefghfghighijhijkijkljklmklmnlmnomnopnopq"),
        "248d6a61d20638b8e5c026930c3e6039a33ce45964ff2167f6ecedd419db06c1"
    );

    let dir = temp_dir("sha256");
    let big_path = dir.join("stream.bin");
    let data: Vec<u8> = (0..150_000u32).map(|i| (i % 251) as u8).collect();
    std::fs::write(&big_path, &data).expect("write big file");

    let file_digest = sha256_file(&big_path).expect("sha256_file");
    assert_eq!(file_digest, sha256_bytes(&data));

    let fref = FileRef::from_file(&big_path, "takes/stream.bin").expect("FileRef::from_file");
    assert_eq!(fref.path, "takes/stream.bin");
    assert_eq!(fref.sha256, file_digest);

    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn project_v4_serde_validation_spans_and_bgm_anchor_ripple() {
    let dir = temp_dir("project_v4");
    let mut project = sample_project();
    project.validate().expect("valid sample project");

    // Round-trip atomic save/load
    let proj_path = dir.join(PROJECT_V4_FILENAME);
    project.save_atomic(&proj_path).expect("save vcue_project.json");
    let loaded = ProjectV4::load(&proj_path).expect("load vcue_project.json");
    assert_eq!(loaded, project);

    // RepairAfter tagged JSON check (strictly 2 variants + deny_unknown_fields)
    let keep_json = serde_json::to_string(&RepairAfter::KeepAfter { frame: 60 }).unwrap();
    assert_eq!(keep_json, r#"{"mode":"keep_after","frame":60}"#);
    assert_eq!(
        serde_json::from_str::<RepairAfter>(&keep_json).unwrap(),
        RepairAfter::KeepAfter { frame: 60 }
    );
    let regen_json = serde_json::to_string(&RepairAfter::RegenerateToCut {
        keyframe: fref("kf/end.png", "sha_kf"),
    })
    .unwrap();
    assert!(regen_json.contains(r#""mode":"regenerate_to_cut""#));
    assert!(serde_json::from_str::<RepairAfter>(
        r#"{"mode":"keep_after","frame":60,"extra":1}"#
    )
    .is_err());
    assert!(serde_json::from_str::<RepairAfter>(r#"{"mode":"third_mode"}"#).is_err());

    // Dynamic computed_shot_spans
    let spans = project.computed_shot_spans();
    assert_eq!(
        spans,
        vec![
            ComputedShotSpan {
                shot_id: "s1".to_string(),
                start_frame: 0,
                end_frame: 96,
                duration_frames: 96,
            },
            ComputedShotSpan {
                shot_id: "s2".to_string(),
                start_frame: 96,
                end_frame: 216,
                duration_frames: 120,
            },
            ComputedShotSpan {
                shot_id: "s3".to_string(),
                start_frame: 216,
                end_frame: 288,
                duration_frames: 72,
            },
        ]
    );
    assert_eq!(project.total_frames(), 288);

    // BGM region anchored to s2+12 .. s3+48 => (96+12, 216+48) = (108, 264)
    assert_eq!(
        project.resolve_bgm_region_frames(&project.chapter.bgm_regions[0]),
        Some((108, 264))
    );

    // Editing s1 duration automatically shifts downstream BGM region!
    project.shot_mut("s1").unwrap().duration_frames = 120;
    assert_eq!(
        project.resolve_bgm_region_frames(&project.chapter.bgm_regions[0]),
        Some((132, 288))
    );

    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn validate_enforces_schema_unique_ids_take_ownership_and_repair_bounds() {
    let mut bad_schema = sample_project();
    bad_schema.schema = "vcue.project/v1".to_string();
    assert!(bad_schema.validate().is_err());

    let mut bad_fps = sample_project();
    bad_fps.chapter.fps = 0;
    assert!(bad_fps.validate().is_err());

    let mut dup_shot = sample_project();
    dup_shot.shots.push(dup_shot.shots[0].clone());
    assert!(dup_shot.validate().is_err());

    let mut wrong_shot_take = sample_project();
    wrong_shot_take.shot_mut("s1").unwrap().approved_take_id = Some("t2".to_string());
    assert!(wrong_shot_take.validate().is_err());

    // Valid repair
    let mut p = sample_project();
    p.repairs.push(Repair {
        id: "r1".to_string(),
        base_take_id: "t1".to_string(),
        defect: [30, 50],
        before_frame: 20,
        after: RepairAfter::KeepAfter { frame: 60 },
        instruction: "fix hand".to_string(),
        candidate_take_ids: vec![],
        chosen_take_id: None,
    });
    p.validate().expect("valid repair bounds");

    // defect[0] >= defect[1]
    p.repairs[0].defect = [50, 50];
    assert!(p.validate().is_err());
    p.repairs[0].defect = [30, 50];

    // before_frame > defect[0]
    p.repairs[0].before_frame = 31;
    assert!(p.validate().is_err());
    p.repairs[0].before_frame = 20;

    // KeepAfter frame < defect[1]
    p.repairs[0].after = RepairAfter::KeepAfter { frame: 49 };
    assert!(p.validate().is_err());

    // KeepAfter frame > base_take.frame_count (96)
    p.repairs[0].after = RepairAfter::KeepAfter { frame: 97 };
    assert!(p.validate().is_err());

    // Exact boundary KeepAfter frame == frame_count is valid
    p.repairs[0].after = RepairAfter::KeepAfter { frame: 96 };
    p.validate().expect("boundary frame == frame_count valid");
}

#[test]
fn take_immutability_and_locked_sheet_lineage_and_stale_detection() {
    let mut project = sample_project();

    // Take immutability: duplicate ID rejected
    let dup = project.take("t1").unwrap().clone();
    assert!(project.append_take(dup).is_err());

    // Fresh before edits
    assert_eq!(project.compute_take_stale_status("t1"), StaleStatus::Fresh);
    assert_eq!(project.compute_take_stale_status("t2"), StaleStatus::Fresh);
    assert_eq!(project.compute_take_stale_status("t3"), StaleStatus::Fresh);
    let impact0 = project.compute_change_impact();
    assert_eq!(impact0.stale_shot_count, 0);
    assert_eq!(impact0.stale_line_count, 0);
    assert!(impact0.unapproved_shot_ids.is_empty());
    assert_eq!(impact0.summary_ko, "모두 최신 상태");

    // Update locked sheet -> creates sheet_noah_v2 (unlocked), preserves locked sheet_noah,
    // updates shot.sheet_ids, NEVER deletes approved_take_id!
    let new_views = FourViews {
        face: None,
        front: Some(fref("sheets/noah_front_v2.png", "sha_noah_front_v2")),
        left: Some(fref("sheets/noah_left.png", "sha_noah_left")),
        right: None,
        back: None,
    };
    let new_sheet_id = project
        .update_sheet_preserving_locked(
            "sheet_noah",
            new_views,
            vec!["저고리".to_string(), "금속".to_string()],
            Some("dark hemp coat".to_string()),
        )
        .expect("version locked sheet");
    assert_eq!(new_sheet_id, "sheet_noah_v2");
    assert!(project.sheet("sheet_noah").unwrap().locked);
    assert_eq!(
        project.sheet("sheet_noah").unwrap().outfit,
        "oatmeal raw hemp robe"
    );
    assert!(!project.sheet("sheet_noah_v2").unwrap().locked);
    assert_eq!(project.shot("s1").unwrap().sheet_ids, vec!["sheet_noah_v2"]);
    assert_eq!(project.shot("s2").unwrap().sheet_ids, vec!["sheet_noah_v2"]);
    assert_eq!(
        project.shot("s1").unwrap().approved_take_id.as_deref(),
        Some("t1")
    );
    assert_eq!(
        project.shot("s2").unwrap().approved_take_id.as_deref(),
        Some("t2")
    );
    project.validate().expect("project still valid after sheet version");

    // Both t1 and t2 now need refresh because sheet_noah_v2 changed front view!
    assert!(matches!(
        project.compute_take_stale_status("t1"),
        StaleStatus::NeedsRefresh { .. }
    ));
    assert!(matches!(
        project.compute_take_stale_status("t2"),
        StaleStatus::NeedsRefresh { .. }
    ));
    assert_eq!(project.compute_take_stale_status("t3"), StaleStatus::Fresh);

    let impact1 = project.compute_change_impact();
    assert_eq!(impact1.stale_shot_count, 2);
    assert_eq!(impact1.summary_ko, "갱신 필요: 영상 2개");

    // Imported take without recipe -> Indeterminate
    project
        .append_take(Take {
            id: "t3_imp".to_string(),
            shot_id: "s3".to_string(),
            origin: TakeOrigin::Imported,
            video: fref("takes/t3_imp.mp4", "sha_t3_imp"),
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
        project.compute_take_stale_status("t3_imp"),
        StaleStatus::Indeterminate
    );
}

#[test]
fn history_v4_undo_redo_cap_and_seam_review_adoption_guard() {
    let dir = temp_dir("history_v4");
    let mut history = ProjectHistoryV4::new();
    let mut project = sample_project();

    // Push 40 undo entries -> capped at 32
    for i in 0..40u32 {
        history.push_undo(format!("edit_{i}"), project.clone());
        project.shot_mut("s1").unwrap().duration_frames = 96 + i + 1;
    }
    assert_eq!(history.undo_stack.len(), MAX_UNDO_ENTRIES);
    assert_eq!(history.undo_stack[0].label, "edit_8");
    assert_eq!(history.undo_stack[31].label, "edit_39");
    assert!(history.redo_stack.is_empty());

    // Undo and redo round-trip
    let (label, prev) = history.undo(project.clone()).expect("undo");
    assert_eq!(label, "edit_39");
    assert_eq!(prev.shot("s1").unwrap().duration_frames, 135);
    assert_eq!(history.redo_stack.len(), 1);

    let (rlabel, redone) = history.redo(prev).expect("redo");
    assert_eq!(rlabel, "edit_39");
    assert_eq!(redone.shot("s1").unwrap().duration_frames, 136);
    assert!(history.redo_stack.is_empty());

    // New push_undo clears redo_stack
    let (_, undone_again) = history.undo(redone).expect("undo again");
    assert_eq!(history.redo_stack.len(), 1);
    history.push_undo("new_branch", undone_again);
    assert!(history.redo_stack.is_empty());

    // Seam review adoption guard: KeepAfter requires BOTH before_checked && after_checked
    let keep_repair = Repair {
        id: "rep_keep".to_string(),
        base_take_id: "t1".to_string(),
        defect: [30, 50],
        before_frame: 20,
        after: RepairAfter::KeepAfter { frame: 60 },
        instruction: "clean sleeve".to_string(),
        candidate_take_ids: vec!["t1_cand".to_string()],
        chosen_take_id: None,
    };
    assert!(history.can_adopt_candidate(&keep_repair, "t1_cand").is_err());
    history.mark_before_checked("rep_keep", "t1_cand");
    assert!(!history.seam_reviews["rep_keep:t1_cand"].both_checked());
    assert!(history.can_adopt_candidate(&keep_repair, "t1_cand").is_err());
    history.mark_after_checked("rep_keep", "t1_cand");
    assert!(history.seam_reviews["rep_keep:t1_cand"].both_checked());
    assert!(history.can_adopt_candidate(&keep_repair, "t1_cand").is_ok());

    // RegenerateToCut requires before_checked only
    let regen_repair = Repair {
        id: "rep_regen".to_string(),
        base_take_id: "t1".to_string(),
        defect: [30, 50],
        before_frame: 20,
        after: RepairAfter::RegenerateToCut {
            keyframe: fref("kf/cut.png", "sha_cut"),
        },
        instruction: "regenerate tail".to_string(),
        candidate_take_ids: vec!["t1_regen".to_string()],
        chosen_take_id: None,
    };
    assert!(history.can_adopt_candidate(&regen_repair, "t1_regen").is_err());
    history.mark_before_checked("rep_regen", "t1_regen");
    assert!(history.can_adopt_candidate(&regen_repair, "t1_regen").is_ok());

    // Atomic save/load of vcue_history.json
    history.selected_shot_id = Some("s1".to_string());
    history.playhead_frame = 42;
    history.active_repair_id = Some("rep_keep".to_string());
    let hist_path = dir.join(HISTORY_V4_FILENAME);
    history.save_atomic(&hist_path).expect("save history");
    let loaded = ProjectHistoryV4::load(&hist_path).expect("load history");
    assert_eq!(loaded.selected_shot_id, history.selected_shot_id);
    assert_eq!(loaded.playhead_frame, history.playhead_frame);
    assert_eq!(loaded.active_repair_id, history.active_repair_id);
    assert_eq!(loaded.seam_reviews, history.seam_reviews);
    assert_eq!(loaded.undo_stack.len(), history.undo_stack.len());
    assert_eq!(loaded.redo_stack.len(), history.redo_stack.len());
    for (l, h) in loaded.undo_stack.iter().zip(history.undo_stack.iter()) {
        assert_eq!(l.label, h.label);
        assert!(l.snapshot.is_none());
        assert!(l.snapshot_file.is_some());
        assert_eq!(l.resolve_snapshot(Some(&dir)), h.resolve_snapshot(Some(&dir)));
    }

    // Ensure no unknown fields slip through
    let mut map: BTreeMap<String, serde_json::Value> =
        serde_json::from_str(&std::fs::read_to_string(&hist_path).unwrap()).unwrap();
    map.insert("gpu_index".to_string(), serde_json::json!(0));
    let bad_json = serde_json::to_string(&map).unwrap();
    assert!(serde_json::from_str::<ProjectHistoryV4>(&bad_json).is_err());

    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn quality_tier_helpers_and_backward_compat_deserialization() {
    assert_eq!(QualityTier::default(), QualityTier::Standard);

    assert_eq!(QualityTier::Draft.label_ko(), "초안");
    assert_eq!(QualityTier::Standard.label_ko(), "일반");
    assert_eq!(QualityTier::Highlight.label_ko(), "하이라이트");

    assert_eq!(QualityTier::Draft.rank(), 1);
    assert_eq!(QualityTier::Standard.rank(), 2);
    assert_eq!(QualityTier::Highlight.rank(), 3);

    assert_eq!(QualityTier::Draft.cost_weight(), 1);
    assert_eq!(QualityTier::Standard.cost_weight(), 3);
    assert_eq!(QualityTier::Highlight.cost_weight(), 10);

    assert_eq!(QualityTier::Draft.next(), QualityTier::Standard);
    assert_eq!(QualityTier::Standard.next(), QualityTier::Highlight);
    assert_eq!(QualityTier::Highlight.next(), QualityTier::Draft);

    assert_eq!(QualityTier::Draft.prev(), QualityTier::Highlight);
    assert_eq!(QualityTier::Standard.prev(), QualityTier::Draft);
    assert_eq!(QualityTier::Highlight.prev(), QualityTier::Standard);

    assert!(QualityTier::Highlight.meets(QualityTier::Draft));
    assert!(QualityTier::Highlight.meets(QualityTier::Standard));
    assert!(QualityTier::Highlight.meets(QualityTier::Highlight));
    assert!(QualityTier::Standard.meets(QualityTier::Draft));
    assert!(!QualityTier::Draft.meets(QualityTier::Standard));
    assert!(!QualityTier::Standard.meets(QualityTier::Highlight));

    // Legacy Shot and Take JSON without quality_tier MUST deserialize cleanly
    let legacy_shot_json = r#"{
        "id": "s_old",
        "title": "Legacy",
        "direction": "Wide shot",
        "duration_frames": 48
    }"#;
    let legacy_shot: Shot = serde_json::from_str(legacy_shot_json).expect("legacy shot");
    assert_eq!(legacy_shot.quality_tier, QualityTier::Standard);

    let legacy_take_json = r#"{
        "id": "t_old",
        "shot_id": "s_old",
        "origin": "generated",
        "video": { "path": "takes/t_old.mp4", "sha256": "abc" },
        "in_frame": 0,
        "frame_count": 48
    }"#;
    let legacy_take: Take = serde_json::from_str(legacy_take_json).expect("legacy take");
    assert_eq!(legacy_take.quality_tier, None);
    let reserialized = serde_json::to_string(&legacy_take).unwrap();
    assert!(!reserialized.contains("quality_tier"));

    let mut tagged_take = legacy_take;
    tagged_take.quality_tier = Some(QualityTier::Highlight);
    let tagged_json = serde_json::to_string(&tagged_take).unwrap();
    assert!(tagged_json.contains(r#""quality_tier":"highlight""#));
}

#[test]
fn classify_audit_and_shots_needing_tier_pass_contract() {
    // Deterministic heuristic classification
    assert_eq!(
        classify_shot_tier("함의 장면", "reverse-walk covering Noah", 1, 2, false),
        QualityTier::Highlight
    );
    assert_eq!(
        classify_shot_tier("노아의 눈물", "Close-up hero emotion", 1, 1, false),
        QualityTier::Highlight
    );
    assert_eq!(
        classify_shot_tier("일반 장면", "normal walk", 0, 0, true),
        QualityTier::Highlight
    );
    assert_eq!(
        classify_shot_tier("배경 전환", "Wide establishing landscape transition", 0, 0, false),
        QualityTier::Standard
    );
    assert_eq!(
        classify_shot_tier("임시 컷", "rough placeholder TBD", 1, 1, false),
        QualityTier::Draft
    );
    assert_eq!(
        classify_shot_tier("대화 장면", "Medium two-shot", 1, 1, false),
        QualityTier::Standard
    );

    // Build a 4-shot project covering MissingTake, BelowTarget, MeetsTarget, ExceedsTarget
    let mut project = sample_project();
    project.chapter.shot_ids.push("s4".to_string());
    project.shots.push(Shot {
        id: "s4".to_string(),
        title: "초안 컷".to_string(),
        direction: "rough placeholder".to_string(),
        duration_frames: 48,
        lines: vec![],
        sheet_ids: vec![],
        selected_take_id: None,
        approved_take_id: None,
        quality_tier: QualityTier::Draft,
        blocking: None,
        first_frames: Vec::new(),
        selected_first_frame_id: None,
        approved_first_frame_id: None,
        no_first_frame: false,
        part_label: None, act_label: None,
    });

    // s1: target Highlight, only has Draft take (BelowTarget)
    project.shot_mut("s1").unwrap().quality_tier = QualityTier::Highlight;
    project.takes[0].quality_tier = Some(QualityTier::Draft);

    // s2: target Standard, has Standard take (MeetsTarget)
    project.shot_mut("s2").unwrap().quality_tier = QualityTier::Standard;
    project.takes[1].quality_tier = Some(QualityTier::Standard);

    // s3: target Draft, has Highlight take (ExceedsTarget)
    project.shot_mut("s3").unwrap().quality_tier = QualityTier::Draft;
    project.takes[2].quality_tier = Some(QualityTier::Highlight);

    // s4: target Draft, no take (MissingTake)
    let summary = audit_project_tiers(&project);
    assert_eq!(summary.draft_shots, 2);
    assert_eq!(summary.standard_shots, 1);
    assert_eq!(summary.highlight_shots, 1);
    assert_eq!(summary.missing_take_shots, 1);
    assert_eq!(summary.below_target_shots, 1);
    assert_eq!(summary.ready_shots, 2);
    assert_eq!(summary.estimated_remaining_cost_units, 10 + 1);

    assert_eq!(
        summary.per_shot[0].status,
        ShotTierStatus::BelowTarget {
            current: QualityTier::Draft,
            target: QualityTier::Highlight,
        }
    );
    assert_eq!(
        summary.per_shot[1].status,
        ShotTierStatus::MeetsTarget {
            current: QualityTier::Standard,
            target: QualityTier::Standard,
        }
    );
    assert_eq!(
        summary.per_shot[2].status,
        ShotTierStatus::ExceedsTarget {
            current: QualityTier::Highlight,
            target: QualityTier::Draft,
        }
    );
    assert_eq!(summary.per_shot[3].status, ShotTierStatus::MissingTake);

    // Phase pass filters
    assert_eq!(
        shots_needing_tier_pass(&project, QualityTier::Draft),
        vec!["s4"]
    );
    assert_eq!(
        shots_needing_tier_pass(&project, QualityTier::Standard),
        vec!["s1"]
    );
    assert_eq!(
        shots_needing_tier_pass(&project, QualityTier::Highlight),
        vec!["s1"]
    );

    // After adding a Standard take for s1, Standard pass no longer includes s1, Highlight still does
    project
        .append_take(Take {
            id: "t1_std".to_string(),
            shot_id: "s1".to_string(),
            origin: TakeOrigin::Generated,
            video: fref("takes/t1_std.mp4", "sha_t1_std"),
            in_frame: 0,
            frame_count: 96,
            parent_take_id: Some("t1".to_string()),
            repair_id: None,
            recipe: None,
            quality_tier: Some(QualityTier::Standard),
            first_frame_sha256: None,
        })
        .expect("append std take");
    assert!(shots_needing_tier_pass(&project, QualityTier::Standard).is_empty());
    assert_eq!(
        shots_needing_tier_pass(&project, QualityTier::Highlight),
        vec!["s1"]
    );
}
