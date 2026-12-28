use serde_json::json;
use std::fs;
use std::path::{Path, PathBuf};
use vcue_core::{
    dispatch, import_director_episode, import_director_to_v4, load_v4_workspace,
    render_blender_passes_for_shot, DispatchOptions,
};
use vcue_grid::is_valid_grid;
use vcue_model::{
    load_json, AssetBible, CanonicalAngle, ColorSpace, ComputeClusterConfig, GpuRole,
    GuidanceMode, PosePreset, ProjectV4, SpatialElementKind, Timeline,
};

fn director_root_from_env() -> Option<PathBuf> {
    std::env::var("VCUE_DIRECTOR_ROOT")
        .ok()
        .filter(|s| !s.trim().is_empty())
        .map(PathBuf::from)
}

fn fresh_out_dir(sub: &str) -> PathBuf {
    let base = std::env::var_os("TMPDIR")
        .map(PathBuf::from)
        .unwrap_or_else(std::env::temp_dir);
    let dir = base.join("gen09_test_out").join(sub);
    if dir.exists() {
        let _ = fs::remove_dir_all(&dir);
    }
    fs::create_dir_all(&dir).expect("create test scratch dir under TMPDIR");
    dir
}

#[test]
fn rejects_gen08_and_path_traversal() {
    let out_dir = fresh_out_dir("guard_check");
    let src_buf = director_root_from_env().unwrap_or_else(|| out_dir.join("director_fixture"));
    let src: &Path = &src_buf;

    for bad in ["gen_08", "GEN_08", "gen08", "../gen_08", "gen_09/../gen_08", ""] {
        let err = import_director_episode(src, bad, &out_dir)
            .expect_err(&format!("expected error for unsafe episode_id '{bad}'"));
        assert!(
            err.to_ascii_lowercase().contains("gen_08")
                || err.to_ascii_lowercase().contains("forbidden"),
            "unexpected error for '{bad}': {err}"
        );
    }

    let opts = DispatchOptions {
        json: true,
        dry_run: false,
        root: Some(out_dir.clone()),
    };
    let cli_res = dispatch(
        "import-director",
        &json!({
            "source": src.display().to_string(),
            "episode": "gen_08",
            "out": out_dir.display().to_string(),
        }),
        &opts,
    );
    assert!(!cli_res.ok);
    assert_ne!(cli_res.exit_code, 0);
}

#[test]
fn imports_real_gen09_and_passes_all_vcue_commands() {
    let Some(src) = director_root_from_env() else {
        return;
    };
    if !src.join("episodes/gen_09/story.json").is_file() {
        return;
    }

    let out_dir = fresh_out_dir("gen09_direct");
    let report = import_director_episode(&src, "gen_09", &out_dir)
        .expect("import_director_episode should succeed for gen_09");

    assert_eq!(report.episode_id, "gen_09");
    assert!(report.reserved_gpu_forbidden);
    assert_eq!(report.segments_count, 6);
    assert_eq!(report.must_review_count, 2);
    assert_eq!(report.places_count, 4);
    assert_eq!(report.props_count, 14);
    assert_eq!(report.bgm_cues_count, 1);

    // 1. Verify vcue_assets.json
    let assets: AssetBible =
        load_json(out_dir.join("vcue_assets.json")).expect("load vcue_assets.json");
    assert_eq!(assets.meta.book, "GEN");
    assert_eq!(assets.meta.chapter, 9);
    assert_eq!(assets.meta.era_ko, "신석기 후기 한국");
    assert_eq!(assets.meta.canon_ko, "KRV-1961");
    assert_eq!(assets.meta.canon_en, "WEB-Yahweh");
    assert!(assets.meta.v3_source.is_some());

    for cid in [
        "chr_era1_noah",
        "chr_era1_shem",
        "chr_era1_ham",
        "chr_era1_japheth",
    ] {
        let ch = assets
            .character(cid)
            .unwrap_or_else(|| panic!("missing character '{cid}'"));
        assert_eq!(ch.views.len(), 4, "{cid} must have 4 canonical views");
        for ang in CanonicalAngle::ALL {
            let v = ch.view(ang).expect("canonical angle present");
            assert!(v.locked);
        }
        assert!(!ch.stages.is_empty(), "{cid} should preserve age stages");
    }
    let noah = assets.character("chr_era1_noah").unwrap();
    assert!(noah.stage("young33").is_some());
    assert!(noah.stage("graying").is_some());

    assert!(assets.places.iter().any(|p| p.id == "set_era1_E_stone_altar"));
    assert!(assets.places.iter().any(|p| p.id == "set_era1_F_noah_vineyard"));
    assert!(assets.props.iter().any(|p| p.id == "prop_pit_house"));
    assert!(assets.props.iter().any(|p| p.id == "prop_hemp_cloak"));
    assert!(assets.props.iter().any(|p| p.id == "prop_stone_altar"));

    let god_v = assets
        .voices
        .iter()
        .find(|v| v.speaker == "god")
        .expect("god voice");
    let nar_v = assets
        .voices
        .iter()
        .find(|v| v.speaker == "narrator")
        .expect("narrator voice");
    assert!(god_v.f0_target_hz.unwrap() < nar_v.f0_target_hz.unwrap() * 0.90);
    assert!(god_v.tail_target_ms.unwrap() > nar_v.tail_target_ms.unwrap() * 1.30);
    assert!(assets.voices.iter().any(|v| v.speaker == "chr_era1_noah"));

    let bgm = assets.bgm_cues.first().expect("BGM cue present");
    assert_eq!(bgm.title_ko, "구름 속의 약속");
    assert!(bgm.instruments.contains(&"daegeum".to_string()));
    assert!(bgm.instruments.contains(&"haegeum".to_string()));
    assert!(bgm.instruments.contains(&"strings".to_string()));
    assert!((bgm.duck_db - (-10.5)).abs() < 1e-3);
    assert!(bgm.license.contains("ACE-Step 1.5"));

    // 2. Verify vcue_timeline.json
    let timeline: Timeline =
        load_json(out_dir.join("vcue_timeline.json")).expect("load vcue_timeline.json");
    assert_eq!(timeline.fps, 24);
    assert_eq!(timeline.width, 1344);
    assert_eq!(timeline.height, 768);
    assert_eq!(timeline.color_space, ColorSpace::Bt709);
    assert_eq!(timeline.bgm_cue_id.as_deref(), Some(bgm.id.as_str()));

    let shot_ids: Vec<&str> = timeline.segments.iter().map(|s| s.shot_id.as_str()).collect();
    assert_eq!(
        shot_ids,
        vec![
            "gen09.a2.07b",
            "gen09.a4.01",
            "gen09.a4.03a",
            "gen09.a4.03b",
            "gen09.a4.06",
            "gen09.a5.03",
        ]
    );

    let mut cursor = 0u32;
    for (idx, seg) in timeline.segments.iter().enumerate() {
        assert_eq!(seg.order, idx as u32);
        assert_eq!(seg.start_frame, cursor, "ripple continuity for {}", seg.id);
        cursor += seg.duration_frames;
        assert!(
            is_valid_grid(seg.render_frames, seg.grid),
            "invalid grid render_frames for {}",
            seg.id
        );
        assert!(seg.render_frames >= seg.duration_frames + seg.head_trim_frames);
        assert_eq!(seg.color_space, ColorSpace::Bt709);
        assert!(!seg.active_views.is_empty());
    }

    // Verify blocking-routed active_views & must_review flags
    let s_a2_07b = timeline
        .segments
        .iter()
        .find(|s| s.shot_id == "gen09.a2.07b")
        .unwrap();
    assert!(!s_a2_07b.must_review);
    assert!(s_a2_07b.active_views.contains(&CanonicalAngle::Back180));

    let s_a4_03a = timeline
        .segments
        .iter()
        .find(|s| s.shot_id == "gen09.a4.03a")
        .unwrap();
    assert!(s_a4_03a.must_review);
    assert!(s_a4_03a.active_views.contains(&CanonicalAngle::Front0));

    let s_a4_03b = timeline
        .segments
        .iter()
        .find(|s| s.shot_id == "gen09.a4.03b")
        .unwrap();
    assert!(s_a4_03b.must_review);
    assert!(s_a4_03b.active_views.contains(&CanonicalAngle::Back180));

    // Verify AudioCue silence clamping & fade
    assert_eq!(timeline.audio_cues.len(), 3);
    for cue in &timeline.audio_cues {
        assert!(cue.silence_clamped);
        assert_eq!(cue.fade_ms, 120);
        assert!(cue.end_ms > cue.start_ms);
        assert!(!cue.speech_spans_ms.is_empty());
    }

    // 3. Verify vcue_cluster.json
    let cluster: ComputeClusterConfig =
        load_json(out_dir.join("vcue_cluster.json")).expect("load vcue_cluster.json");
    assert!(cluster.is_forbidden_gpu("reserved-llm", 7));
    assert!(cluster.never_gpus.iter().any(|g| g == "reserved-llm:gpu7"));
    let local = cluster.node("local_a6000").expect("local_a6000 node");
    assert!(!local.allow);
    let worker = cluster.node("reserved-llm").expect("reserved-llm node");
    let gpu7 = worker.gpus.iter().find(|g| g.index == 7).expect("gpu7 slot");
    assert_eq!(gpu7.role, GpuRole::ReservedLlm);
    assert!(!gpu7.allow);

    // 4. Verify VCUE CLI commands succeed against the imported directory
    let opts = DispatchOptions {
        json: true,
        dry_run: false,
        root: Some(out_dir.clone()),
    };

    let chk = dispatch("check", &json!({}), &opts);
    assert!(chk.ok, "vcue check failed: {}", chk.human_text);
    assert_eq!(chk.data["ripple_verdict"], "pass");
    assert_eq!(chk.data["ripple_issues"].as_array().unwrap().len(), 0);

    let ast = dispatch("assets", &json!({}), &opts);
    assert!(ast.ok, "vcue assets failed: {}", ast.human_text);
    assert_eq!(ast.data["characters"], 4);
    assert_eq!(ast.data["bgm_cues"], 1);

    let tl = dispatch("timeline", &json!({}), &opts);
    assert!(tl.ok, "vcue timeline failed: {}", tl.human_text);
    assert_eq!(tl.data["segments"], 6);
    assert_eq!(tl.data["shifted_count"], 0);

    let st = dispatch("status", &json!({}), &opts);
    assert!(st.ok, "vcue status failed: {}", st.human_text);
    assert_eq!(st.data["assets_present"], true);
    assert_eq!(st.data["timeline_present"], true);
    assert_eq!(st.data["cluster_present"], true);
    assert_eq!(st.data["segments_count"], 6);

    let jb = dispatch("job", &json!({"workload": "video"}), &opts);
    assert!(jb.ok, "vcue job failed: {}", jb.human_text);
    assert_eq!(jb.data["reserved_gpu_forbidden"], true);

    // 5. Verify CLI `import-director` command itself (including --root fallback for --out)
    let cli_out = fresh_out_dir("gen09_cli");
    let cli_opts = DispatchOptions {
        json: true,
        dry_run: false,
        root: Some(cli_out.clone()),
    };
    let imp = dispatch(
        "import-director",
        &json!({
            "source": src.display().to_string(),
            "episode": "gen_09",
        }),
        &cli_opts,
    );
    assert!(imp.ok, "vcue import-director failed: {}", imp.human_text);
    assert!(cli_out.join("vcue_assets.json").is_file());
    assert!(cli_out.join("vcue_timeline.json").is_file());
    assert!(cli_out.join("vcue_cluster.json").is_file());
}

fn write_fixture_json(path: &Path, val: &serde_json::Value) {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).expect("create fixture dir");
    }
    fs::write(path, serde_json::to_string_pretty(val).unwrap()).expect("write fixture json");
}

#[test]
fn import_v4_imports_studio_blocking_v1_people_tracks_cameras_sun_and_sets() {
    let base = fresh_out_dir("v4_blocking_import_fixture");
    let director = base.join("director_src");
    let ep = director.join("episodes/ep_synth");

    write_fixture_json(
        &ep.join("story.json"),
        &json!({
            "id": "ep_synth",
            "book": "GEN",
            "chapter": 9,
            "title_ko": "합성 테스트 장",
            "era_ko": "신석기 후기",
            "canon": { "ko": "KRV", "en": "WEB" },
            "acts": [{ "scenes": ["sc4_cover"] }],
            "reading": [],
            "adapted": [],
            "rules": { "forbid_words": [] }
        }),
    );
    write_fixture_json(
        &ep.join("scenes/sc4_cover.json"),
        &json!({
            "id": "sc4_cover",
            "title_ko": "4막 뒷걸음",
            "blocking": "blocking/sc4_cover.json",
            "people": [
                { "character_id": "chr_era1_shem", "stage_id": "30s", "costume_state": "삼베 옷" },
                { "character_id": "chr_era1_japheth", "stage_id": "30s", "costume_state": "황토 옷" }
            ],
            "forbid": [],
            "shots": ["ep.a4.01", "ep.a4.03a", "ep.a4.03b", "ep.a4.06"]
        }),
    );
    for (sid, cam) in [
        ("ep.a4.01", "cam_a4_01"),
        ("ep.a4.03a", "cam_a4_03a"),
        ("ep.a4.03b", "cam_a4_03b"),
        ("ep.a4.06", "cam_a4_06"),
    ] {
        write_fixture_json(
            &ep.join(format!("shots/{sid}.json")),
            &json!({
                "id": sid,
                "scene": "sc4_cover",
                "camera": cam,
                "frames": 96,
                "people": [{ "character_id": "chr_era1_shem", "stage_id": "30s" }]
            }),
        );
    }
    write_fixture_json(
        &director.join("library/poses/stoop.json"),
        &json!({
            "schema": "studio.pose/v1",
            "name": "stoop",
            "ground_contacts": ["LeftFoot", "RightFoot"],
            "head_drop_m": 0.19,
            "bones": {
                "Spine": [24.0, 0.0, 0.0],
                "Chest": [18.0, 0.0, 0.0],
                "LeftUpperArm": [-30.0, 0.0, 8.0]
            },
            "keyframes": []
        }),
    );
    write_fixture_json(
        &director.join("library/poses/walk_back.json"),
        &json!({
            "schema": "studio.pose/v1",
            "name": "walk_back",
            "ground_contacts": ["LeftFoot"],
            "head_drop_m": 0.14,
            "bones": { "Spine": [8.0, 0.0, 0.0] },
            "keyframes": [
                {
                    "phase": 0.0,
                    "stance_foot": "LeftFoot",
                    "bones": { "Spine": [8.0, 0.0, 0.0], "LeftUpperLeg": [18.0, 0.0, 0.0] }
                },
                {
                    "phase": 0.5,
                    "stance_foot": "RightFoot",
                    "bones": { "Spine": [8.0, 0.0, 0.0], "LeftUpperLeg": [-14.0, 0.0, 0.0] }
                }
            ]
        }),
    );
    write_fixture_json(
        &director.join("library/poses/sit_ground.json"),
        &json!({
            "schema": "studio.pose/v1",
            "name": "sit_ground",
            "ground_contacts": ["Hips", "LeftFoot", "RightFoot"],
            "head_drop_m": 0.85,
            "bones": {
                "Hips": [-12.0, 0.0, 0.0],
                "LeftUpperLeg": [-105.0, 0.0, 10.0],
                "RightUpperLeg": [-105.0, 0.0, -10.0],
                "LeftLowerLeg": [85.0, 0.0, 0.0],
                "RightLowerLeg": [85.0, 0.0, 0.0]
            },
            "keyframes": []
        }),
    );
    write_fixture_json(
        &director.join("library/props/hemp_cloak/prop.json"),
        &json!({
            "schema": "studio.prop/v1",
            "id": "prop_hemp_cloak",
            "label_ko": "삼베 겉옷",
            "size_m": [1.4, 0.05, 1.8],
            "color_rgb": [174, 152, 122],
            "support": "ground_or_shoulders",
            "material": "생삼베",
            "basis": "history"
        }),
    );
    write_fixture_json(
        &director.join("library/props/earthen_lamp/prop.json"),
        &json!({
            "schema": "studio.prop/v1",
            "id": "prop_earthen_lamp",
            "label_ko": "토기 등잔",
            "size_m": [0.1, 0.06, 0.1],
            "color_rgb": [136, 94, 68],
            "support": "ground",
            "material": "토기",
            "basis": "history"
        }),
    );
    write_fixture_json(
        &ep.join("blocking/sc4_cover.json"),
        &json!({
            "schema": "studio.blocking/v1",
            "scene": "sc4_cover",
            "place": "set_era1_F_noah_vineyard",
            "sun": { "azimuth_deg": 265.0, "elevation_deg": 8.0 },
            "people": [
                {
                    "id": "chr_era1_shem",
                    "stage": "30s",
                    "pos_m": [-0.25, 0.0, 1.1],
                    "yaw_deg": 115.0,
                    "pose": "stoop",
                    "mannequin": "adult_male",
                    "bone_overrides_deg": { "LeftUpperArm": [-45.0, 0.0, 12.0] },
                    "shots": ["ep.a4.01"]
                },
                {
                    "id": "chr_era1_shem",
                    "stage": "30s",
                    "pos_m": [-0.35, 0.0, 2.5],
                    "yaw_deg": 0.0,
                    "pose": "walk_back",
                    "phase": 0.25,
                    "mannequin": "adult_male",
                    "shots": ["ep.a4.03a", "ep.a4.03b"]
                },
                {
                    "id": "chr_era1_japheth",
                    "stage": "30s",
                    "pos_m": [0.35, 0.0, 2.5],
                    "yaw_deg": 0.0,
                    "pose": "walk_back",
                    "phase": 0.0,
                    "mannequin": "adult_male",
                    "shots": ["ep.a4.03a", "ep.a4.03b"]
                },
                {
                    "id": "chr_era1_shem",
                    "stage": "30s",
                    "pos_m": [-0.6, 0.0, 3.0],
                    "yaw_deg": 0.0,
                    "pose": "sit_ground",
                    "mannequin": "adult_male",
                    "shots": ["ep.a4.06"]
                }
            ],
            "tracks": [
                {
                    "who": ["chr_era1_shem", "chr_era1_japheth"],
                    "from_m": 2.5,
                    "to_m": 0.0,
                    "axis": "z",
                    "steps": 5,
                    "through": "door"
                }
            ],
            "props": [
                { "id": "prop_hemp_cloak", "pos_m": null, "yaw_deg": 0.0, "attach": ["chr_era1_shem:shoulders", "chr_era1_japheth:shoulders"], "support": "shoulders" },
                { "id": "prop_earthen_lamp", "pos_m": [0.0, 0.0, 3.3], "yaw_deg": 0.0, "attach": [], "support": "ground" }
            ],
            "cameras": [
                { "id": "cam_a4_01", "shot": "ep.a4.01", "pos_m": [-3.2, 1.5, 2.6], "target_m": [0.0, 1.28, 0.2], "focal_mm": 35.0, "width": 1344, "height": 768 },
                { "id": "cam_a4_03a", "shot": "ep.a4.03a", "pos_m": [0.0, 1.55, 6.5], "target_m": [0.0, 1.5, 0.0], "focal_mm": 85.0, "width": 1344, "height": 768 },
                { "id": "cam_a4_03b", "shot": "ep.a4.03b", "pos_m": [0.0, 1.4, -2.8], "target_m": [0.0, 1.3, 2.5], "focal_mm": 50.0, "width": 1344, "height": 768 },
                { "id": "cam_a4_06", "shot": "ep.a4.06", "pos_m": [0.0, 1.55, 7.5], "target_m": [0.0, 1.2, 0.0], "focal_mm": 50.0, "width": 1344, "height": 768, "rainbow": "full" }
            ]
        }),
    );
    write_fixture_json(
        &director.join("library/places/set_era1_F_noah_vineyard/place.json"),
        &json!({
            "schema": "studio.place/v1",
            "id": "set_era1_F_noah_vineyard",
            "label_ko": "포도원 움집",
            "era": "era_1",
            "layout": {
                "ground_y": 0.0,
                "objects": [
                    { "id": "reed_roof_gable", "kind": "gable_roof", "pos_m": [0.0, 1.75, -2.5], "size_m": [5.4, 2.5, 5.4], "rot_deg": [0.0, 0.0, 0.0], "solid": true, "curtain": false },
                    { "id": "door_lintel_beam", "kind": "cylinder", "pos_m": [0.0, 1.86, 0.06], "size_m": [0.14, 1.84, 0.14], "rot_deg": [0.0, 0.0, 90.0], "solid": true, "curtain": false },
                    { "id": "door_curtain", "kind": "box", "pos_m": [0.0, 0.95, 0.12], "size_m": [1.8, 1.9, 0.04], "rot_deg": [0.0, 0.0, 0.0], "solid": false, "curtain": true }
                ],
                "openings": [
                    { "id": "door", "pos_m": [0.0, 0.0, 0.0], "width_m": 1.6, "height_m": 1.8, "axis": "z" }
                ],
                "hidden_volumes": [
                    { "id": "noah_lying_spot", "min_m": [-2.3, 0.0, -2.3], "max_m": [-1.4, 1.0, -0.4] }
                ]
            }
        }),
    );

    let out_with_place = base.join("v4_out_with_place");
    let report = import_director_to_v4(&director, "ep_synth", &out_with_place)
        .expect("import_director_to_v4 should import blocking");
    let project = ProjectV4::load(&report.project_path).expect("load imported ProjectV4");

    // 1. Place imported into project.sets with true GableRoof, doorway, hidden volume, no blocking curtain, horizontal lintel
    let set = project
        .set("set_era1_F_noah_vineyard")
        .expect("referenced place imported as SpatialSet");
    assert!(set.elements.iter().any(|e| e.kind == SpatialElementKind::GableRoof));
    assert!(set.elements.iter().any(|e| e.kind == SpatialElementKind::Doorway));
    assert!(set.elements.iter().any(|e| e.is_hidden_volume));
    assert!(!set.elements.iter().any(|e| e.id == "door_curtain"));
    let lintel = set.element("door_lintel_beam").expect("lintel present");
    assert!(lintel.size[0] > lintel.size[1], "90-deg rotated lintel should lie horizontal along X");

    // 2. A4-03b: inside shelter camera, 2 walk_back chars with interpolated phase + props + track z: 2.5 -> 0.0
    let b3b = project.shot("ep.a4.03b").unwrap().blocking.as_ref().expect("a4.03b blocking");
    assert_eq!(b3b.mode, GuidanceMode::Blender3D);
    assert_eq!(b3b.set_id.as_deref(), Some("set_era1_F_noah_vineyard"));
    assert_eq!(b3b.camera.start_pos, [0.0, 1.4, -2.8]);
    assert_eq!(b3b.camera.start_look_at, [0.0, 1.3, 2.5]);
    assert_eq!(b3b.camera.focal_mm, 50.0);
    assert_eq!(b3b.lighting.sun_azimuth_deg, 265.0);
    assert_eq!(b3b.lighting.sun_elevation_deg, 8.0);
    assert_eq!(b3b.props.len(), 2);
    assert_eq!(b3b.props[0].id, "prop_hemp_cloak");
    assert_eq!(b3b.props[0].attach.len(), 2);
    assert_eq!(b3b.props[1].id, "prop_earthen_lamp");
    assert_eq!(b3b.props[1].pos_m, Some([0.0, 0.0, 3.3]));
    assert_eq!(b3b.characters.len(), 2);
    for ch in &b3b.characters {
        assert_eq!(ch.start_pose, PosePreset::WalkingBackwardCloak);
        assert_eq!(ch.pose_name.as_deref(), Some("walk_back"));
        assert!(!ch.pose_bones_deg.is_empty());
        assert_eq!(ch.start_pos[2], 2.5);
        assert_eq!(ch.end_pos[2], 0.0);
        assert_eq!(ch.end_yaw_deg, ch.start_yaw_deg);
    }
    // Phase 0.25 interpolates midpoint between 18.0 and -14.0 -> 2.0
    let shem_leg = b3b.characters[0].pose_bones_deg.get("LeftUpperLeg").unwrap();
    assert!((shem_leg[0] - 2.0).abs() < 1e-3, "expected phase 0.25 interpolation=2.0, got {shem_leg:?}");

    // 3. A4-01 (stoop with bone_overrides_deg) and A4-06 (sit_ground + rainbow)
    let b01 = project.shot("ep.a4.01").unwrap().blocking.as_ref().expect("a4.01 blocking");
    assert_eq!(b01.characters[0].pose_name.as_deref(), Some("stoop"));
    assert_eq!(b01.characters[0].head_drop_m, Some(0.19));
    assert_eq!(
        b01.characters[0].pose_bones_deg.get("LeftUpperArm"),
        Some(&[-45.0, 0.0, 12.0]),
        "bone_overrides_deg must override base pose bone"
    );
    assert_eq!(
        b01.characters[0].pose_bones_deg.get("Spine"),
        Some(&[24.0, 0.0, 0.0]),
        "base pose bones must be preserved"
    );
    assert_eq!(b01.characters[0].start_pos, [-0.25, 0.0, 1.1]);
    assert_eq!(b01.characters[0].end_pos, [-0.25, 0.0, 1.1]);
    let b06 = project.shot("ep.a4.06").unwrap().blocking.as_ref().expect("a4.06 blocking");
    assert_eq!(b06.characters[0].pose_name.as_deref(), Some("sit_ground"));
    assert_eq!(b06.characters[0].ground_contacts, vec!["Hips", "LeftFoot", "RightFoot"]);
    assert!(b06.lighting.rainbow_arc);
    assert_eq!(b06.lighting.rainbow_mode.as_deref(), Some("full"));
    assert_eq!(b06.characters[0].end_pos, [-0.6, 0.0, 3.0]);

    // 4. Optional real-Blender E2E render of imported A4-03a and A4-03b (using place.json layout!)
    let blender_bin = std::env::var("VCUE_TEST_BLENDER")
        .ok()
        .filter(|s| !s.trim().is_empty())
        .or_else(|| std::env::var("VCUE_BLENDER").ok().filter(|s| !s.trim().is_empty()));
    if let Some(bin) = blender_bin {
        let (mut loaded_proj, mut loaded_hist) =
            load_v4_workspace(&out_with_place).expect("load imported v4 workspace");
        loaded_proj.chapter.width = 256;
        loaded_proj.chapter.height = 144;
        for (shot_idx, tag) in [(1usize, "ep.a4.03a"), (2usize, "ep.a4.03b")] {
            let art = render_blender_passes_for_shot(
                &out_with_place,
                &mut loaded_proj,
                &mut loaded_hist,
                shot_idx,
                Some(&bin),
            )
            .unwrap_or_else(|e| panic!("render {tag} failed: {e}"));
            assert!(art.viewport_png.is_file(), "{tag} start viewport missing");
            assert!(art.depth_png.is_file(), "{tag} start depth missing");
            assert!(art.pose_png.is_file(), "{tag} start pose missing");
            assert!(
                art.end_viewport_png.as_deref().is_some_and(Path::is_file),
                "{tag} end viewport missing"
            );
            assert!(
                art.end_depth_png.as_deref().is_some_and(Path::is_file),
                "{tag} end depth missing"
            );
            assert!(
                art.end_pose_png.as_deref().is_some_and(Path::is_file),
                "{tag} end pose missing"
            );
            let vp_start = fs::read(&art.viewport_png).unwrap();
            let vp_end = fs::read(art.end_viewport_png.as_ref().unwrap()).unwrap();
            assert_ne!(vp_start, vp_end, "{tag} start and end viewports must differ");
        }
    }

    // 5. Fallback built-in SpatialSet when library/places/ is absent (poses remain intact)
    fs::remove_dir_all(director.join("library/places")).unwrap();
    let out_fallback = base.join("v4_out_fallback");
    let rep2 = import_director_to_v4(&director, "ep_synth", &out_fallback)
        .expect("import_director_to_v4 fallback set");
    let proj2 = ProjectV4::load(&rep2.project_path).expect("load fallback ProjectV4");
    let fb_set = proj2
        .set("set_era1_F_noah_vineyard")
        .expect("fallback vineyard SpatialSet created");
    assert!(fb_set.elements.iter().any(|e| e.kind == SpatialElementKind::Shelter));
    assert!(fb_set.elements.iter().any(|e| e.kind == SpatialElementKind::Doorway));
    assert!(fb_set.elements.iter().any(|e| e.is_hidden_volume));
}

#[test]
fn import_v4_errors_explicitly_on_missing_pose_file() {
    let base = fresh_out_dir("v4_missing_pose_err");
    let director = base.join("director_src");
    let ep = director.join("episodes/ep_badpose");

    write_fixture_json(
        &ep.join("story.json"),
        &json!({
            "id": "ep_badpose",
            "book": "GEN",
            "chapter": 9,
            "title_ko": "누락 포즈 테스트",
            "era_ko": "신석기 후기",
            "canon": { "ko": "KRV", "en": "WEB" },
            "acts": [{ "scenes": ["sc1"] }],
            "reading": [],
            "adapted": [],
            "rules": { "forbid_words": [] }
        }),
    );
    write_fixture_json(
        &ep.join("scenes/sc1.json"),
        &json!({
            "id": "sc1",
            "blocking": "blocking/sc1.json",
            "people": [{ "character_id": "chr_era1_noah", "stage_id": "young33" }],
            "shots": ["ep.s1"]
        }),
    );
    write_fixture_json(
        &ep.join("shots/ep.s1.json"),
        &json!({
            "id": "ep.s1",
            "scene": "sc1",
            "camera": "cam1",
            "frames": 48,
            "people": [{ "character_id": "chr_era1_noah", "stage_id": "young33" }]
        }),
    );
    write_fixture_json(
        &ep.join("blocking/sc1.json"),
        &json!({
            "schema": "studio.blocking/v1",
            "scene": "sc1",
            "place": "set_era1_E_stone_altar",
            "people": [{
                "id": "chr_era1_noah",
                "pos_m": [0.0, 0.0, 0.0],
                "yaw_deg": 0.0,
                "pose": "nonexistent_acrobat_pose",
                "shots": ["ep.s1"]
            }],
            "cameras": [{ "id": "cam1", "shot": "ep.s1", "pos_m": [0.0, 1.5, 4.0], "target_m": [0.0, 1.2, 0.0], "focal_mm": 35.0 }]
        }),
    );

    let err = import_director_to_v4(&director, "ep_badpose", &base.join("out_err"))
        .expect_err("missing pose file must return explicit Err instead of silent standing");
    assert!(err.contains("unknown pose 'nonexistent_acrobat_pose'"), "unexpected err: {err}");
    assert!(err.contains("missing library/poses/nonexistent_acrobat_pose.json"), "unexpected err: {err}");
}
