//! Focused tests for Pri-Director-Critique requirements:
//! - V6: Character sheet `face` slot (serde backward compat, `import-v4` `master.png` auto-load,
//!   face-first ordering in `collect_shot_recipe_inputs`)
//! - V2: Shot first-frame candidates, selection, human approval gate, text-only `no_first_frame`
//!   mode, `ShotKeyframe` attachment, final/standard/highlight video blocking, and stale video
//!   invalidation on first-frame change
//! - Section 4: `import-plan` honest rejection of unrecognized Markdown documents

use serde_json::json;
use std::fs;
use std::path::{Path, PathBuf};
use vcue_core::{
    approve_shot_first_frame, attach_shot_first_frame, collect_shot_recipe_inputs,
    collect_shot_recipe_inputs_for_tier, create_project_from_markdown_plan, dispatch,
    import_director_to_v4, load_v4_workspace, parse_markdown_chapter_plan, run_stage,
    save_v4_workspace_pair, select_shot_first_frame, set_shot_no_first_frame, undo_v4,
    validate_shot_ready_for_final_video, DispatchOptions, StageRunRequest,
};
use vcue_job::{ModelBackendKind, ModelCatalog, ModelStage, MODELS_V1_FILENAME};
use vcue_model::{
    Chapter, FileRef, FourViews, Line, ProjectHistoryV4, ProjectV4, QualityTier, Sheet, Shot,
    ShotLineRef, StaleStatus, SCHEMA_PROJECT_V4,
};
use vcue_splice::{synthesize_keyframe_png, SynthTierStyle};

fn scratch(name: &str) -> PathBuf {
    let base = std::env::var_os("TMPDIR")
        .map(PathBuf::from)
        .unwrap_or_else(std::env::temp_dir);
    let dir = base.join("vcue_v2_v6_tests").join(name);
    if dir.exists() {
        let _ = fs::remove_dir_all(&dir);
    }
    fs::create_dir_all(&dir).expect("create test scratch dir");
    dir
}

fn write_png(path: &Path, seed: u64) {
    if let Some(p) = path.parent() {
        fs::create_dir_all(p).expect("create png parent");
    }
    synthesize_keyframe_png(path, 64, 64, seed, SynthTierStyle::Standard).expect("write png");
}

fn build_workspace(dir: &Path) -> (ProjectV4, ProjectHistoryV4) {
    let face_abs = dir.join("sheets/noah_face.png");
    let front_abs = dir.join("sheets/noah_front.png");
    let left_abs = dir.join("sheets/noah_left.png");
    let audio_abs = dir.join("audio/line_01.wav");
    write_png(&face_abs, 1);
    write_png(&front_abs, 2);
    write_png(&left_abs, 3);
    fs::create_dir_all(audio_abs.parent().unwrap()).unwrap();
    fs::write(&audio_abs, b"RIFF0000WAVEfmt ").unwrap();

    let face_ref = FileRef::from_file(&face_abs, "sheets/noah_face.png").unwrap();
    let front_ref = FileRef::from_file(&front_abs, "sheets/noah_front.png").unwrap();
    let left_ref = FileRef::from_file(&left_abs, "sheets/noah_left.png").unwrap();
    let audio_ref = FileRef::from_file(&audio_abs, "audio/line_01.wav").unwrap();

    let project = ProjectV4 {
        schema: SCHEMA_PROJECT_V4.to_string(),
        chapter: Chapter {
            schema: "vcue.chapter/v4".to_string(),
            id: "ch_v2v6".to_string(),
            title: "V2 V6 Test".to_string(),
            fps: 24,
            width: 320,
            height: 180,
            shot_ids: vec!["shot_01".to_string()],
            bgm_regions: Vec::new(),
            bgm_candidates: Vec::new(),
            selected_bgm_candidate_id: None,
            script: Vec::new(),
            bgm_mix: None,
            bgm_dips: Vec::new(),
        },
        lines: vec![Line {
            id: "line_01".to_string(),
            speaker: "노아".to_string(),
            text: "무지개를 보아라".to_string(),
            tts_text: None,
            voice_id: "voice_noah".to_string(),
            audio: Some(audio_ref),
            audio_text_sha256: Some(vcue_model::sha256_bytes("무지개를 보아라".as_bytes())),
            subtitle_only: false,
        }],
        shots: vec![Shot {
            id: "shot_01".to_string(),
            title: "무지개 샷".to_string(),
            direction: "구름 뒤 무지개".to_string(),
            duration_frames: 24,
            lines: vec![ShotLineRef {
                line_id: "line_01".to_string(),
                offset_frames: 0,
            }],
            sheet_ids: vec!["sheet_noah".to_string()],
            selected_take_id: None,
            approved_take_id: None,
            quality_tier: QualityTier::Standard,
            blocking: None,
            first_frames: Vec::new(),
            selected_first_frame_id: None,
            approved_first_frame_id: None,
            no_first_frame: false,
            part_label: None, act_label: None,
        }],
        takes: Vec::new(),
        repairs: Vec::new(),
        sheets: vec![Sheet {
            id: "sheet_noah".to_string(),
            character_id: "chr_era1_noah".to_string(),
            age: "young33".to_string(),
            display_name: None,
            age_label: None,
            outfit: "거친 생삼베".to_string(),
            views: FourViews {
                face: Some(face_ref),
                front: Some(front_ref),
                left: Some(left_ref),
                right: None,
                back: None,
            },
            forbid: vec!["현대 의복".to_string()],
            locked: false,
        }],
        sets: Vec::new(),
    };
    let history = ProjectHistoryV4::new();
    save_v4_workspace_pair(dir, &project, &history).expect("save workspace");
    ModelCatalog::default_pre_gpu()
        .save_atomic(dir.join(MODELS_V1_FILENAME))
        .expect("save models");
    (project, history)
}

#[test]
fn v6_four_views_face_serde_backward_compat_and_helpers() {
    // Legacy JSON without `face` on FourViews or V2 fields on Shot must deserialize cleanly.
    let legacy_json = json!({
        "schema": "vcue.project/v4",
        "chapter": {
            "schema": "vcue.chapter/v4",
            "id": "ch_legacy",
            "title": "Legacy",
            "fps": 24,
            "width": 1280,
            "height": 720,
            "shot_ids": ["s1"]
        },
        "shots": [{
            "id": "s1",
            "title": "Shot 1",
            "direction": "Wide",
            "duration_frames": 48,
            "sheet_ids": ["sh1"]
        }],
        "sheets": [{
            "id": "sh1",
            "character_id": "noah",
            "age": "33",
            "outfit": "hemp",
            "views": {
                "front": { "path": "sheets/f.png", "sha256": "aaa" }
            }
        }]
    });
    let mut proj: ProjectV4 = serde_json::from_value(legacy_json).expect("deserialize legacy v4");
    assert!(proj.validate().is_ok());
    assert!(proj.sheets[0].views.face.is_none());
    assert_eq!(proj.sheets[0].views.turnaround_count(), 1);
    assert!(proj.shots[0].first_frames.is_empty());
    assert!(!proj.shots[0].no_first_frame);

    // Setting `face` via helper works, appears first in iter_named, and round-trips via serde.
    assert!(FourViews::is_valid_angle("face"));
    assert!(!FourViews::is_valid_angle("top"));
    proj.sheets[0]
        .views
        .set_view(
            "face",
            Some(FileRef {
                path: "sheets/face.png".to_string(),
                sha256: "fff".to_string(),
            }),
        )
        .expect("set face view");
    assert_eq!(
        proj.sheets[0].views.view("face").map(|f| f.path.as_str()),
        Some("sheets/face.png")
    );
    let named: Vec<&str> = proj.sheets[0]
        .views
        .iter_named()
        .map(|(k, _)| k)
        .collect();
    assert_eq!(named, vec!["face", "front"]);
    assert_eq!(proj.sheets[0].views.turnaround_count(), 1);

    let round_json = serde_json::to_string(&proj).expect("serialize");
    let round: ProjectV4 = serde_json::from_str(&round_json).expect("deserialize roundtrip");
    assert_eq!(round.sheets[0].views.face, proj.sheets[0].views.face);
}

#[test]
fn v6_import_v4_uses_explicit_face_path_only_and_reports_missing_faces() {
    let dir = scratch("v6_import_explicit_face");
    let director_root = dir.join("director");
    let ep_dir = director_root.join("episodes/gen_99");
    fs::create_dir_all(ep_dir.join("scenes")).unwrap();
    fs::create_dir_all(ep_dir.join("shots")).unwrap();

    // Place a valid explicit face image for Noah, AND a decoy master.png for Shem
    // (Shem has NO face_path field, so import-v4 MUST NOT guess library/characters/.../master.png!)
    let explicit_noah_face = director_root.join("assets/noah_face_explicit.png");
    write_png(&explicit_noah_face, 42);
    let expected_sha = vcue_model::sha256_file(&explicit_noah_face).unwrap();

    let decoy_shem_master = director_root
        .join("library/characters/chr_era1_shem/visual/ages/adult/master.png");
    write_png(&decoy_shem_master, 99);

    fs::write(
        ep_dir.join("story.json"),
        serde_json::to_string_pretty(&json!({
            "id": "gen_99",
            "book": "Genesis",
            "chapter": 99,
            "title_ko": "테스트 챕터",
            "era_ko": "Era 1",
            "canon": { "ko": "원문", "en": "Text" },
            "acts": [{ "scenes": ["sc1"] }]
        }))
        .unwrap(),
    )
    .unwrap();
    fs::write(
        ep_dir.join("scenes/sc1.json"),
        serde_json::to_string_pretty(&json!({
            "id": "sc1",
            "title_ko": "씬 1",
            "people": [
                {
                    "character_id": "chr_era1_noah",
                    "stage_id": "young33",
                    "costume_state": "거친 생삼베",
                    "face_path": "assets/noah_face_explicit.png"
                },
                {
                    "character_id": "chr_era1_shem",
                    "stage_id": "adult",
                    "costume_state": "거친 생삼베"
                },
                {
                    "character_id": "chr_era1_ham",
                    "stage_id": "adult",
                    "costume_state": "거친 생삼베",
                    "face_path": "assets/does_not_exist.png"
                }
            ],
            "shots": ["sh1"]
        }))
        .unwrap(),
    )
    .unwrap();
    fs::write(
        ep_dir.join("shots/sh1.json"),
        serde_json::to_string_pretty(&json!({
            "id": "sh1",
            "scene": "sc1",
            "frames": 48,
            "people": [
                { "character_id": "chr_era1_noah", "stage_id": "young33" },
                { "character_id": "chr_era1_shem", "stage_id": "adult" },
                { "character_id": "chr_era1_ham", "stage_id": "adult" }
            ],
            "action_ko": "제단 앞 노아와 아들들"
        }))
        .unwrap(),
    )
    .unwrap();

    let out_dir = dir.join("out_ws");
    let rep = import_director_to_v4(&director_root, "gen_99", &out_dir).expect("import-v4");
    assert_eq!(rep.sheets_count, 3);
    assert_eq!(
        rep.missing_face_sheets,
        vec!["sheet_ham_adult".to_string(), "sheet_shem_adult".to_string()],
        "missing_face_sheets must list sheets without valid explicit face_path (no directory guessing)"
    );

    let (proj, _) = load_v4_workspace(&out_dir).expect("reload imported project");
    let noah_sheet = proj.sheet("sheet_noah_young33").expect("noah sheet");
    let face = noah_sheet
        .views
        .face
        .as_ref()
        .expect("explicit face_path must populate sheet.views.face");
    assert!(!Path::new(&face.path).is_absolute());
    assert!(out_dir.join(&face.path).is_file());
    assert_eq!(face.sha256, expected_sha);

    assert!(
        proj.sheet("sheet_shem_adult").unwrap().views.face.is_none(),
        "import-v4 must NEVER guess library/characters/.../master.png"
    );
    assert!(
        proj.sheet("sheet_ham_adult").unwrap().views.face.is_none(),
        "non-existent face_path must leave views.face = None"
    );

    // Verify CLI import-v4 reports missing_face_sheets in both JSON and human-readable text
    let cli_out = dir.join("out_cli");
    let cli = dispatch(
        "import-v4",
        &json!({
            "director_root": director_root.display().to_string(),
            "episode": "gen_99",
            "out": cli_out.display().to_string(),
        }),
        &DispatchOptions {
            json: true,
            dry_run: false,
            root: None,
        },
    );
    assert!(cli.ok, "cli import-v4 failed: {}", cli.human_text);
    assert!(
        cli.human_text.contains("Sheets missing face (얼굴 없는 시트):"),
        "expected missing face report in CLI text: {}",
        cli.human_text
    );
    assert!(cli.human_text.contains("sheet_shem_adult"));
    assert_eq!(
        cli.data["missing_face_sheets"],
        json!(["sheet_ham_adult", "sheet_shem_adult"])
    );
}

#[test]
fn v2_v6_first_frame_lifecycle_input_order_gate_and_stale_invalidation() {
    let dir = scratch("v2_v6_lifecycle");
    let (project, _) = build_workspace(&dir);

    // 1. Before approval: Standard/Highlight video MUST be blocked; Draft succeeds with warning
    assert!(validate_shot_ready_for_final_video(project.shot("shot_01").unwrap()).is_err());
    let blocked_std = run_stage(
        &dir,
        &StageRunRequest {
            stage: ModelStage::VideoShot,
            tier_override: Some(QualityTier::Standard),
            shot_id: Some("shot_01".to_string()),
            backend_override: Some(ModelBackendKind::MockSynthetic),
            max_items: Some(1),
        },
    )
    .expect_err("Standard VideoShot must fail without approved first frame");
    assert!(blocked_std.contains("first frame"));

    let draft_rep = run_stage(
        &dir,
        &StageRunRequest {
            stage: ModelStage::VideoShot,
            tier_override: Some(QualityTier::Draft),
            shot_id: Some("shot_01".to_string()),
            backend_override: Some(ModelBackendKind::MockSynthetic),
            max_items: Some(1),
        },
    )
    .expect("Draft VideoShot may proceed without approved first frame");
    assert_eq!(draft_rep.executed_count, 1);
    assert!(!draft_rep.warnings.is_empty());

    // 2. Attach two first-frame candidates -> immutable paths, never auto-approved
    let (mut project, mut history) = load_v4_workspace(&dir).expect("reload after draft");
    let src_kf1 = dir.join("ext/kf1.png");
    let src_kf2 = dir.join("ext/kf2.png");
    write_png(&src_kf1, 101);
    write_png(&src_kf2, 202);

    let c1 = attach_shot_first_frame(&dir, &mut project, &mut history, "shot_01", &src_kf1, None)
        .expect("attach kf1");
    let c2 = attach_shot_first_frame(&dir, &mut project, &mut history, "shot_01", &src_kf2, None)
        .expect("attach kf2");
    assert_ne!(c1.id, c2.id);
    assert_ne!(c1.image.path, c2.image.path);
    assert!(c1.image.path.starts_with("media/keyframes/"));
    assert!(c2.image.path.starts_with("media/keyframes/"));
    assert!(dir.join(&c1.image.path).is_file());
    assert!(dir.join(&c2.image.path).is_file());
    let s = project.shot("shot_01").unwrap();
    assert_eq!(s.first_frames.len(), 2);
    assert_eq!(s.selected_first_frame_id.as_deref(), Some(c2.id.as_str()));
    assert!(s.approved_first_frame_id.is_none(), "attach must NEVER auto-approve");

    // Non-image file must be rejected cleanly
    let bad_file = dir.join("ext/not_an_image.txt");
    fs::write(&bad_file, b"plain text").unwrap();
    assert!(
        attach_shot_first_frame(&dir, &mut project, &mut history, "shot_01", &bad_file, None)
            .is_err()
    );

    // Draft recipe inputs include selected (unapproved) first frame AFTER face
    let draft_inputs =
        collect_shot_recipe_inputs_for_tier(&project, "shot_01", Some(QualityTier::Draft));
    assert_eq!(draft_inputs[0].path, "sheets/noah_face.png");
    assert_eq!(draft_inputs[1].path, c2.image.path);

    // Select c1 then approve c1 -> check strict V6+V2 input ordering
    select_shot_first_frame(&mut project, &mut history, "shot_01", &c1.id).expect("select c1");
    approve_shot_first_frame(&mut project, &mut history, "shot_01", &c1.id).expect("approve c1");
    save_v4_workspace_pair(&dir, &project, &history).expect("save approval");

    let ordered = collect_shot_recipe_inputs(&project, "shot_01");
    let paths: Vec<&str> = ordered.iter().map(|f| f.path.as_str()).collect();
    assert_eq!(
        paths,
        vec![
            "sheets/noah_face.png",
            c1.image.path.as_str(),
            "sheets/noah_front.png",
            "sheets/noah_left.png",
            "audio/line_01.wav",
        ],
        "expected strict ordering: face -> approved first frame -> turnaround views -> line audio"
    );

    // 3. Now Standard VideoShot succeeds and embeds approved first frame in recipe.inputs
    let std_rep = run_stage(
        &dir,
        &StageRunRequest {
            stage: ModelStage::VideoShot,
            tier_override: Some(QualityTier::Standard),
            shot_id: Some("shot_01".to_string()),
            backend_override: Some(ModelBackendKind::MockSynthetic),
            max_items: Some(1),
        },
    )
    .expect("Standard VideoShot succeeds once first frame is approved");
    assert_eq!(std_rep.executed_count, 1);
    let take_id = std_rep.items[0].produced_take_ids[0].clone();

    let (mut p_post, mut h_post) = load_v4_workspace(&dir).expect("reload after std video");
    assert_eq!(
        p_post.compute_take_stale_status(&take_id),
        StaleStatus::Fresh,
        "freshly generated video take must be Fresh"
    );

    // 4. Approving a DIFFERENT first frame (c2) marks existing video take NeedsRefresh!
    approve_shot_first_frame(&mut p_post, &mut h_post, "shot_01", &c2.id).expect("approve c2");
    match p_post.compute_take_stale_status(&take_id) {
        StaleStatus::NeedsRefresh { reasons } => {
            assert!(
                reasons.iter().any(|r| r.contains("first frame changed")),
                "expected 'first frame changed' reason, got: {reasons:?}"
            );
        }
        other => panic!("expected NeedsRefresh after first frame change, got: {other:?}"),
    }

    // Undo restores c1 approval -> take becomes Fresh again!
    save_v4_workspace_pair(&dir, &p_post, &h_post).expect("save c2 approval");
    undo_v4(&dir, &mut p_post, &mut h_post).expect("undo c2 approval");
    assert_eq!(p_post.compute_take_stale_status(&take_id), StaleStatus::Fresh);

    // 5. Switching to text-only (no_first_frame=true) marks take generated with c1 as NeedsRefresh
    //    AND allows generating Highlight video without an approved first frame!
    set_shot_no_first_frame(&mut p_post, &mut h_post, "shot_01", true).expect("set no_first_frame");
    match p_post.compute_take_stale_status(&take_id) {
        StaleStatus::NeedsRefresh { reasons } => {
            assert!(
                reasons.iter().any(|r| r.contains("first frame changed")),
                "expected 'first frame changed' on text-only toggle, got: {reasons:?}"
            );
        }
        other => panic!("expected NeedsRefresh on no_first_frame switch, got: {other:?}"),
    }
    let text_only_inputs = collect_shot_recipe_inputs(&p_post, "shot_01");
    assert!(
        !text_only_inputs
            .iter()
            .any(|f| f.path.starts_with("media/keyframes/")),
        "text-only mode must omit first frame from recipe inputs"
    );
    save_v4_workspace_pair(&dir, &p_post, &h_post).expect("save text-only mode");

    let hi_rep = run_stage(
        &dir,
        &StageRunRequest {
            stage: ModelStage::VideoShot,
            tier_override: Some(QualityTier::Highlight),
            shot_id: Some("shot_01".to_string()),
            backend_override: Some(ModelBackendKind::MockSynthetic),
            max_items: Some(1),
        },
    )
    .expect("Highlight VideoShot must succeed when no_first_frame=true");
    assert_eq!(hi_rep.executed_count, 1);

    // 6. run-stage keyframe attaches a new unapproved candidate directly to shot.first_frames
    let (p_before_kf, _) = load_v4_workspace(&dir).expect("reload before run-stage keyframe");
    let prev_count = p_before_kf.shot("shot_01").unwrap().first_frames.len();
    let kf_rep = run_stage(
        &dir,
        &StageRunRequest {
            stage: ModelStage::ShotKeyframe,
            tier_override: Some(QualityTier::Highlight),
            shot_id: Some("shot_01".to_string()),
            backend_override: Some(ModelBackendKind::MockSynthetic),
            max_items: Some(1),
        },
    )
    .expect("run-stage keyframe");
    assert_eq!(kf_rep.executed_count, 1);
    let (p_after_kf, _) = load_v4_workspace(&dir).expect("reload after run-stage keyframe");
    let sh_after = p_after_kf.shot("shot_01").unwrap();
    assert_eq!(sh_after.first_frames.len(), prev_count + 1);
    let new_kf_id = sh_after.selected_first_frame_id.as_deref().unwrap();
    assert_ne!(
        sh_after.approved_first_frame_id.as_deref(),
        Some(new_kf_id),
        "run-stage keyframe must never auto-approve the newly attached candidate"
    );
}

#[test]
fn section4_import_plan_honestly_rejects_unrecognized_markdown_documents() {
    let unrecognized_71_shot_md = r#"# EP09 71-Shot Production Breakdown

## Summary
- Total Shots: 71
- Render Engine: Wan 2.1 + H3
- Aspect Ratio: 16:9

## Shot Breakdown
- Shot 001: Opening clouds drifting over valley
- Shot 002: Close-up on wet stone surface
- Camera Note: 35mm anamorphic slow push-in
- Lighting: Post-rain diffused overcast
"#;

    let err = parse_markdown_chapter_plan(unrecognized_71_shot_md, 24)
        .expect_err("unrecognized markdown plan with 0 chars and no ACT/shot structure must fail");
    assert!(
        err.contains("unrecognized plan document format"),
        "unexpected error: {err}"
    );
    assert!(err.contains("import-v4"), "error should guide user to import-v4: {err}");

    let dir = scratch("section4_reject");
    let plan_path = dir.join("unrecognized_71_shots.md");
    fs::write(&plan_path, unrecognized_71_shot_md).unwrap();
    let out_dir = dir.join("out_proj");
    assert!(create_project_from_markdown_plan(&plan_path, &out_dir).is_err());
    assert!(!out_dir.exists(), "failed import-plan must not leave bogus project");

    let opts = DispatchOptions {
        json: true,
        dry_run: false,
        root: None,
    };
    let cli = dispatch(
        "import-plan",
        &json!({
            "plan": plan_path.display().to_string(),
            "out": out_dir.display().to_string(),
        }),
        &opts,
    );
    assert!(!cli.ok && cli.exit_code != 0);
    assert!(cli.human_text.contains("unrecognized plan document format"));

    // Even if a production breakdown contains ACT/Scene headings and dialogue lines,
    // 0 parsed characters MUST be rejected honestly.
    let zero_char_with_acts_md = r#"# EP09 Production Runbook

## Scene 1: Opening (15s)
Narrator: Rain fades over the mountain.

## Scene 2: Covenant (20s)
Noah: Look at the sky.
"#;
    let err2 = parse_markdown_chapter_plan(zero_char_with_acts_md, 24)
        .expect_err("0-character markdown document must be rejected even when shots/lines parse");
    assert!(err2.contains("found 0 characters"), "unexpected err: {err2}");
}

#[test]
fn item5_imported_take_first_frame_sha_stale_lifecycle() {
    let dir = scratch("item5_imported_take_stale");
    let (mut project, mut history) = build_workspace(&dir);

    let kf1_src = dir.join("ext/kf1.png");
    let kf2_src = dir.join("ext/kf2.png");
    write_png(&kf1_src, 301);
    write_png(&kf2_src, 302);
    let c1 = attach_shot_first_frame(&dir, &mut project, &mut history, "shot_01", &kf1_src, None)
        .expect("attach kf1");
    let c2 = attach_shot_first_frame(&dir, &mut project, &mut history, "shot_01", &kf2_src, None)
        .expect("attach kf2");
    approve_shot_first_frame(&mut project, &mut history, "shot_01", &c1.id).expect("approve c1");

    // Imported take WITH first_frame_sha256 recorded and recipe: None
    let vid_abs = dir.join("media/takes/ext_take.mp4");
    fs::create_dir_all(vid_abs.parent().unwrap()).unwrap();
    fs::write(&vid_abs, b"fake mp4 bytes for hash").unwrap();
    let vid_ref = FileRef::from_file(&vid_abs, "media/takes/ext_take.mp4").unwrap();
    let ff_sha = project.shot("shot_01").unwrap().current_first_frame_sha256();
    assert_eq!(ff_sha.as_deref(), Some(c1.image.sha256.as_str()));

    project
        .append_take(vcue_model::Take {
            id: "take_imp_ff".to_string(),
            shot_id: "shot_01".to_string(),
            origin: vcue_model::TakeOrigin::Imported,
            video: vid_ref.clone(),
            in_frame: 0,
            frame_count: 24,
            parent_take_id: None,
            repair_id: None,
            recipe: None,
            quality_tier: Some(QualityTier::Highlight),
            first_frame_sha256: ff_sha,
        })
        .expect("append imported take");
    project.shot_mut("shot_01").unwrap().selected_take_id = Some("take_imp_ff".to_string());

    // 1. Fresh when approved first frame matches recorded SHA
    assert_eq!(
        project.compute_take_stale_status_on_disk("take_imp_ff", &dir),
        StaleStatus::Fresh
    );

    // 2. Switching approved first frame to c2 -> NeedsRefresh ("first frame changed"), NOT Indeterminate!
    approve_shot_first_frame(&mut project, &mut history, "shot_01", &c2.id).expect("approve c2");
    match project.compute_take_stale_status_on_disk("take_imp_ff", &dir) {
        StaleStatus::NeedsRefresh { reasons } => {
            assert!(
                reasons.iter().any(|r| r.contains("first frame changed")),
                "expected 'first frame changed', got: {reasons:?}"
            );
        }
        other => panic!("expected NeedsRefresh, got: {other:?}"),
    }

    // 3. Reverting approved first frame back to c1 -> Fresh again!
    approve_shot_first_frame(&mut project, &mut history, "shot_01", &c1.id).expect("re-approve c1");
    assert_eq!(
        project.compute_take_stale_status_on_disk("take_imp_ff", &dir),
        StaleStatus::Fresh
    );

    // 4. Legacy imported take with recipe: None AND first_frame_sha256: None remains Indeterminate
    project
        .append_take(vcue_model::Take {
            id: "take_imp_legacy".to_string(),
            shot_id: "shot_01".to_string(),
            origin: vcue_model::TakeOrigin::Imported,
            video: vid_ref,
            in_frame: 0,
            frame_count: 24,
            parent_take_id: None,
            repair_id: None,
            recipe: None,
            quality_tier: Some(QualityTier::Standard),
            first_frame_sha256: None,
        })
        .expect("append legacy imported take");
    assert_eq!(
        project.compute_take_stale_status_on_disk("take_imp_legacy", &dir),
        StaleStatus::Indeterminate
    );
}
