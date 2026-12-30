use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use vcue_core::{
    add_2d_keyframe, create_blank_v4_project, create_project_from_markdown_plan,
    delete_spatial_set, discover_blender, evaluate_all_shots_blocking, evaluate_shot_blocking,
    import_2d_clip, parse_guidance_mode, parse_markdown_chapter_plan, pose_presets_catalog,
    redo_v4, reimport_blender_passes_for_shot, remove_2d_keyframe, render_2d_animatic,
    render_blender_passes_for_shot, save_v4_workspace_pair, set_shot_guidance_mode, undo_v4,
    update_shot_blocking, upsert_spatial_set,
};
use vcue_model::{
    CameraRig, CharacterPlacement, GuidanceMode, PosePreset, ProjectV4, ShotBlocking,
    SpatialElement, SpatialElementKind, SpatialSet,
};
use vcue_splice::{synthesize_keyframe_png, synthesize_shot_mp4, SynthTierStyle, SynthVisualSpec};

static TEST_SEQ: AtomicU64 = AtomicU64::new(1);

fn scratch_dir(tag: &str) -> PathBuf {
    let base = std::env::var_os("TMPDIR")
        .map(PathBuf::from)
        .unwrap_or_else(std::env::temp_dir);
    let seq = TEST_SEQ.fetch_add(1, Ordering::Relaxed);
    let dir = base.join(format!("vcue_blk_ops_{tag}_{}_{seq}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).expect("create scratch dir");
    dir
}

const GEN09_WITH_SETS_MD: &str = r#"# EP. Genesis Chapter 9 — Rainbow Covenant (v3.1)

## 2. Characters

| 캐릭터 | 드라이브 정본 ID / Ref # | 로컬 SSOT / 얼굴 마스터 | 연령 | 복식 | 고정 음성 |
|---|---|---|---|---|---|
| **노아 (주연)** | `chr_era1_noah` / `Ref #01` | `noah` | 33세 | 생삼베 겉옷 | 저음 남성 |
| **셈 (주연)** | `chr_era1_shem` / `Ref #02` | `shem` | 30대 | 크림 생삼베 | 중저음 남성 |
| **야벳 (조연)** | `chr_era1_japheth` / `Ref #01-J` | `japheth` | 30대 | 황토색 생삼베 | 차분한 남성 |

## 3. 배경 / 사물 고증 (Era 1) 및 영문 프롬프트

- `set_era1_E_stone_altar`: 비 갠 뒤 자연석 돌제단.
- `set_era1_F_noah_vineyard`: 한반도 산기슭 개간 포도밭과 목조 막사.

### 핵심 영문 프롬프트

- **ACT 2 (★ CLIMAX / Rainbow Covenant)**:
  `Wide majestic shot over an ancient mountain valley after rain with a luminous full rainbow above a field-stone altar.`

- **ACT 4 (Covering Love)**:
  `Warm dusk medium shot outside a timber shelter beside hillside grapevines. Shem and Japheth walk backward carrying a coarse hemp cloak.`

## 4. ACT 기반 타임라인

| ACT / 타임라인 | 원문 절 | 씬 구성 및 연출 | 외모 | BGM |
|---|---|---|---|---|
| **ACT 1. New Earth Blessing** (`0:00~0:30`, 30초) | 창 9:1–7 | 제단 옆 푸른 대지와 경건히 서 있는 노아와 셈 | 33세 | 잔잔한 현악 |
| **ACT 2. ★ CLIMAX — Rainbow Covenant** (`0:30~1:00`, 30초) | 창 9:8–17 | 거대한 무지개 아래 노아와 셈 | 33세 | 절정 |
| **ACT 3. Vineyard Shelter** (`1:00~1:20`, 20초) | 창 9:18–22 | 포도원 목조 막사 앞 노아 | 33세 | 저음 |
| **ACT 4. Walking Backward in Love** (`1:20~1:40`, 20초) | 창 9:23 | 마직 겉옷을 메고 뒷걸음질치는 셈과 야벳 | 30대 | 따뜻한 화음 |

## 5. 발화 구분 대본

### ACT 2 (`0:30~1:00`)
**[인물 대화]**
- **노아**: "셈아, 저 구름 사이의 무지개를 잊지 말아라."

### ACT 4 (`1:20~1:40`)
**[인물 대화]**
- **셈**: "야벳, 이 옷을 함께 드세."
- **야벳**: "얼굴을 돌리고 뒷걸음으로 들어갑시다."
"#;

const GENERIC_SETS_MD: &str = r#"# Short Film Plan

## Characters

| Character | ID | Key | Age | Outfit | Voice |
|---|---|---|---|---|---|
| **Noah** | `chr_noah` | `noah` | 33 | Raw hemp tunic | M1 |

## Sets

- `Courtyard Well`: Ancient stone courtyard with a central water well.
- `Mountain Cabin`: Small wooden shelter overlooking pine ridges.

## Scene 1 (10s)
Narrator: At dawn by the courtyard well.
"#;

#[test]
fn genesis9_plan_auto_imports_sets_starter_blocking_and_passes_spatial_eval() {
    let dir = scratch_dir("gen09_sets");
    let plan_path = dir.join("gen09.md");
    fs::write(&plan_path, GEN09_WITH_SETS_MD).unwrap();
    let out_dir = dir.join("proj");

    let (project, _history, _summary) =
        create_project_from_markdown_plan(&plan_path, &out_dir).expect("import gen09 plan");

    assert_eq!(project.sets.len(), 2);
    let altar = project
        .set("set_era1_E_stone_altar")
        .expect("altar set auto-imported");
    assert!(altar
        .elements
        .iter()
        .any(|e| e.kind == SpatialElementKind::Altar));
    assert!(altar
        .elements
        .iter()
        .any(|e| e.kind == SpatialElementKind::Landmark));

    let vineyard = project
        .set("set_era1_F_noah_vineyard")
        .expect("vineyard set auto-imported");
    assert!(vineyard
        .elements
        .iter()
        .any(|e| e.kind == SpatialElementKind::Shelter));
    assert!(vineyard
        .elements
        .iter()
        .any(|e| e.kind == SpatialElementKind::Doorway));
    assert!(vineyard
        .elements
        .iter()
        .any(|e| e.kind == SpatialElementKind::OcclusionVolume && e.is_hidden_volume));
    assert!(vineyard
        .elements
        .iter()
        .any(|e| e.kind == SpatialElementKind::Prop));

    // All 4 shots start in GuidanceMode::None with populated starter ShotBlocking
    assert_eq!(project.shots.len(), 4);
    for shot in &project.shots {
        let blk = shot.blocking.as_ref().expect("starter blocking present");
        assert_eq!(blk.mode, GuidanceMode::None);
        assert!(blk.set_id.is_some());
    }

    // ACT 2: altar set, rainbow_arc = true, LookingUp pose
    let act2_blk = project.shots[1].blocking.as_ref().unwrap();
    assert_eq!(act2_blk.set_id.as_deref(), Some("set_era1_E_stone_altar"));
    assert!(act2_blk.lighting.rainbow_arc);
    assert!(!act2_blk.characters.is_empty());
    assert_eq!(act2_blk.characters[0].start_pose, PosePreset::LookingUp);

    // ACT 4: vineyard set, WalkingBackwardCloak pose for Shem & Japheth
    let act4_blk = project.shots[3].blocking.as_ref().unwrap();
    assert_eq!(act4_blk.set_id.as_deref(), Some("set_era1_F_noah_vineyard"));
    assert!(!act4_blk.lighting.rainbow_arc);
    assert!(act4_blk.characters.len() >= 2);
    assert!(act4_blk
        .characters
        .iter()
        .all(|c| c.start_pose == PosePreset::WalkingBackwardCloak));

    // Real spatial geometry eval passes cleanly on all 4 starter shots (including rainbow & hidden volume)
    let evals = evaluate_all_shots_blocking(&project);
    assert_eq!(evals.len(), project.shots.len());
    for (idx, rep) in evals.iter().enumerate() {
        assert!(
            rep.all_passed,
            "shot {idx} failed starter spatial eval: {:?}",
            rep.checks
        );
    }
    assert!(evals[1].checks.iter().any(|c| c.id == "rainbow_arc" && c.passed));
    assert!(evals[3]
        .checks
        .iter()
        .any(|c| c.id == "hidden_volume_occlusion" && c.passed));

    // Generic ## Sets section also parses cleanly
    let generic = parse_markdown_chapter_plan(GENERIC_SETS_MD, 24).expect("parse generic sets");
    assert_eq!(generic.sets.len(), 2);
    assert_eq!(generic.sets[0].id, "set_courtyard_well");
    assert_eq!(generic.sets[1].id, "set_mountain_cabin");
    assert!(generic.sets[1]
        .elements
        .iter()
        .any(|e| e.is_hidden_volume));

    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn set_crud_mode_escalation_spatial_failures_and_undo_redo() {
    let dir = scratch_dir("crud_eval");
    let (mut project, mut history) =
        create_blank_v4_project(&dir, "Blocking CRUD Test").expect("create blank");

    assert_eq!(parse_guidance_mode("animatic_2d").unwrap(), GuidanceMode::Animatic2D);
    assert_eq!(parse_guidance_mode("stage_3d").unwrap(), GuidanceMode::Stage3D);
    assert_eq!(parse_guidance_mode("blender_3d").unwrap(), GuidanceMode::Blender3D);
    assert!(parse_guidance_mode("invalid_mode").is_err());
    assert_eq!(pose_presets_catalog().len(), PosePreset::all_presets().len());

    // Upsert a set with a doorway + hidden volume
    let set = SpatialSet {
        id: "set_tent".to_string(),
        name: "Tent Exterior".to_string(),
        description: "Shelter with hidden interior".to_string(),
        ground_y: 0.0,
        elements: vec![
            SpatialElement {
                id: "tent_door".to_string(),
                name: "Door".to_string(),
                kind: SpatialElementKind::Doorway,
                position: [0.0, 0.0, -2.0],
                size: [1.5, 2.1, 0.3],
                yaw_deg: 0.0,
                is_hidden_volume: false,
                notes: String::new(),
            },
            SpatialElement {
                id: "hidden_box".to_string(),
                name: "Interior".to_string(),
                kind: SpatialElementKind::OcclusionVolume,
                position: [0.0, 0.0, -4.0],
                size: [1.5, 1.5, 1.5],
                yaw_deg: 0.0,
                is_hidden_volume: true,
                notes: String::new(),
            },
        ],
        reference_images: Vec::new(),
    };
    upsert_spatial_set(&mut project, &mut history, set).expect("upsert set");
    assert_eq!(project.sets.len(), 1);

    // Switch mode auto-initializes ShotBlocking
    set_shot_guidance_mode(&mut project, &mut history, 0, GuidanceMode::Stage3D)
        .expect("set mode");
    assert_eq!(
        project.shots[0].blocking.as_ref().unwrap().mode,
        GuidanceMode::Stage3D
    );

    // Update shot blocking with a floating character and unoccluded hidden volume -> eval FAIL
    let bad_blk = ShotBlocking {
        mode: GuidanceMode::Stage3D,
        set_id: Some("set_tent".to_string()),
        characters: vec![CharacterPlacement {
            character_id: "sheet_hero".to_string(),
            label: "Hero".to_string(),
            start_pos: [0.0, 0.45, 0.0], // floating 0.45m off ground!
            start_yaw_deg: 0.0,
            ..CharacterPlacement::default()
        }],
        camera: CameraRig::default(),
        ..ShotBlocking::default()
    };
    update_shot_blocking(&mut project, &mut history, 0, bad_blk).expect("update blocking");
    let eval = evaluate_shot_blocking(&project, 0);
    assert!(!eval.all_passed);
    assert!(eval
        .checks
        .iter()
        .any(|c| c.id == "ground_contact" && !c.passed));
    assert!(eval
        .checks
        .iter()
        .any(|c| c.id == "hidden_volume_occlusion" && !c.passed));
    assert_eq!(eval.routed_views.len(), 1);
    assert_eq!(eval.routed_views[0].primary_angle, "Front0");

    // Reject unknown set_id
    let mut bad_ref = project.shots[0].blocking.clone().unwrap();
    bad_ref.set_id = Some("set_does_not_exist".to_string());
    assert!(update_shot_blocking(&mut project, &mut history, 0, bad_ref).is_err());

    // Delete set clears shot reference, and Undo restores it cleanly!
    let cleared = delete_spatial_set(&mut project, &mut history, "set_tent").expect("delete set");
    assert_eq!(cleared, 1);
    assert!(project.sets.is_empty());
    assert_eq!(project.shots[0].blocking.as_ref().unwrap().set_id, None);
    save_v4_workspace_pair(&dir, &project, &history).expect("persist");

    undo_v4(&dir, &mut project, &mut history).expect("undo delete set");
    assert_eq!(project.sets.len(), 1);
    assert_eq!(
        project.shots[0].blocking.as_ref().unwrap().set_id.as_deref(),
        Some("set_tent")
    );
    redo_v4(&dir, &mut project, &mut history).expect("redo delete set");
    assert!(project.sets.is_empty());

    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn animatic_2d_keyframes_non_clobber_render_and_clip_import() {
    let dir = scratch_dir("animatic_2d");
    let (mut project, mut history) =
        create_blank_v4_project(&dir, "2D Animatic Test").expect("create blank");
    // Shorten shot to 24 frames @ 24fps (320x180) for super-fast ffmpeg verification
    project.chapter.width = 320;
    project.chapter.height = 180;
    project.shots[0].duration_frames = 24;

    // Two distinct PNGs with the exact same basename `frame.png` in different dirs
    let ext_a = dir.join("ext_a");
    let ext_b = dir.join("ext_b");
    fs::create_dir_all(&ext_a).unwrap();
    fs::create_dir_all(&ext_b).unwrap();
    let kf_a = ext_a.join("frame.png");
    let kf_b = ext_b.join("frame.png");
    synthesize_keyframe_png(&kf_a, 320, 180, 101, SynthTierStyle::Draft).expect("synth kf_a");
    synthesize_keyframe_png(&kf_b, 320, 180, 202, SynthTierStyle::Highlight).expect("synth kf_b");

    let ref_a = add_2d_keyframe(&dir, &mut project, &mut history, 0, &kf_a).expect("add kf_a");
    let ref_b = add_2d_keyframe(&dir, &mut project, &mut history, 0, &kf_b).expect("add kf_b");
    assert_ne!(ref_a.path, ref_b.path);
    assert!(ref_a.path.starts_with("blocking/keyframes/") && ref_a.path.contains("_imp_"));
    assert!(ref_b.path.starts_with("blocking/keyframes/") && ref_b.path.contains("_imp_"));
    assert!(dir.join(&ref_a.path).is_file());
    assert!(dir.join(&ref_b.path).is_file());

    // Render 2D animatic MP4 from the 2 keyframes
    let anim = render_2d_animatic(&dir, &mut project, &mut history, 0, Some(true))
        .expect("render 2d animatic");
    assert_eq!(anim.frame_count, 24);
    assert_eq!(anim.keyframe_count, 2);
    assert!(anim.out_mp4.is_file());
    let rendered_ref = project.shots[0]
        .blocking
        .as_ref()
        .unwrap()
        .animatic_2d
        .rendered_animatic
        .as_ref()
        .expect("rendered_animatic ref saved");
    assert!(rendered_ref.path.starts_with("blocking/animatic/"));

    // Import an external 2D clip (12 frames -> normalized to 24 frames @ 320x180)
    let src_clip = dir.join("ext_clip.mp4");
    synthesize_shot_mp4(
        &src_clip,
        &SynthVisualSpec::new(320, 180, 24, 12, 555, SynthTierStyle::Draft, "ext_clip"),
    )
    .expect("synth source clip");
    let norm =
        import_2d_clip(&dir, &mut project, &mut history, 0, &src_clip).expect("import 2d clip");
    assert_eq!(norm.frame_count, 24);
    assert_eq!((norm.width, norm.height), (320, 180));
    assert!(project.shots[0]
        .blocking
        .as_ref()
        .unwrap()
        .animatic_2d
        .external_clip
        .is_some());

    // Remove a keyframe
    let removed = remove_2d_keyframe(&mut project, &mut history, 0, 0).expect("remove kf");
    assert_eq!(removed.path, ref_a.path);
    assert_eq!(
        project.shots[0]
            .blocking
            .as_ref()
            .unwrap()
            .animatic_2d
            .keyframes
            .len(),
        1
    );

    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn blender_discovery_and_headless_render_reimport_cycle() {
    let dir = scratch_dir("blender_ops");
    let (mut project, mut history) =
        create_blank_v4_project(&dir, "Blender Bridge Test").expect("create blank");
    // Use compact dimensions for fast CPU Cycles pass test
    project.chapter.width = 256;
    project.chapter.height = 144;

    let missing_cfg = discover_blender(Some("/nonexistent/path/to/blender"), Some(&dir));
    assert_eq!(
        missing_cfg.configured.as_deref(),
        Some("/nonexistent/path/to/blender")
    );

    let disc = discover_blender(None, Some(&dir));
    if !disc.found {
        // When Blender is unavailable on a test runner, verify clean actionable error.
        let err = render_blender_passes_for_shot(&dir, &mut project, &mut history, 0, None)
            .expect_err("expected missing blender error");
        assert!(err.contains("Blender binary not found"));
        let _ = fs::remove_dir_all(&dir);
        return;
    }

    // Reimport before build must error cleanly
    assert!(reimport_blender_passes_for_shot(&dir, &mut project, &mut history, 0, None).is_err());

    // Build .blend + headless viewport/depth/pose passes (Start + End)
    let art1 = render_blender_passes_for_shot(&dir, &mut project, &mut history, 0, None)
        .expect("render blender passes");
    assert!(art1.blend_path.is_file());
    assert!(art1.viewport_png.is_file());
    assert!(art1.depth_png.is_file());
    assert!(art1.pose_png.is_file());
    assert!(art1.end_viewport_png.as_deref().is_some_and(Path::is_file));
    assert!(art1.end_depth_png.as_deref().is_some_and(Path::is_file));
    assert!(art1.end_pose_png.as_deref().is_some_and(Path::is_file));
    assert_eq!(
        project.shots[0].blocking.as_ref().unwrap().mode,
        GuidanceMode::Blender3D
    );
    let passes1 = &project.shots[0].blocking.as_ref().unwrap().passes;
    assert!(passes1.end_viewport_png.is_some());
    assert!(passes1.end_depth_png.is_some());
    assert!(passes1.end_pose_png.is_some());
    let vp1 = passes1.viewport_png.as_ref().unwrap().path.clone();

    // Reimport from existing .blend allocates fresh unique PNG paths
    let art2 = reimport_blender_passes_for_shot(&dir, &mut project, &mut history, 0, None)
        .expect("reimport blender passes");
    assert!(art2.viewport_png.is_file());
    assert!(art2.depth_png.is_file());
    assert!(art2.pose_png.is_file());
    let vp2 = project.shots[0]
        .blocking
        .as_ref()
        .unwrap()
        .passes
        .viewport_png
        .as_ref()
        .unwrap()
        .path
        .clone();
    assert_ne!(vp1, vp2);
    assert!(Path::new(&dir).join(&vp1).is_file());
    assert!(Path::new(&dir).join(&vp2).is_file());

    // Verify ProjectV4 remains valid after all blocking ops
    let _: &ProjectV4 = &project;
    project.validate().expect("project valid after blender ops");

    let _ = fs::remove_dir_all(&dir);
}
