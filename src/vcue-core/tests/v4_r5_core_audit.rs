//! R5 external audit Wave 2 verification suite (`vcue-core`):
//! - P0-2: Comprehensive mock provenance blocking in `FinalMaster` (mock voice WAV, mock BGM WAV,
//!         repaired take from mock bridge, repaired take derived from mock parent take) while
//!         `DraftPreview` still succeeds with `has_mock_takes = true` & `has_mock_assets = true`.
//! - P0-3: Unassigned lines blocked in `FinalMaster`, reported in `ChapterExportReport`, and
//!         `assign_line_to_shot` / `unassign_line_from_shot` helpers.
//! - P0-4: `create_gen09_sample_project` refuses to overwrite existing `vcue_project.json`
//!         (preserving bytes + CLI exit 1), and `export_v4_chapter_with_mode` refuses to overwrite
//!         any project-referenced asset or metadata file (including `../` paths).
//! - P1-3: `adopt_repair_candidate` verifies candidate MP4 existence + SHA-256 on disk before
//!         switching `shot.selected_take_id`.

use serde_json::json;
use std::fs;
use std::path::PathBuf;
use std::time::{SystemTime, UNIX_EPOCH};
use vcue_core::v4_sample::{SAMPLE_SHOT1_ID, SAMPLE_SHOT2_ID};
use vcue_core::{
    adopt_repair_candidate, assign_line_to_shot, create_gen09_sample_project,
    create_repair_and_splice_candidate, dispatch, export_v4_chapter, export_v4_chapter_with_mode,
    load_v4_workspace, mark_seam_reviewed, save_v4_workspace_pair, unassign_line_from_shot,
    DispatchOptions, ExportMode,
};
use vcue_model::{
    is_mock_asset_path, sha256_bytes, sha256_file, FileRef, Line, QualityTier, Recipe,
    RepairAfter, Take, TakeOrigin, PROJECT_V4_FILENAME,
};

fn r5_dir(tag: &str) -> PathBuf {
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    let dir = std::env::temp_dir().join(format!(
        "vcue_r5_core_{tag}_{}_{}",
        std::process::id(),
        nanos
    ));
    let _ = fs::remove_dir_all(&dir);
    dir
}

#[test]
fn p0_2_final_master_blocks_mock_voice_bgm_mock_bridge_and_mock_parent() {
    let dir = r5_dir("p0_2_mock_provenance");
    create_gen09_sample_project(&dir).expect("create sample project");
    let (base_project, _) = load_v4_workspace(&dir).expect("load sample workspace");
    let out_mp4 = dir.join("exports/p0_2.mp4");

    // Sanity: clean sample project passes FinalMaster
    let clean_rep = export_v4_chapter(&dir, &base_project, &out_mp4)
        .expect("clean sample project should pass FinalMaster");
    assert!(!clean_rep.has_mock_takes);
    assert!(!clean_rep.has_mock_assets);
    assert!(clean_rep.unassigned_lines.is_empty());

    // (a) Mock voice WAV -> FinalMaster rejects, DraftPreview allows with mock flags
    {
        let mock_voice_rel = "mock/line_god_01.wav";
        let mock_voice_abs = dir.join(mock_voice_rel);
        fs::create_dir_all(mock_voice_abs.parent().unwrap()).expect("mkdir mock/");
        fs::copy(dir.join("audio/line_god_01.wav"), &mock_voice_abs).expect("copy voice wav");
        assert!(is_mock_asset_path(mock_voice_rel));

        let mut proj = base_project.clone();
        let line = proj.line_mut("line_god_01").unwrap();
        line.audio = Some(FileRef {
            path: mock_voice_rel.to_string(),
            sha256: sha256_file(&mock_voice_abs).expect("sha256 mock voice"),
        });

        let err = export_v4_chapter(&dir, &proj, &out_mp4)
            .expect_err("FinalMaster must reject mock voice WAV");
        assert!(err.contains("목업"), "expected mock block error, got: {err}");

        let draft = export_v4_chapter_with_mode(&dir, &proj, &out_mp4, ExportMode::DraftPreview, None)
            .expect("DraftPreview must allow mock voice WAV");
        assert!(draft.has_mock_takes);
        assert!(draft.has_mock_assets);
    }

    // (b) Mock BGM WAV -> FinalMaster rejects, DraftPreview allows with mock flags
    {
        let mock_bgm_rel = "mock/bgm_covenant.wav";
        let mock_bgm_abs = dir.join(mock_bgm_rel);
        fs::create_dir_all(mock_bgm_abs.parent().unwrap()).expect("mkdir mock/");
        fs::copy(dir.join("audio/bgm_covenant.wav"), &mock_bgm_abs).expect("copy bgm wav");
        assert!(is_mock_asset_path(mock_bgm_rel));

        let mut proj = base_project.clone();
        proj.chapter.bgm_regions[0].audio = FileRef {
            path: mock_bgm_rel.to_string(),
            sha256: sha256_file(&mock_bgm_abs).expect("sha256 mock bgm"),
        };

        let err = export_v4_chapter(&dir, &proj, &out_mp4)
            .expect_err("FinalMaster must reject mock BGM WAV");
        assert!(err.contains("목업"), "expected mock block error, got: {err}");

        let draft = export_v4_chapter_with_mode(&dir, &proj, &out_mp4, ExportMode::DraftPreview, None)
            .expect("DraftPreview must allow mock BGM WAV");
        assert!(draft.has_mock_takes);
        assert!(draft.has_mock_assets);
    }

    // (c) Repaired candidate made from a mock bridge -> FinalMaster rejects, DraftPreview allows
    {
        let dir_c = r5_dir("p0_2_mock_bridge");
        create_gen09_sample_project(&dir_c).expect("create sample project");
        let (mut proj, mut hist) = load_v4_workspace(&dir_c).expect("load workspace");

        let mock_bridge_rel = "media/candidates/mock_bridge_good_a.mp4";
        fs::copy(
            dir_c.join("media/candidates/cand_bridge_good_a.mp4"),
            dir_c.join(mock_bridge_rel),
        )
        .expect("copy bridge to mock_bridge path");
        assert!(is_mock_asset_path(mock_bridge_rel));

        let rep = create_repair_and_splice_candidate(
            &dir_c,
            &mut proj,
            &mut hist,
            SAMPLE_SHOT2_ID,
            [36, 60],
            24,
            RepairAfter::KeepAfter { frame: 84 },
            "mock bridge splice test",
            mock_bridge_rel,
            "H3",
            false,
        )
        .expect("splice with mock bridge");
        assert!(rep.seam_passed);

        let cand_take = proj.take(&rep.candidate_take_id).expect("candidate take");
        let recipe = cand_take.recipe.as_ref().expect("candidate recipe");
        assert!(
            recipe.inputs.iter().any(|inp| inp.path == mock_bridge_rel),
            "bridge_video_rel must be recorded in candidate_take.recipe.inputs: {:?}",
            recipe.inputs
        );
        assert!(
            proj.is_take_mock_or_derived(&rep.candidate_take_id),
            "repaired take built from mock bridge must be classified mock/derived"
        );

        mark_seam_reviewed(&dir_c, &proj, &mut hist, &rep.repair_id, &rep.candidate_take_id, false)
            .expect("review before");
        mark_seam_reviewed(&dir_c, &proj, &mut hist, &rep.repair_id, &rep.candidate_take_id, true)
            .expect("review after");
        adopt_repair_candidate(&dir_c, &mut proj, &mut hist, &rep.repair_id, &rep.candidate_take_id, true)
            .expect("adopt mock-bridge candidate");

        let out_c = dir_c.join("exports/mock_bridge_out.mp4");
        let err = export_v4_chapter(&dir_c, &proj, &out_c)
            .expect_err("FinalMaster must reject repaired take from mock bridge");
        assert!(err.contains("목업"), "expected mock block error, got: {err}");

        let draft =
            export_v4_chapter_with_mode(&dir_c, &proj, &out_c, ExportMode::DraftPreview, None)
                .expect("DraftPreview must allow repaired take from mock bridge");
        assert!(draft.has_mock_takes);
        assert!(draft.has_mock_assets);
        let _ = fs::remove_dir_all(&dir_c);
    }

    // (d) Repaired candidate whose parent is a mock take (spliced with real non-mock bridge)
    {
        let dir_d = r5_dir("p0_2_mock_parent");
        create_gen09_sample_project(&dir_d).expect("create sample project");
        let (mut proj, mut hist) = load_v4_workspace(&dir_d).expect("load workspace");

        // Create a mock base take for shot 2 and select it
        let mock_base_rel = "mock/shot2_base.mp4";
        let mock_base_abs = dir_d.join(mock_base_rel);
        fs::create_dir_all(mock_base_abs.parent().unwrap()).expect("mkdir mock/");
        fs::copy(dir_d.join("media/shot2_base.mp4"), &mock_base_abs).expect("copy shot2 video");
        let mock_base_take = Take {
            id: "take_shot2_mock_base".to_string(),
            shot_id: SAMPLE_SHOT2_ID.to_string(),
            origin: TakeOrigin::Generated,
            video: FileRef {
                path: mock_base_rel.to_string(),
                sha256: sha256_file(&mock_base_abs).expect("sha256 mock base"),
            },
            in_frame: 0,
            frame_count: 120,
            parent_take_id: None,
            repair_id: None,
            recipe: Some(Recipe {
                engine: "mock_video".to_string(),
                workflow_sha: "wf_mock_base".to_string(),
                prompt: "mock base".to_string(),
                seed: 1,
                inputs: Vec::new(),
                steps: None, role_inputs: Vec::new(),
            }),
            quality_tier: Some(QualityTier::Draft),
            first_frame_sha256: None,
        };
        proj.append_take(mock_base_take).expect("append mock base");
        proj.shot_mut(SAMPLE_SHOT2_ID).unwrap().selected_take_id =
            Some("take_shot2_mock_base".to_string());
        save_v4_workspace_pair(&dir_d, &proj, &hist).expect("save with mock base");

        // Splice using a NON-mock bridge and NON-mock engine ("H3")
        let rep = create_repair_and_splice_candidate(
            &dir_d,
            &mut proj,
            &mut hist,
            SAMPLE_SHOT2_ID,
            [36, 60],
            24,
            RepairAfter::KeepAfter { frame: 84 },
            "repair over mock parent",
            "media/candidates/cand_bridge_good_a.mp4",
            "H3",
            false,
        )
        .expect("splice over mock parent");
        assert!(rep.seam_passed);
        assert!(
            proj.is_take_mock_or_derived(&rep.candidate_take_id),
            "repaired take derived from mock parent must be classified mock/derived"
        );

        mark_seam_reviewed(&dir_d, &proj, &mut hist, &rep.repair_id, &rep.candidate_take_id, false)
            .expect("review before");
        mark_seam_reviewed(&dir_d, &proj, &mut hist, &rep.repair_id, &rep.candidate_take_id, true)
            .expect("review after");
        adopt_repair_candidate(&dir_d, &mut proj, &mut hist, &rep.repair_id, &rep.candidate_take_id, true)
            .expect("adopt mock-parent derived candidate");

        let out_d = dir_d.join("exports/mock_parent_out.mp4");
        let err = export_v4_chapter(&dir_d, &proj, &out_d)
            .expect_err("FinalMaster must reject take derived from mock parent");
        assert!(err.contains("목업"), "expected mock block error, got: {err}");

        let draft =
            export_v4_chapter_with_mode(&dir_d, &proj, &out_d, ExportMode::DraftPreview, None)
                .expect("DraftPreview must allow take derived from mock parent");
        assert!(draft.has_mock_takes);
        assert!(draft.has_mock_assets);
        let _ = fs::remove_dir_all(&dir_d);
    }

    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn p0_3_unassigned_lines_blocked_in_final_master_and_assignment_helpers_work() {
    let dir = r5_dir("p0_3_unassigned_lines");
    create_gen09_sample_project(&dir).expect("create sample project");
    let (mut proj, _) = load_v4_workspace(&dir).expect("load workspace");
    let out_mp4 = dir.join("exports/p0_3.mp4");

    // Copy real (non-mock) voice WAV for a new line that is NOT yet assigned to any shot
    let extra_voice_rel = "audio/line_narr_02.wav";
    let extra_voice_abs = dir.join(extra_voice_rel);
    fs::copy(dir.join("audio/line_god_01.wav"), &extra_voice_abs).expect("copy extra voice wav");
    let extra_text = "셈과 야벳이 겉옷을 메고 뒷걸음쳐 들어가니라";
    proj.lines.push(Line {
        id: "line_narr_02".to_string(),
        speaker: "해설".to_string(),
        text: extra_text.to_string(),
        tts_text: None,
        voice_id: "voice_narrator".to_string(),
        audio: Some(FileRef {
            path: extra_voice_rel.to_string(),
            sha256: sha256_file(&extra_voice_abs).expect("sha256 extra voice"),
        }),
        audio_text_sha256: Some(sha256_bytes(extra_text.as_bytes())),
        subtitle_only: false,
    });

    assert_eq!(proj.unassigned_line_ids(), vec!["line_narr_02"]);

    // FinalMaster MUST block when unassigned lines exist
    let err = export_v4_chapter(&dir, &proj, &out_mp4)
        .expect_err("FinalMaster must reject unassigned lines");
    assert!(
        err.contains("배정되지 않은 대사") && err.contains("line_narr_02"),
        "expected unassigned line block message, got: {err}"
    );
    assert!(!out_mp4.exists(), "blocked export must not create out_mp4");

    // DraftPreview allows export and honestly reports unassigned_lines
    let draft = export_v4_chapter_with_mode(&dir, &proj, &out_mp4, ExportMode::DraftPreview, None)
        .expect("DraftPreview must allow unassigned lines");
    assert_eq!(draft.unassigned_lines, vec!["line_narr_02"]);
    assert_eq!(draft.voice_count, 1);

    // Helper error checks
    assert!(assign_line_to_shot(&mut proj, "no_such_shot", "line_narr_02", 0).is_err());
    assert!(assign_line_to_shot(&mut proj, SAMPLE_SHOT2_ID, "no_such_line", 0).is_err());
    assert!(unassign_line_from_shot(&mut proj, "no_such_shot", "line_narr_02").is_err());

    // Assign idempotently
    assert_eq!(
        assign_line_to_shot(&mut proj, SAMPLE_SHOT2_ID, "line_narr_02", 12)
            .expect("assign line to shot 2"),
        true
    );
    assert_eq!(
        assign_line_to_shot(&mut proj, SAMPLE_SHOT2_ID, "line_narr_02", 12)
            .expect("idempotent re-assign"),
        false
    );
    assert!(proj.unassigned_line_ids().is_empty());

    // Now FinalMaster succeeds with both voices mixed
    let final_rep = export_v4_chapter(&dir, &proj, &out_mp4)
        .expect("FinalMaster must succeed once all lines are assigned");
    assert!(final_rep.verified_ok);
    assert!(final_rep.unassigned_lines.is_empty());
    assert_eq!(final_rep.voice_count, 2);

    // Unassign cleanly removes line and re-triggers FinalMaster block
    assert_eq!(
        unassign_line_from_shot(&mut proj, SAMPLE_SHOT2_ID, "line_narr_02")
            .expect("unassign line"),
        true
    );
    assert_eq!(
        unassign_line_from_shot(&mut proj, SAMPLE_SHOT2_ID, "line_narr_02")
            .expect("idempotent unassign"),
        false
    );
    assert_eq!(proj.unassigned_line_ids(), vec!["line_narr_02"]);
    assert!(export_v4_chapter(&dir, &proj, &out_mp4).is_err());

    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn p0_4_refuses_overwrite_existing_project_and_protected_project_assets() {
    let dir = r5_dir("p0_4_overwrite_guards");
    create_gen09_sample_project(&dir).expect("create initial sample project");

    // Mutate title and save so we can prove byte-for-byte preservation
    let (mut proj, hist) = load_v4_workspace(&dir).expect("load workspace");
    proj.chapter.title = "사용자 커스텀 제목 (덮어쓰기 금지)".to_string();
    save_v4_workspace_pair(&dir, &proj, &hist).expect("save custom title");

    let proj_path = dir.join(PROJECT_V4_FILENAME);
    let orig_proj_bytes = fs::read(&proj_path).expect("read vcue_project.json");

    // (a) Direct API call to create_gen09_sample_project on existing project dir MUST fail
    let err = create_gen09_sample_project(&dir)
        .expect_err("create_gen09_sample_project must refuse to overwrite existing project");
    assert!(
        err.contains("refusing to overwrite existing") && err.contains(PROJECT_V4_FILENAME),
        "unexpected error: {err}"
    );
    assert_eq!(
        fs::read(&proj_path).expect("re-read vcue_project.json"),
        orig_proj_bytes,
        "vcue_project.json must remain byte-for-byte intact"
    );

    // CLI `init-sample` MUST also exit with code 1 and leave vcue_project.json untouched
    let outcome = dispatch(
        "init-sample",
        &json!({ "out": dir.to_string_lossy() }),
        &DispatchOptions {
            root: Some(dir.clone()),
            json: true,
            dry_run: false,
        },
    );
    assert_eq!(outcome.exit_code, 1, "CLI init-sample must fail with exit code 1");
    assert_eq!(
        fs::read(&proj_path).expect("re-read vcue_project.json after CLI"),
        orig_proj_bytes,
        "CLI init-sample failure must leave vcue_project.json byte-for-byte intact"
    );

    // (b) Export targeting project-referenced assets (direct, via `..`, metadata, audio) MUST fail
    let shot1_abs = dir.join("media/shot1_base.mp4");
    let shot1_orig_bytes = fs::read(&shot1_abs).expect("read shot1_base.mp4");
    let voice_abs = dir.join("audio/line_god_01.wav");
    let voice_orig_bytes = fs::read(&voice_abs).expect("read line_god_01.wav");

    // Direct path to media/shot1_base.mp4 (both FinalMaster and DraftPreview)
    for mode in [ExportMode::FinalMaster, ExportMode::DraftPreview] {
        let err = export_v4_chapter_with_mode(&dir, &proj, &shot1_abs, mode, None)
            .expect_err("export targeting media/shot1_base.mp4 must fail");
        assert!(
            err.contains("refusing to export over project-referenced asset file"),
            "unexpected error for {mode:?}: {err}"
        );
    }
    assert_eq!(
        fs::read(&shot1_abs).expect("re-read shot1_base.mp4"),
        shot1_orig_bytes,
        "shot1_base.mp4 must remain byte-for-byte intact"
    );

    // Normalized `..` path where `exports/` does NOT exist yet
    let dotdot_target = dir.join("exports").join("..").join("media").join("shot1_base.mp4");
    let err_dotdot = export_v4_chapter(&dir, &proj, &dotdot_target)
        .expect_err("export targeting exports/../media/shot1_base.mp4 must fail");
    assert!(
        err_dotdot.contains("refusing to export over project-referenced asset file"),
        "unexpected dotdot error: {err_dotdot}"
    );
    assert_eq!(
        fs::read(&shot1_abs).expect("re-read shot1_base.mp4 after dotdot"),
        shot1_orig_bytes,
        "shot1_base.mp4 must remain byte-for-byte intact after .. attempt"
    );

    // Metadata and audio files are also protected
    assert!(export_v4_chapter(&dir, &proj, &proj_path).is_err());
    assert_eq!(fs::read(&proj_path).unwrap(), orig_proj_bytes);
    assert!(export_v4_chapter(&dir, &proj, &voice_abs).is_err());
    assert_eq!(fs::read(&voice_abs).unwrap(), voice_orig_bytes);

    // Normal export path outside protected assets still succeeds
    let safe_out = dir.join("exports/chapter_safe.mp4");
    let rep = export_v4_chapter(&dir, &proj, &safe_out).expect("safe export path must succeed");
    assert!(rep.verified_ok);
    assert!(safe_out.is_file());
    assert_eq!(fs::read(&shot1_abs).unwrap(), shot1_orig_bytes);

    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn p1_3_adopt_repair_candidate_verifies_candidate_mp4_sha256_on_disk() {
    let dir = r5_dir("p1_3_adopt_sha256");
    create_gen09_sample_project(&dir).expect("create sample project");
    let (mut proj, mut hist) = load_v4_workspace(&dir).expect("load workspace");

    let rep = create_repair_and_splice_candidate(
        &dir,
        &mut proj,
        &mut hist,
        SAMPLE_SHOT2_ID,
        [36, 60],
        24,
        RepairAfter::KeepAfter { frame: 84 },
        "p1-3 integrity verify",
        "media/candidates/cand_bridge_good_a.mp4",
        "H3",
        false,
    )
    .expect("create repair candidate");
    assert!(rep.seam_passed);

    // Review both seams so can_adopt_take passes; only disk integrity will block adoption
    mark_seam_reviewed(&dir, &proj, &mut hist, &rep.repair_id, &rep.candidate_take_id, false)
        .expect("review before seam");
    mark_seam_reviewed(&dir, &proj, &mut hist, &rep.repair_id, &rep.candidate_take_id, true)
        .expect("review after seam");

    let cand_rel = proj
        .take(&rep.candidate_take_id)
        .expect("candidate take")
        .video
        .path
        .clone();
    let cand_abs = dir.join(&cand_rel);
    let orig_bytes = fs::read(&cand_abs).expect("read candidate mp4");
    let undo_len_before = hist.undo_stack.len();

    // (a) Tamper candidate MP4 on disk -> adopt MUST fail with SHA-256 mismatch error
    let mut tampered = orig_bytes.clone();
    tampered[0] ^= 0xFF;
    fs::write(&cand_abs, &tampered).expect("write tampered candidate mp4");

    let err_tamper = adopt_repair_candidate(
        &dir,
        &mut proj,
        &mut hist,
        &rep.repair_id,
        &rep.candidate_take_id,
        true,
    )
    .expect_err("tampered candidate MP4 must fail adoption");
    assert!(
        err_tamper.contains("SHA-256") && err_tamper.contains("변조되었거나 누락"),
        "expected SHA-256 tamper error, got: {err_tamper}"
    );
    assert_eq!(
        proj.shot(SAMPLE_SHOT2_ID).unwrap().selected_take_id.as_deref(),
        Some("take_shot2_base"),
        "failed adoption must not switch selected_take_id"
    );
    assert_eq!(
        hist.undo_stack.len(),
        undo_len_before,
        "failed adoption must not push undo snapshot"
    );

    // (b) Missing candidate MP4 on disk -> adopt MUST fail with SHA-256 mismatch error
    fs::remove_file(&cand_abs).expect("remove candidate mp4");
    let err_missing = adopt_repair_candidate(
        &dir,
        &mut proj,
        &mut hist,
        &rep.repair_id,
        &rep.candidate_take_id,
        true,
    )
    .expect_err("missing candidate MP4 must fail adoption");
    assert!(
        err_missing.contains("SHA-256") && err_missing.contains("변조되었거나 누락"),
        "expected SHA-256 missing error, got: {err_missing}"
    );
    assert_eq!(
        proj.shot(SAMPLE_SHOT2_ID).unwrap().selected_take_id.as_deref(),
        Some("take_shot2_base")
    );

    // (c) Restore exact original candidate bytes -> adopt SUCCEEDS
    fs::write(&cand_abs, &orig_bytes).expect("restore candidate mp4");
    adopt_repair_candidate(
        &dir,
        &mut proj,
        &mut hist,
        &rep.repair_id,
        &rep.candidate_take_id,
        true,
    )
    .expect("restored candidate MP4 must adopt cleanly");
    assert_eq!(
        proj.shot(SAMPLE_SHOT2_ID).unwrap().selected_take_id.as_deref(),
        Some(rep.candidate_take_id.as_str())
    );
    assert_eq!(
        proj.shot(SAMPLE_SHOT2_ID).unwrap().approved_take_id.as_deref(),
        Some(rep.candidate_take_id.as_str())
    );

    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn p0_2_mock_bridge_with_mock_engine_preserves_provenance() {
    let dir = r5_dir("p0_2_mock_engine");
    create_gen09_sample_project(&dir).expect("create sample project");
    let (mut proj, mut hist) = load_v4_workspace(&dir).expect("load workspace");

    // Non-mock bridge path, but engine contains "mock"
    let rep = create_repair_and_splice_candidate(
        &dir,
        &mut proj,
        &mut hist,
        SAMPLE_SHOT1_ID,
        [24, 48],
        12,
        RepairAfter::KeepAfter { frame: 72 },
        "mock engine splice",
        "media/candidates/cand_bridge_good_a.mp4",
        "mock_h3_bridge",
        true,
    )
    .expect("splice with mock engine");

    assert!(
        proj.is_take_mock_or_derived(&rep.candidate_take_id),
        "repaired take with mock engine must be classified mock/derived"
    );

    let _ = fs::remove_dir_all(&dir);
}
