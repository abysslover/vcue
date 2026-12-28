use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use vcue_block::{
    build_and_render_blender_passes, BlenderCharacter, BlenderLayoutReport, BlenderProp,
    BlenderSceneSpec, BlenderSetElement,
};

static V5B_SEQ: AtomicU64 = AtomicU64::new(1);

struct TempDirGuard(PathBuf);

impl TempDirGuard {
    fn new(prefix: &str) -> Self {
        let seq = V5B_SEQ.fetch_add(1, Ordering::Relaxed);
        let dir = std::env::temp_dir().join(format!("{prefix}_{}_{}", std::process::id(), seq));
        fs::create_dir_all(&dir).expect("create temp dir");
        Self(dir)
    }

    fn path(&self) -> &Path {
        &self.0
    }
}

impl Drop for TempDirGuard {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn bones_from(pairs: &[(&str, [f32; 3])]) -> BTreeMap<String, [f32; 3]> {
    pairs.iter().map(|(k, v)| ((*k).to_string(), *v)).collect()
}

fn pose_crouch_bones() -> BTreeMap<String, [f32; 3]> {
    bones_from(&[
        ("Hips", [8.0, 0.0, 0.0]),
        ("Spine", [20.0, 0.0, 0.0]),
        ("Chest", [15.0, 0.0, 0.0]),
        ("Neck", [-10.0, 0.0, 0.0]),
        ("LeftUpperLeg", [-100.0, 0.0, 8.0]),
        ("RightUpperLeg", [-100.0, 0.0, -8.0]),
        ("LeftLowerLeg", [125.0, 0.0, 0.0]),
        ("RightLowerLeg", [125.0, 0.0, 0.0]),
        ("LeftFoot", [-33.0, 0.0, 0.0]),
        ("RightFoot", [-33.0, 0.0, 0.0]),
    ])
}

fn pose_bow_down_bones() -> BTreeMap<String, [f32; 3]> {
    bones_from(&[
        ("Hips", [62.0, 0.0, 0.0]),
        ("Spine", [40.0, 0.0, 0.0]),
        ("Chest", [40.0, 0.0, 0.0]),
        ("Neck", [14.0, 0.0, 0.0]),
        ("Head", [8.0, 0.0, 0.0]),
        ("LeftUpperLeg", [-34.0, 0.0, 0.0]),
        ("RightUpperLeg", [-34.0, 0.0, 0.0]),
        ("LeftLowerLeg", [64.0, 0.0, 0.0]),
        ("RightLowerLeg", [64.0, 0.0, 0.0]),
        ("LeftUpperArm", [-170.0, 0.0, 18.0]),
        ("RightUpperArm", [-170.0, 0.0, -18.0]),
        ("LeftLowerArm", [-50.0, 0.0, 0.0]),
        ("RightLowerArm", [-50.0, 0.0, 0.0]),
    ])
}

fn pose_sit_doze_bones() -> BTreeMap<String, [f32; 3]> {
    bones_from(&[
        ("Hips", [-18.0, 0.0, 0.0]),
        ("Spine", [30.0, 0.0, 0.0]),
        ("Chest", [16.0, 0.0, 0.0]),
        ("Neck", [26.0, 0.0, 0.0]),
        ("Head", [22.0, 0.0, 0.0]),
        ("LeftUpperLeg", [-118.0, 0.0, 12.0]),
        ("RightUpperLeg", [-118.0, 0.0, -12.0]),
        ("LeftLowerLeg", [84.0, 0.0, 0.0]),
        ("RightLowerLeg", [84.0, 0.0, 0.0]),
        ("LeftFoot", [52.0, 0.0, 0.0]),
        ("RightFoot", [52.0, 0.0, 0.0]),
    ])
}

#[test]
fn blender_scene_spec_serializes_pose_bones_props_gable_and_rainbow() {
    let spec = BlenderSceneSpec {
        shot_id: "synth_v5b".to_string(),
        ground_y: 0.0,
        elements: vec![BlenderSetElement {
            id: "reed_roof_gable".to_string(),
            name: "Reed Gable Roof".to_string(),
            kind: "gable_roof".to_string(),
            position: [0.0, 0.5, -2.5],
            size: [5.4, 2.5, 5.4],
            yaw_deg: 0.0,
            is_hidden_volume: false,
        }],
        characters: vec![BlenderCharacter {
            id: "chr_test".to_string(),
            label: "Test".to_string(),
            pos: [0.0, 0.0, 0.0],
            yaw_deg: 0.0,
            pose: "custom".to_string(),
            height_m: 1.82,
            pose_name: Some("crouch".to_string()),
            pose_bones_deg: pose_crouch_bones(),
            ground_contacts: vec!["LeftFoot".to_string(), "RightFoot".to_string()],
            head_drop_m: Some(0.60),
            ..BlenderCharacter::default()
        }],
        props: vec![BlenderProp {
            id: "prop_bowl".to_string(),
            label: "Bowl".to_string(),
            pos_m: Some([0.4, 0.0, 0.5]),
            size_m: [0.15, 0.1, 0.15],
            yaw_deg: 0.0,
            color_rgb: Some([144, 100, 74]),
            attach: Vec::new(),
            support: Some("ground".to_string()),
        }],
        camera_pos: [0.0, 1.4, 5.0],
        camera_look_at: [0.0, 1.1, 0.0],
        end_camera_pos: None,
        end_camera_look_at: None,
        focal_mm: 35.0,
        sun_azimuth_deg: 270.0,
        sun_elevation_deg: 20.0,
        rainbow_enabled: true,
        rainbow_mode: Some("full".to_string()),
        width: 320,
        height: 180,
    };
    let raw = serde_json::to_string(&spec).expect("serialize spec");
    let back: BlenderSceneSpec = serde_json::from_str(&raw).expect("deserialize spec");
    assert_eq!(back, spec);
    assert!(raw.contains("pose_bones_deg"));
    assert!(raw.contains("rainbow_enabled"));
    assert!(raw.contains("gable_roof"));
}

#[test]
fn real_blender_articulated_poses_drop_head_and_render_gable_props_rainbow() {
    let bin = std::env::var("VCUE_TEST_BLENDER")
        .ok()
        .filter(|s| !s.trim().is_empty())
        .or_else(|| std::env::var("VCUE_BLENDER").ok().filter(|s| !s.trim().is_empty()));
    let Some(blender_str) = bin else {
        return;
    };
    let blender = PathBuf::from(blender_str.trim());
    assert!(blender.is_file(), "invalid blender binary: {}", blender.display());

    let dir = TempDirGuard::new("vcue_v5b_poses_e2e");
    let spec = BlenderSceneSpec {
        shot_id: "v5b_pose_compare".to_string(),
        ground_y: 0.0,
        elements: vec![
            BlenderSetElement {
                id: "reed_roof_gable".to_string(),
                name: "Reed Gable Roof".to_string(),
                kind: "gable_roof".to_string(),
                position: [0.0, 0.5, -5.0],
                size: [5.4, 2.5, 5.4],
                yaw_deg: 0.0,
                is_hidden_volume: false,
            },
            BlenderSetElement {
                id: "door".to_string(),
                name: "Door".to_string(),
                kind: "doorway".to_string(),
                position: [0.0, 0.0, -2.5],
                size: [1.6, 1.8, 0.25],
                yaw_deg: 0.0,
                is_hidden_volume: false,
            },
        ],
        characters: vec![
            BlenderCharacter {
                id: "p_stand".to_string(),
                label: "Stand".to_string(),
                pos: [-2.4, 0.0, 0.0],
                yaw_deg: 0.0,
                pose: "standing".to_string(),
                height_m: 1.82,
                pose_name: Some("stand".to_string()),
                pose_bones_deg: bones_from(&[("LeftUpperArm", [0.0, 0.0, 5.0])]),
                ground_contacts: vec!["LeftFoot".to_string(), "RightFoot".to_string()],
                head_drop_m: Some(0.0),
                ..BlenderCharacter::default()
            },
            BlenderCharacter {
                id: "p_crouch".to_string(),
                label: "Crouch".to_string(),
                pos: [-0.8, 0.0, 0.0],
                yaw_deg: 0.0,
                pose: "custom".to_string(),
                height_m: 1.82,
                pose_name: Some("crouch".to_string()),
                pose_bones_deg: pose_crouch_bones(),
                ground_contacts: vec!["LeftFoot".to_string(), "RightFoot".to_string()],
                head_drop_m: Some(0.60),
                ..BlenderCharacter::default()
            },
            BlenderCharacter {
                id: "p_sit_doze".to_string(),
                label: "SitDoze".to_string(),
                pos: [0.8, 0.0, 0.0],
                yaw_deg: 0.0,
                pose: "custom".to_string(),
                height_m: 1.82,
                pose_name: Some("sit_doze".to_string()),
                pose_bones_deg: pose_sit_doze_bones(),
                ground_contacts: vec!["Hips".to_string(), "LeftFoot".to_string(), "RightFoot".to_string()],
                head_drop_m: Some(1.02),
                ..BlenderCharacter::default()
            },
            BlenderCharacter {
                id: "p_bow_down".to_string(),
                label: "BowDown".to_string(),
                pos: [2.4, 0.0, 0.0],
                yaw_deg: 0.0,
                pose: "custom".to_string(),
                height_m: 1.82,
                pose_name: Some("bow_down".to_string()),
                pose_bones_deg: pose_bow_down_bones(),
                ground_contacts: vec!["LeftLowerLeg".to_string(), "RightLowerLeg".to_string(), "Head".to_string()],
                head_drop_m: Some(1.35),
                ..BlenderCharacter::default()
            },
        ],
        props: vec![
            BlenderProp {
                id: "prop_wine_bowl".to_string(),
                label: "Bowl".to_string(),
                pos_m: Some([0.0, 0.0, 1.2]),
                size_m: [0.20, 0.14, 0.20],
                yaw_deg: 0.0,
                color_rgb: Some([144, 100, 74]),
                attach: Vec::new(),
                support: Some("ground".to_string()),
            },
            BlenderProp {
                id: "prop_hemp_cloak".to_string(),
                label: "Cloak".to_string(),
                pos_m: None,
                size_m: [1.4, 0.05, 1.8],
                yaw_deg: 0.0,
                color_rgb: Some([174, 152, 122]),
                attach: vec!["p_stand:shoulders".to_string(), "p_crouch:shoulders".to_string()],
                support: Some("shoulders".to_string()),
            },
        ],
        camera_pos: [0.0, 1.5, 7.5],
        camera_look_at: [0.0, 1.0, 0.0],
        end_camera_pos: None,
        end_camera_look_at: None,
        focal_mm: 28.0,
        sun_azimuth_deg: 180.0,
        sun_elevation_deg: 18.0,
        rainbow_enabled: true,
        rainbow_mode: Some("full".to_string()),
        width: 320,
        height: 180,
    };

    let art = build_and_render_blender_passes(
        &blender,
        &spec,
        &dir.path().join("scene.blend"),
        &dir.path().join("vp.png"),
        &dir.path().join("dp.png"),
        &dir.path().join("po.png"),
    )
    .expect("render articulated V5b scene");

    let layout_path = art.layout_json.expect("layout_json emitted");
    let layout: BlenderLayoutReport =
        serde_json::from_str(&fs::read_to_string(&layout_path).expect("read layout json"))
            .expect("parse layout json");
    assert_eq!(layout.people.len(), 4);

    let by_id = |id: &str| layout.people.iter().find(|p| p.id == id).unwrap();
    let stand = by_id("p_stand");
    let crouch = by_id("p_crouch");
    let sit = by_id("p_sit_doze");
    let bow = by_id("p_bow_down");

    for p in [stand, crouch, sit, bow] {
        assert!(p.in_frame, "{} should be in frame", p.id);
        assert!(
            p.min_body_y.abs() < 0.015,
            "{} must be grounded at y=0, got min_body_y={}",
            p.id,
            p.min_body_y
        );
    }

    // Verify genuine articulated head drops vs standing
    assert!(
        stand.head_world_max_y - crouch.head_world_max_y > 0.40,
        "crouch head ({:.2}m) must drop >0.40m below stand ({:.2}m)",
        crouch.head_world_max_y,
        stand.head_world_max_y
    );
    assert!(
        stand.head_world_max_y - sit.head_world_max_y > 0.65,
        "sit_doze head ({:.2}m) must drop >0.65m below stand ({:.2}m)",
        sit.head_world_max_y,
        stand.head_world_max_y
    );
    assert!(
        stand.head_world_max_y - bow.head_world_max_y > 1.00,
        "bow_down head ({:.2}m) must drop >1.00m below stand ({:.2}m)",
        bow.head_world_max_y,
        stand.head_world_max_y
    );

    // Verify screen-space head Y drops cleanly in projected pixels too
    let stand_cy = {
        let b = stand.head_bbox_px.unwrap();
        0.5 * (b[1] + b[3])
    };
    let bow_cy = {
        let b = bow.head_bbox_px.unwrap();
        0.5 * (b[1] + b[3])
    };
    assert!(
        bow_cy > stand_cy + 30.0,
        "bow_down screen head Y ({bow_cy:.1}) must be lower on screen than stand ({stand_cy:.1})"
    );
}
