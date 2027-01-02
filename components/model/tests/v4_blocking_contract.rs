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
    let dir = base.join(format!(
        "vcue_v4_blocking_{name}_{}_{seq}",
        std::process::id()
    ));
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

fn altar_and_tent_sets() -> Vec<SpatialSet> {
    vec![
        SpatialSet {
            id: "set_altar_ridge".to_string(),
            name: "Altar Ridge".to_string(),
            description: "Stone altar on wet hillside under clearing storm sky".to_string(),
            ground_y: 0.0,
            elements: vec![
                SpatialElement {
                    id: "el_altar".to_string(),
                    name: "Unhewn Stone Altar".to_string(),
                    kind: SpatialElementKind::Altar,
                    position: [0.0, 0.0, 0.0],
                    size: [2.2, 1.1, 1.4],
                    yaw_deg: 0.0,
                    is_hidden_volume: false,
                    notes: "Focal covenant altar".to_string(),
                },
                SpatialElement {
                    id: "el_ridge_rock".to_string(),
                    name: "Eastern Outcrop".to_string(),
                    kind: SpatialElementKind::Landmark,
                    position: [4.5, 0.0, -3.0],
                    size: [3.0, 2.4, 2.5],
                    yaw_deg: 22.0,
                    is_hidden_volume: false,
                    notes: "Horizon continuity anchor".to_string(),
                },
            ],
            reference_images: Vec::new(),
        },
        SpatialSet {
            id: "set_vineyard_tent".to_string(),
            name: "Vineyard Shelter".to_string(),
            description: "Woven goat-hair shelter with shadowed interior behind doorway"
                .to_string(),
            ground_y: 0.0,
            elements: vec![
                SpatialElement {
                    id: "el_shelter".to_string(),
                    name: "Goat-Hair Shelter".to_string(),
                    kind: SpatialElementKind::Shelter,
                    position: [0.0, 0.0, -2.5],
                    size: [5.0, 2.8, 4.0],
                    yaw_deg: 0.0,
                    is_hidden_volume: false,
                    notes: "Main canvas enclosure".to_string(),
                },
                SpatialElement {
                    id: "el_doorway".to_string(),
                    name: "South Entry Flap".to_string(),
                    kind: SpatialElementKind::Doorway,
                    position: [0.0, 0.0, -0.5],
                    size: [1.3, 2.1, 0.25],
                    yaw_deg: 0.0,
                    is_hidden_volume: false,
                    notes: "Narrow passage for cloak walk".to_string(),
                },
                SpatialElement {
                    id: "el_interior_hidden".to_string(),
                    name: "Interior Occlusion Zone".to_string(),
                    kind: SpatialElementKind::OcclusionVolume,
                    position: [0.0, 0.0, -3.2],
                    size: [2.6, 1.6, 1.8],
                    yaw_deg: 0.0,
                    is_hidden_volume: true,
                    notes: "Zero-exposure interior volume behind doorway".to_string(),
                },
            ],
            reference_images: Vec::new(),
        },
    ]
}

fn sample_project_with_blocking() -> ProjectV4 {
    let mut routed = BTreeMap::new();
    routed.insert("chr_noah".to_string(), "front".to_string());
    routed.insert("chr_shem".to_string(), "left".to_string());

    let mut stage_blocking = ShotBlocking::default_stage(Some("set_altar_ridge".to_string()));
    stage_blocking.characters.push(CharacterPlacement {
        character_id: "chr_noah".to_string(),
        label: "Noah".to_string(),
        start_pos: [-0.8, 0.0, 1.2],
        start_yaw_deg: 15.0,
        start_pose: PosePreset::LookingUp,
        end_pos: [-0.7, 0.0, 1.1],
        end_yaw_deg: 20.0,
        end_pose: PosePreset::Proclaiming,
        custom_pose_note: String::new(),
        height_m: 1.78,
        body_width_m: 0.50,
        is_speaking: true,
        ..CharacterPlacement::default()
    });
    stage_blocking.lighting = LightingRig {
        sun_azimuth_deg: 150.0,
        sun_elevation_deg: 24.0,
        mood: "post-storm golden break".to_string(),
        rainbow_arc: true,
        rainbow_mode: Some("full".to_string()),
    };

    let blender_blocking = ShotBlocking {
        mode: GuidanceMode::Blender3D,
        set_id: Some("set_vineyard_tent".to_string()),
        characters: vec![
            CharacterPlacement {
                character_id: "chr_shem".to_string(),
                label: "Shem".to_string(),
                start_pos: [-0.45, 0.0, 1.4],
                start_yaw_deg: 0.0,
                start_pose: PosePreset::WalkingBackwardCloak,
                end_pos: [-0.35, 0.0, -0.3],
                end_yaw_deg: 0.0,
                end_pose: PosePreset::WalkingBackwardCloak,
                custom_pose_note: "Holding cloak over both shoulders".to_string(),
                ..CharacterPlacement::default()
            },
            CharacterPlacement {
                character_id: "chr_japheth".to_string(),
                label: "Japheth".to_string(),
                start_pos: [0.45, 0.0, 1.4],
                start_yaw_deg: 0.0,
                start_pose: PosePreset::WalkingBackwardCloak,
                end_pos: [0.35, 0.0, -0.3],
                end_yaw_deg: 0.0,
                end_pose: PosePreset::WalkingBackwardCloak,
                ..CharacterPlacement::default()
            },
        ],
        camera: CameraRig {
            start_pos: [1.8, 1.55, 4.2],
            start_look_at: [0.0, 1.35, -0.5],
            end_pos: [1.4, 1.55, 3.6],
            end_look_at: [0.0, 1.35, -0.5],
            focal_mm: 50.0,
        },
        lighting: LightingRig {
            sun_azimuth_deg: 210.0,
            sun_elevation_deg: 16.0,
            mood: "late afternoon amber".to_string(),
            rainbow_arc: false,
            rainbow_mode: None,
        },
        props: Vec::new(),
        animatic_2d: Animatic2DSpec {
            keyframes: vec![
                fref("blocking/s2_kf01.png", "sha_kf01"),
                fref("blocking/s2_kf02.png", "sha_kf02"),
            ],
            external_clip: Some(fref("blocking/s2_ref.mp4", "sha_ref")),
            rendered_animatic: Some(fref("blocking/s2_animatic.mp4", "sha_anim")),
            motion_pan_zoom: true,
        },
        passes: BlockingPassOutputs {
            blend_file: Some(fref("blocking/s2/scene.blend", "sha_blend")),
            viewport_png: Some(fref("blocking/s2/viewport.png", "sha_vp")),
            depth_png: Some(fref("blocking/s2/depth.png", "sha_depth")),
            pose_png: Some(fref("blocking/s2/pose.png", "sha_pose")),
            end_viewport_png: Some(fref("blocking/s2/viewport_end.png", "sha_vp_end")),
            end_depth_png: Some(fref("blocking/s2/depth_end.png", "sha_depth_end")),
            end_pose_png: Some(fref("blocking/s2/pose_end.png", "sha_pose_end")),
            routed_sheet_views: routed,
        },
        override_geometry_gate: false,
        notes: "Strict doorway occlusion required".to_string(),
    };

    ProjectV4 {
        schema: SCHEMA_PROJECT_V4.to_string(),
        chapter: Chapter {
            schema: SCHEMA_PROJECT_V4.to_string(),
            id: "gen_09".to_string(),
            title: "Covenant & Vineyard".to_string(),
            fps: 24,
            width: 1344,
            height: 768,
            shot_ids: vec!["s1".to_string(), "s2".to_string(), "s3".to_string()],
            bgm_regions: vec![],
            bgm_candidates: Vec::new(),
            selected_bgm_candidate_id: None,
            script: Vec::new(),
            bgm_mix: None,
            bgm_dips: Vec::new(),
        },
        lines: vec![],
        shots: vec![
            Shot {
                id: "s1".to_string(),
                title: "Rainbow Covenant".to_string(),
                direction: "Noah looks up by the stone altar".to_string(),
                duration_frames: 96,
                lines: vec![],
                sheet_ids: vec![],
                selected_take_id: None,
                approved_take_id: None,
                quality_tier: QualityTier::Highlight,
                blocking: Some(stage_blocking),
                first_frames: Vec::new(),
                selected_first_frame_id: None,
                approved_first_frame_id: None,
                no_first_frame: false,
                part_label: None,
                act_label: None,
            },
            Shot {
                id: "s2".to_string(),
                title: "Cloak Walk".to_string(),
                direction: "Shem and Japheth walk backward into shelter".to_string(),
                duration_frames: 120,
                lines: vec![],
                sheet_ids: vec![],
                selected_take_id: None,
                approved_take_id: None,
                quality_tier: QualityTier::Highlight,
                blocking: Some(blender_blocking),
                first_frames: Vec::new(),
                selected_first_frame_id: None,
                approved_first_frame_id: None,
                no_first_frame: false,
                part_label: None,
                act_label: None,
            },
            Shot {
                id: "s3".to_string(),
                title: "Altar Reprise".to_string(),
                direction: "Wide shot returning to the same altar ridge set".to_string(),
                duration_frames: 72,
                lines: vec![],
                sheet_ids: vec![],
                selected_take_id: None,
                approved_take_id: None,
                quality_tier: QualityTier::Standard,
                blocking: Some(ShotBlocking::default_stage(Some(
                    "set_altar_ridge".to_string(),
                ))),
                first_frames: Vec::new(),
                selected_first_frame_id: None,
                approved_first_frame_id: None,
                no_first_frame: false,
                part_label: None,
                act_label: None,
            },
        ],
        takes: vec![],
        repairs: vec![],
        sheets: vec![],
        sets: altar_and_tent_sets(),
        objects: Vec::new(),
    }
}

#[test]
fn round_trip_serialization_and_atomic_disk_io() {
    let dir = temp_dir("round_trip");
    let path = dir.join(PROJECT_V4_FILENAME);

    let original = sample_project_with_blocking();
    original.validate().expect("project validates");

    let json = serde_json::to_string_pretty(&original).expect("serialize");
    assert!(!contains_middle_dot(&json));
    let decoded: ProjectV4 = serde_json::from_str(&json).expect("deserialize");
    assert_eq!(original, decoded);

    original.save_atomic(&path).expect("save_atomic");
    let loaded = ProjectV4::load(&path).expect("load");
    assert_eq!(original, loaded);

    // Check defaults on CharacterPlacement, CameraRig, LightingRig
    let def_char = CharacterPlacement::default();
    assert_eq!(def_char.height_m, 1.72);
    assert_eq!(def_char.body_width_m, 0.48);
    assert_eq!(def_char.start_pose, PosePreset::Standing);
    assert_eq!(def_char.end_pose, PosePreset::Standing);

    let def_cam = CameraRig::default();
    assert_eq!(def_cam.start_pos, [0.0, 1.6, 5.0]);
    assert_eq!(def_cam.start_look_at, [0.0, 1.4, 0.0]);
    assert_eq!(def_cam.focal_mm, 35.0);

    let def_light = LightingRig::default();
    assert_eq!(def_light.sun_azimuth_deg, 145.0);
    assert_eq!(def_light.sun_elevation_deg, 28.0);
    assert!(!def_light.rainbow_arc);

    // Partial JSON deserialization fills exact non-zero defaults
    let partial_char: CharacterPlacement =
        serde_json::from_str(r#"{"character_id":"chr_noah"}"#).expect("partial char");
    assert_eq!(partial_char.height_m, 1.72);
    assert_eq!(partial_char.body_width_m, 0.48);
    assert_eq!(partial_char.start_pose, PosePreset::Standing);

    let partial_cam: CameraRig = serde_json::from_str(r#"{}"#).expect("partial cam");
    assert_eq!(partial_cam.focal_mm, 35.0);
    assert_eq!(partial_cam.start_pos, [0.0, 1.6, 5.0]);
    assert_eq!(partial_cam.start_look_at, [0.0, 1.4, 0.0]);

    let partial_light: LightingRig = serde_json::from_str(r#"{}"#).expect("partial light");
    assert_eq!(partial_light.sun_azimuth_deg, 145.0);
    assert_eq!(partial_light.sun_elevation_deg, 28.0);
}

#[test]
fn legacy_v4_project_without_sets_or_blocking_loads_and_omits_empty_fields() {
    let legacy_json = r#"{
        "schema": "vcue.project/v4",
        "chapter": {
            "schema": "vcue.project/v4",
            "id": "gen_09",
            "title": "Legacy Chapter",
            "fps": 24,
            "width": 1280,
            "height": 720,
            "shot_ids": ["s1"],
            "bgm_regions": []
        },
        "lines": [],
        "shots": [
            {
                "id": "s1",
                "title": "Legacy Shot",
                "direction": "Plain prompt shot",
                "duration_frames": 96,
                "lines": [],
                "sheet_ids": [],
                "selected_take_id": null,
                "approved_take_id": null,
                "quality_tier": "standard"
            }
        ],
        "takes": [],
        "repairs": [],
        "sheets": []
    }"#;

    let project: ProjectV4 = serde_json::from_str(legacy_json).expect("legacy project loads");
    project.validate().expect("legacy project validates");
    assert!(project.sets.is_empty());
    assert!(project.set("any").is_none());
    assert_eq!(project.shot("s1").unwrap().blocking, None);

    // Re-serializing must omit empty `sets` and `blocking: None` for zero diff noise on legacy projects
    let reserialized = serde_json::to_string(&project).expect("reserialize");
    assert!(!reserialized.contains("\"sets\""));
    assert!(!reserialized.contains("\"blocking\""));
}

#[test]
fn escalation_progression_and_enum_helpers() {
    assert_eq!(GuidanceMode::default(), GuidanceMode::None);

    let chain = [
        GuidanceMode::None,
        GuidanceMode::Animatic2D,
        GuidanceMode::Stage3D,
        GuidanceMode::Blender3D,
    ];
    assert_eq!(GuidanceMode::ALL, chain);

    let mut cur = GuidanceMode::None;
    let mut visited = vec![cur];
    while let Some(next) = cur.escalate() {
        assert!(next.rank() > cur.rank());
        assert!(next > cur);
        visited.push(next);
        cur = next;
    }
    assert_eq!(visited, chain);
    assert_eq!(GuidanceMode::Blender3D.escalate(), None);

    // Every mode has distinct non-empty label_key and clean snake_case serde round-trip
    for mode in GuidanceMode::ALL {
        assert!(mode.label_key().starts_with("blocking.mode."));
        let serialized = serde_json::to_string(&mode).expect("serialize mode");
        let parsed: GuidanceMode = serde_json::from_str(&serialized).expect("parse mode");
        assert_eq!(parsed, mode);
    }
    assert_eq!(
        serde_json::to_string(&GuidanceMode::Animatic2D).unwrap(),
        "\"animatic_2d\""
    );
    assert_eq!(
        serde_json::to_string(&GuidanceMode::Stage3D).unwrap(),
        "\"stage_3d\""
    );
    assert_eq!(
        serde_json::to_string(&GuidanceMode::Blender3D).unwrap(),
        "\"blender_3d\""
    );
    // Serde mechanical snake_case aliases are also accepted on read
    assert_eq!(
        serde_json::from_str::<GuidanceMode>("\"animatic2_d\"").unwrap(),
        GuidanceMode::Animatic2D
    );
    assert_eq!(
        serde_json::from_str::<GuidanceMode>("\"stage3_d\"").unwrap(),
        GuidanceMode::Stage3D
    );
    assert_eq!(
        serde_json::from_str::<GuidanceMode>("\"blender3_d\"").unwrap(),
        GuidanceMode::Blender3D
    );

    // PosePreset helpers cover all 8 variants
    assert_eq!(PosePreset::default(), PosePreset::Standing);
    let presets = PosePreset::all_presets();
    assert_eq!(presets.len(), 8);
    for preset in presets {
        assert!(!preset.description().is_empty());
        let json = serde_json::to_string(preset).expect("serialize pose");
        assert_eq!(json, format!("\"{}\"", preset.as_str()));
        let back: PosePreset = serde_json::from_str(&json).expect("deserialize pose");
        assert_eq!(back, *preset);
    }

    // SpatialElementKind covers all 7 variants
    let kinds = [
        SpatialElementKind::Architecture,
        SpatialElementKind::Doorway,
        SpatialElementKind::Prop,
        SpatialElementKind::Altar,
        SpatialElementKind::Shelter,
        SpatialElementKind::OcclusionVolume,
        SpatialElementKind::Landmark,
    ];
    for kind in kinds {
        let json = serde_json::to_string(&kind).expect("serialize kind");
        assert_eq!(json, format!("\"{}\"", kind.as_str()));
        let back: SpatialElementKind = serde_json::from_str(&json).expect("deserialize kind");
        assert_eq!(back, kind);
    }

    // Shot progression None -> Animatic2D -> Stage3D -> Blender3D
    let mut blocking = ShotBlocking::default();
    assert_eq!(blocking.mode, GuidanceMode::None);
    assert_eq!(blocking.camera.start_pos, [0.0, 1.6, 5.0]);
    assert_eq!(blocking.camera.start_look_at, [0.0, 1.4, 0.0]);

    blocking.mode = blocking.mode.escalate().unwrap();
    assert_eq!(blocking.mode, GuidanceMode::Animatic2D);
    blocking.animatic_2d.motion_pan_zoom = true;
    blocking
        .animatic_2d
        .keyframes
        .push(fref("blocking/kf1.png", "sha_kf1"));

    blocking.mode = blocking.mode.escalate().unwrap();
    assert_eq!(blocking.mode, GuidanceMode::Stage3D);
    blocking.set_id = Some("set_altar_ridge".to_string());

    blocking.mode = blocking.mode.escalate().unwrap();
    assert_eq!(blocking.mode, GuidanceMode::Blender3D);
    blocking.passes.blend_file = Some(fref("blocking/scene.blend", "sha_scene"));
    assert_eq!(blocking.mode.escalate(), None);
}

#[test]
fn shared_spatial_set_lookup_across_multiple_shots() {
    let mut project = sample_project_with_blocking();

    // Shots s1 and s3 both reference shared set "set_altar_ridge"
    let s1_set_id = project
        .shot("s1")
        .unwrap()
        .blocking
        .as_ref()
        .unwrap()
        .set_id
        .clone()
        .unwrap();
    let s3_set_id = project
        .shot("s3")
        .unwrap()
        .blocking
        .as_ref()
        .unwrap()
        .set_id
        .clone()
        .unwrap();
    assert_eq!(s1_set_id, "set_altar_ridge");
    assert_eq!(s3_set_id, "set_altar_ridge");

    let shared_set = project.set(&s1_set_id).expect("shared set found");
    assert_eq!(shared_set.name, "Altar Ridge");
    assert_eq!(shared_set.elements.len(), 2);
    assert_eq!(
        shared_set.element("el_altar").unwrap().kind,
        SpatialElementKind::Altar
    );

    // Mutating the shared set updates what both s1 and s3 resolve
    project.set_mut("set_altar_ridge").unwrap().ground_y = 0.25;
    assert_eq!(project.set(&s1_set_id).unwrap().ground_y, 0.25);
    assert_eq!(project.set(&s3_set_id).unwrap().ground_y, 0.25);

    // Shot s2 resolves the vineyard shelter set with its hidden occlusion volume
    let s2_set_id = project
        .shot("s2")
        .unwrap()
        .blocking
        .as_ref()
        .unwrap()
        .set_id
        .as_deref()
        .unwrap();
    let shelter_set = project.set(s2_set_id).expect("shelter set found");
    let hidden = shelter_set
        .element("el_interior_hidden")
        .expect("hidden volume");
    assert!(hidden.is_hidden_volume);
    assert_eq!(hidden.kind, SpatialElementKind::OcclusionVolume);
    assert!(project.set("set_nonexistent").is_none());
}
