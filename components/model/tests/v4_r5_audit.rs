use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use vcue_model::*;

static DIR_SEQ: AtomicU64 = AtomicU64::new(1);

fn temp_dir(name: &str) -> PathBuf {
    let base = std::env::var("TMPDIR")
        .map(PathBuf::from)
        .unwrap_or_else(|_| std::env::temp_dir());
    let seq = DIR_SEQ.fetch_add(1, Ordering::Relaxed);
    let dir = base.join(format!("vcue_r5_audit_{name}_{}_{seq}", std::process::id()));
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

fn base_project() -> ProjectV4 {
    let l1_text = "무지개가 구름 속에 있나니".to_string();
    let l1_audio = fref("audio/l1.wav", "sha_l1");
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
            bgm_regions: vec![],
            bgm_candidates: Vec::new(),
            selected_bgm_candidate_id: None,
            script: Vec::new(),
            bgm_mix: None,
            bgm_dips: Vec::new(),
        },
        lines: vec![Line {
            id: "l1".to_string(),
            speaker: "noah".to_string(),
            audio_text_sha256: Some(sha256_bytes(l1_text.as_bytes())),
            text: l1_text,
            tts_text: None,
            voice_id: "vc_noah".to_string(),
            audio: Some(l1_audio.clone()),
            subtitle_only: false,
        }],
        shots: vec![
            Shot {
                id: "s1".to_string(),
                title: "샷 1".to_string(),
                direction: "Medium shot".to_string(),
                duration_frames: 72,
                lines: vec![ShotLineRef {
                    line_id: "l1".to_string(),
                    offset_frames: 0,
                }],
                sheet_ids: vec![],
                selected_take_id: Some("t1_real".to_string()),
                approved_take_id: Some("t1_real".to_string()),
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
                title: "샷 2".to_string(),
                direction: "Wide shot".to_string(),
                duration_frames: 48,
                lines: vec![],
                sheet_ids: vec![],
                selected_take_id: Some("t2_real".to_string()),
                approved_take_id: Some("t2_real".to_string()),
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
                id: "t1_real".to_string(),
                shot_id: "s1".to_string(),
                origin: TakeOrigin::Generated,
                video: fref("takes/t1_real.mp4", "sha_t1_real"),
                in_frame: 0,
                frame_count: 72,
                parent_take_id: None,
                repair_id: None,
                recipe: Some(Recipe {
                    engine: "h3".to_string(),
                    workflow_sha: "wf_real_h3".to_string(),
                    prompt: "noah speaking".to_string(),
                    seed: 11,
                    inputs: vec![l1_audio],
                    steps: None, role_inputs: vec![],
                }),
                quality_tier: Some(QualityTier::Standard),
                first_frame_sha256: None,
            },
            Take {
                id: "t2_real".to_string(),
                shot_id: "s2".to_string(),
                origin: TakeOrigin::Generated,
                video: fref("takes/t2_real.mp4", "sha_t2_real"),
                in_frame: 0,
                frame_count: 48,
                parent_take_id: None,
                repair_id: None,
                recipe: Some(Recipe {
                    engine: "wan".to_string(),
                    workflow_sha: "wf_real_wan".to_string(),
                    prompt: "wide horizon".to_string(),
                    seed: 22,
                    inputs: vec![],
                    steps: None, role_inputs: vec![],
                }),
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
fn p0_2_recursive_mock_provenance_and_tier_audit() {
    // Direct path helper coverage (including case-insensitivity and Windows backslashes)
    assert!(is_mock_asset_path("mock/clip.mp4"));
    assert!(is_mock_asset_path("assets/MOCK/bridge.mp4"));
    assert!(is_mock_asset_path(r"repairs\r1\mock\bridge.mp4"));
    assert!(is_mock_asset_path("takes/s1_mock_take.mp4"));
    assert!(is_mock_asset_path("repairs/r1/mock_bridge_01.mp4"));
    assert!(!is_mock_asset_path("takes/s1_real_take.mp4"));
    assert!(!is_mock_asset_path("repairs/r1/bridge_01.mp4"));

    let mut project = base_project();
    project.chapter.shot_ids.push("s3".to_string());
    project.shots.push(Shot {
        id: "s3".to_string(),
        title: "샷 3".to_string(),
        direction: "Hero close-up".to_string(),
        duration_frames: 72,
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
    });

    // 1. Mock base -> repaired child -> repaired grandchild (clean IDs/engines on children)
    project
        .append_take(Take {
            id: "t3_mock_base".to_string(),
            shot_id: "s3".to_string(),
            origin: TakeOrigin::Generated,
            video: fref("takes/t3_mock_base.mp4", "sha_t3_mock_base"),
            in_frame: 0,
            frame_count: 72,
            parent_take_id: None,
            repair_id: None,
            recipe: Some(Recipe {
                engine: "mock_synthetic".to_string(),
                workflow_sha: "wf_mock".to_string(),
                prompt: "draft".to_string(),
                seed: 1,
                inputs: vec![],
                steps: None, role_inputs: vec![],
            }),
            quality_tier: Some(QualityTier::Highlight),
            first_frame_sha256: None,
        })
        .expect("append mock base");
    project
        .append_take(Take {
            id: "t3_rep_child".to_string(),
            shot_id: "s3".to_string(),
            origin: TakeOrigin::Repaired,
            video: fref("takes/t3_rep_child.mp4", "sha_t3_rep_child"),
            in_frame: 0,
            frame_count: 72,
            parent_take_id: Some("t3_mock_base".to_string()),
            repair_id: None,
            recipe: Some(Recipe {
                engine: "h3".to_string(),
                workflow_sha: "wf_real_splice".to_string(),
                prompt: "fix hand".to_string(),
                seed: 2,
                inputs: vec![fref("repairs/r1/real_bridge.mp4", "sha_real_bridge")],
                steps: None, role_inputs: vec![],
            }),
            quality_tier: Some(QualityTier::Highlight),
            first_frame_sha256: None,
        })
        .expect("append repaired child");
    project
        .append_take(Take {
            id: "t3_rep_grandchild".to_string(),
            shot_id: "s3".to_string(),
            origin: TakeOrigin::Repaired,
            video: fref("takes/t3_rep_grandchild.mp4", "sha_t3_rep_grand"),
            in_frame: 0,
            frame_count: 72,
            parent_take_id: Some("t3_rep_child".to_string()),
            repair_id: None,
            recipe: Some(Recipe {
                engine: "h3".to_string(),
                workflow_sha: "wf_real_splice_2".to_string(),
                prompt: "polish face".to_string(),
                seed: 3,
                inputs: vec![fref("repairs/r2/real_bridge_2.mp4", "sha_real_bridge_2")],
                steps: None, role_inputs: vec![],
            }),
            quality_tier: Some(QualityTier::Highlight),
            first_frame_sha256: None,
        })
        .expect("append repaired grandchild");

    assert!(project.is_take_mock_or_derived("t3_mock_base"));
    assert!(project.is_take_mock_or_derived("t3_rep_child"));
    assert!(project.is_take_mock_or_derived("t3_rep_grandchild"));

    // Selecting the grandchild on s3 MUST still classify as MockOnly (NOT ready / NOT "충족")!
    project.shot_mut("s3").unwrap().selected_take_id = Some("t3_rep_grandchild".to_string());

    // 2. Real base + mock bridge in recipe.inputs -> MUST be true and MockOnly!
    project
        .append_take(Take {
            id: "t2_rep_mock_bridge".to_string(),
            shot_id: "s2".to_string(),
            origin: TakeOrigin::Repaired,
            video: fref("takes/t2_rep_mock_bridge.mp4", "sha_t2_rmb"),
            in_frame: 0,
            frame_count: 48,
            parent_take_id: Some("t2_real".to_string()),
            repair_id: None,
            recipe: Some(Recipe {
                engine: "h3".to_string(),
                workflow_sha: "wf_real_splice".to_string(),
                prompt: "fix sky".to_string(),
                seed: 9,
                inputs: vec![
                    fref("takes/t2_real.mp4", "sha_t2_real"),
                    fref("repairs/r2/mock_bridge_01.mp4", "sha_mock_bridge"),
                ],
                steps: None, role_inputs: vec![],
            }),
            quality_tier: Some(QualityTier::Standard),
            first_frame_sha256: None,
        })
        .expect("append mock-bridge repaired take");
    assert!(project.is_take_mock_or_derived("t2_rep_mock_bridge"));
    project.shot_mut("s2").unwrap().selected_take_id = Some("t2_rep_mock_bridge".to_string());

    // 3. Real base + real bridge -> MUST be false and MeetsTarget!
    project
        .append_take(Take {
            id: "t1_rep_real".to_string(),
            shot_id: "s1".to_string(),
            origin: TakeOrigin::Repaired,
            video: fref("takes/t1_rep_real.mp4", "sha_t1_rr"),
            in_frame: 0,
            frame_count: 72,
            parent_take_id: Some("t1_real".to_string()),
            repair_id: None,
            recipe: Some(Recipe {
                engine: "h3".to_string(),
                workflow_sha: "wf_real_splice".to_string(),
                prompt: "fix robe".to_string(),
                seed: 10,
                inputs: vec![
                    fref("takes/t1_real.mp4", "sha_t1_real"),
                    fref("repairs/r1/real_bridge.mp4", "sha_real_bridge"),
                ],
                steps: None, role_inputs: vec![],
            }),
            quality_tier: Some(QualityTier::Standard),
            first_frame_sha256: None,
        })
        .expect("append real repaired take");
    assert!(!project.is_take_mock_or_derived("t1_real"));
    assert!(!project.is_take_mock_or_derived("t1_rep_real"));
    project.shot_mut("s1").unwrap().selected_take_id = Some("t1_rep_real".to_string());

    // 4. Cycle guard must terminate cleanly without stack overflow
    project
        .append_take(Take {
            id: "cyc_a".to_string(),
            shot_id: "s1".to_string(),
            origin: TakeOrigin::Repaired,
            video: fref("takes/cyc_a.mp4", "sha_ca"),
            in_frame: 0,
            frame_count: 72,
            parent_take_id: Some("cyc_b".to_string()),
            repair_id: None,
            recipe: None,
            quality_tier: Some(QualityTier::Standard),
            first_frame_sha256: None,
        })
        .expect("append cyc_a");
    project
        .append_take(Take {
            id: "cyc_b".to_string(),
            shot_id: "s1".to_string(),
            origin: TakeOrigin::Repaired,
            video: fref("takes/cyc_b.mp4", "sha_cb"),
            in_frame: 0,
            frame_count: 72,
            parent_take_id: Some("cyc_a".to_string()),
            repair_id: None,
            recipe: None,
            quality_tier: Some(QualityTier::Standard),
            first_frame_sha256: None,
        })
        .expect("append cyc_b");
    assert!(!project.is_take_mock_or_derived("cyc_a"));

    // Audit tiers: only s1 is ready; s2 (mock bridge) and s3 (mock ancestor) are MockOnly!
    let audit = audit_project_tiers_with_history(&project, None);
    assert_eq!(audit.ready_shots, 1);
    assert_eq!(audit.per_shot[0].shot_id, "s1");
    assert!(audit.per_shot[0].status.is_ready());
    assert_eq!(audit.per_shot[0].status.badge_ko(), "충족");

    assert_eq!(audit.per_shot[1].shot_id, "s2");
    assert!(matches!(
        audit.per_shot[1].status,
        ShotTierStatus::MockOnly { .. }
    ));
    assert!(!audit.per_shot[1].status.is_ready());
    assert_eq!(audit.per_shot[1].status.badge_ko(), "목업(미충족)");

    assert_eq!(audit.per_shot[2].shot_id, "s3");
    assert!(matches!(
        audit.per_shot[2].status,
        ShotTierStatus::MockOnly { .. }
    ));
    assert!(!audit.per_shot[2].status.is_ready());
}

#[test]
fn p0_3_unassigned_line_ids_detects_orphan_lines() {
    let mut project = base_project();
    assert!(project.unassigned_line_ids().is_empty());

    project.lines.push(Line {
        id: "l_orphan_1".to_string(),
        speaker: "narrator".to_string(),
        text: "배치되지 않은 대사 1".to_string(),
        tts_text: None,
        voice_id: "vc_narrator".to_string(),
        audio: None,
        audio_text_sha256: None,
        subtitle_only: false,
    });
    project.lines.push(Line {
        id: "l_orphan_2".to_string(),
        speaker: "noah".to_string(),
        text: "배치되지 않은 대사 2".to_string(),
        tts_text: None,
        voice_id: "vc_noah".to_string(),
        audio: None,
        audio_text_sha256: None,
        subtitle_only: false,
    });

    assert_eq!(
        project.unassigned_line_ids(),
        vec!["l_orphan_1".to_string(), "l_orphan_2".to_string()]
    );

    // Assign l_orphan_1 to s2 -> only l_orphan_2 remains unassigned
    project.shot_mut("s2").unwrap().lines.push(ShotLineRef {
        line_id: "l_orphan_1".to_string(),
        offset_frames: 0,
    });
    assert_eq!(project.unassigned_line_ids(), vec!["l_orphan_2".to_string()]);
}

#[test]
fn p1_1_legacy_audio_text_sha256_none_is_indeterminate_then_needs_refresh_after_edit() {
    let dir = temp_dir("p1_1_legacy_line");
    let l1_wav = write_asset(&dir, "audio/l1.wav", b"RIFF_LEGACY_L1");
    let t1_mp4 = write_asset(&dir, "takes/t1.mp4", b"MP4_LEGACY_T1");
    let t2_mp4 = write_asset(&dir, "takes/t2.mp4", b"MP4_LEGACY_T2");

    let mut project = base_project();
    project.line_mut("l1").unwrap().audio = Some(l1_wav.clone());
    project.line_mut("l1").unwrap().audio_text_sha256 = None; // Legacy line!
    project.takes[0].video = t1_mp4;
    project.takes[0].recipe.as_mut().unwrap().inputs = vec![l1_wav];
    project.takes[1].video = t2_mp4;

    // 1. Before edit: legacy line is indeterminate -> shot s1 MUST be Indeterminate (NOT Fresh!)
    assert!(project.line("l1").unwrap().is_audio_text_indeterminate());
    assert!(!project.line("l1").unwrap().is_audio_stale_for_text());
    assert_eq!(
        project.compute_take_stale_status("t1_real"),
        StaleStatus::Indeterminate
    );
    assert_eq!(
        project.compute_take_stale_status_on_disk("t1_real", &dir),
        StaleStatus::Indeterminate
    );
    assert_eq!(
        project.compute_take_stale_status("t2_real"),
        StaleStatus::Fresh
    );

    for report in [
        project.compute_change_impact(),
        project.compute_change_impact_on_disk(&dir),
    ] {
        assert_eq!(report.indeterminate_shot_count, 1);
        assert_eq!(
            report.shot_statuses.get("s1"),
            Some(&StaleStatus::Indeterminate)
        );
        assert!(
            report.summary_ko.starts_with("판단 불가:"),
            "summary_ko must never falsely report all fresh, got: {}",
            report.summary_ko
        );
        assert_ne!(report.summary_ko, "모두 최신 상태");
    }

    // 2. Also verify an UNASSIGNED legacy line (while all shots are Fresh) prevents "모두 최신 상태"!
    let mut unassigned_proj = base_project();
    let orphan_wav = write_asset(&dir, "audio/orphan.wav", b"RIFF_ORPHAN");
    unassigned_proj.line_mut("l1").unwrap().audio = project.line("l1").unwrap().audio.clone();
    unassigned_proj.takes[0].video = project.takes[0].video.clone();
    unassigned_proj.takes[0].recipe = project.takes[0].recipe.clone();
    unassigned_proj.takes[1].video = project.takes[1].video.clone();
    unassigned_proj.lines.push(Line {
        id: "l_legacy_orphan".to_string(),
        speaker: "narrator".to_string(),
        text: "기존 오디오".to_string(),
        tts_text: None,
        voice_id: "vc_n".to_string(),
        audio: Some(orphan_wav),
        audio_text_sha256: None,
        subtitle_only: false,
    });
    for rep in [
        unassigned_proj.compute_change_impact(),
        unassigned_proj.compute_change_impact_on_disk(&dir),
    ] {
        assert_eq!(rep.indeterminate_shot_count, 0);
        assert!(
            rep.summary_ko.starts_with("판단 불가:"),
            "unassigned legacy line must prevent false all-fresh summary, got: {}",
            rep.summary_ko
        );
    }

    // 3. Call mark_text_edited_from_legacy + mutate text -> immediately NeedsRefresh!
    let prev_text = project.line("l1").unwrap().text.clone();
    {
        let line = project.line_mut("l1").unwrap();
        line.mark_text_edited_from_legacy(&prev_text);
        line.text = "수정된 대사 텍스트".to_string();
    }
    assert!(!project.line("l1").unwrap().is_audio_text_indeterminate());
    assert!(project.line("l1").unwrap().is_audio_stale_for_text());

    for status in [
        project.compute_take_stale_status("t1_real"),
        project.compute_take_stale_status_on_disk("t1_real", &dir),
    ] {
        match status {
            StaleStatus::NeedsRefresh { reasons } => {
                assert!(reasons
                    .iter()
                    .any(|r| r.contains("대사 텍스트 변경으로 음성 갱신 필요")));
            }
            other => panic!("expected NeedsRefresh after legacy text edit, got {other:?}"),
        }
    }

    let impact_after = project.compute_change_impact_on_disk(&dir);
    assert_eq!(impact_after.stale_line_count, 1);
    assert_eq!(impact_after.stale_shot_count, 1);
    assert!(impact_after.summary_ko.starts_with("갱신 필요:"));

    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn p1_5_quality_tier_promote_up_never_wraps_down() {
    assert_eq!(QualityTier::Draft.promote_up(), Some(QualityTier::Standard));
    assert_eq!(
        QualityTier::Standard.promote_up(),
        Some(QualityTier::Highlight)
    );
    assert_eq!(QualityTier::Highlight.promote_up(), None);
}
