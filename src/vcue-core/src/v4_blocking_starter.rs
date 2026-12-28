//! Starter 3D spatial set elements and per-shot `ShotBlocking` presets used when
//! auto-importing structured Markdown plans (such as Genesis Chapter 9 Section 3 sets).

use std::collections::BTreeMap;
use vcue_model::{
    CameraRig, CharacterPlacement, GuidanceMode, LightingRig, PosePreset, Sheet, Shot, ShotBlocking,
    SpatialElement, SpatialElementKind, SpatialSet,
};

pub(crate) fn build_starter_set_elements(
    set_id: &str,
    name: &str,
    desc: &str,
) -> Vec<SpatialElement> {
    let corpus = format!("{set_id} {name} {desc}").to_ascii_lowercase();
    let is_shelter = corpus.contains("shelter")
        || corpus.contains("vineyard")
        || corpus.contains("tent")
        || corpus.contains("hut")
        || corpus.contains("house")
        || corpus.contains("막사")
        || corpus.contains("장막")
        || corpus.contains("포도");
    let is_altar = corpus.contains("altar")
        || corpus.contains("제단")
        || corpus.contains("valley")
        || corpus.contains("mountain")
        || corpus.contains("언덕");

    if is_shelter {
        vec![
            SpatialElement {
                id: "shelter_main".to_string(),
                name: "Timber Shelter".to_string(),
                kind: SpatialElementKind::Shelter,
                position: [0.0, 0.0, -4.2],
                size: [5.0, 3.0, 4.0],
                yaw_deg: 0.0,
                is_hidden_volume: false,
                notes: "Exterior timber shelter walls".to_string(),
            },
            SpatialElement {
                id: "shelter_doorway".to_string(),
                name: "Shelter Doorway".to_string(),
                kind: SpatialElementKind::Doorway,
                position: [0.0, 0.0, -2.2],
                size: [1.6, 2.2, 0.3],
                yaw_deg: 0.0,
                is_hidden_volume: false,
                notes: "Main doorway opening wide enough for two side-by-side characters"
                    .to_string(),
            },
            SpatialElement {
                id: "shelter_interior_hidden".to_string(),
                name: "Hidden Interior Volume".to_string(),
                kind: SpatialElementKind::OcclusionVolume,
                position: [0.0, 0.0, -5.0],
                size: [3.0, 1.6, 1.8],
                yaw_deg: 0.0,
                is_hidden_volume: true,
                notes: "Zero-exposure interior volume behind doorway".to_string(),
            },
            SpatialElement {
                id: "vineyard_prop".to_string(),
                name: "Vineyard Trellis & Vessels".to_string(),
                kind: SpatialElementKind::Prop,
                position: [-3.2, 0.0, -1.5],
                size: [2.2, 1.4, 0.8],
                yaw_deg: 15.0,
                is_hidden_volume: false,
                notes: "Hillside grapevines and earthenware vessels".to_string(),
            },
        ]
    } else if is_altar {
        vec![
            SpatialElement {
                id: "stone_altar".to_string(),
                name: "Field-Stone Altar".to_string(),
                kind: SpatialElementKind::Altar,
                position: [0.0, 0.0, -3.5],
                size: [2.2, 1.1, 1.4],
                yaw_deg: 0.0,
                is_hidden_volume: false,
                notes: "Natural field-stone altar".to_string(),
            },
            SpatialElement {
                id: "valley_ridge".to_string(),
                name: "Mountain Valley Ridge".to_string(),
                kind: SpatialElementKind::Landmark,
                position: [0.0, 0.0, -14.0],
                size: [16.0, 4.2, 3.5],
                yaw_deg: 0.0,
                is_hidden_volume: false,
                notes: "Distant horizon valley landmark".to_string(),
            },
        ]
    } else {
        vec![
            SpatialElement {
                id: "landmark_main".to_string(),
                name: format!("{name} Landmark"),
                kind: SpatialElementKind::Landmark,
                position: [0.0, 0.0, -5.0],
                size: [3.0, 2.0, 1.5],
                yaw_deg: 0.0,
                is_hidden_volume: false,
                notes: desc.to_string(),
            },
            SpatialElement {
                id: "prop_fg".to_string(),
                name: "Foreground Prop".to_string(),
                kind: SpatialElementKind::Prop,
                position: [2.2, 0.0, -2.0],
                size: [1.0, 0.9, 1.0],
                yaw_deg: 0.0,
                is_hidden_volume: false,
                notes: "Starter foreground prop".to_string(),
            },
        ]
    }
}

fn infer_starter_pose(corpus: &str) -> PosePreset {
    if corpus.contains("walk backward")
        || corpus.contains("walking backward")
        || corpus.contains("뒷걸음")
    {
        PosePreset::WalkingBackwardCloak
    } else if corpus.contains("rainbow")
        || corpus.contains("무지개")
        || corpus.contains("looking up")
        || corpus.contains("하늘")
    {
        PosePreset::LookingUp
    } else if corpus.contains("950")
        || corpus.contains("임종")
        || corpus.contains("twilight")
        || corpus.contains("resting")
    {
        PosePreset::RestingAged
    } else if corpus.contains("proclaim")
        || corpus.contains("선포")
        || corpus.contains("blessing")
        || corpus.contains("축복")
    {
        PosePreset::Proclaiming
    } else if corpus.contains("kneel") || corpus.contains("무릎") || corpus.contains("경건") {
        PosePreset::Kneeling
    } else if corpus.contains("sit") || corpus.contains("seated") || corpus.contains("앉") {
        PosePreset::Sitting
    } else {
        PosePreset::Standing
    }
}

fn match_starter_set_id(corpus: &str, sets: &[SpatialSet]) -> Option<String> {
    if sets.is_empty() {
        return None;
    }
    let wants_shelter = corpus.contains("vineyard")
        || corpus.contains("shelter")
        || corpus.contains("tent")
        || corpus.contains("cloak")
        || corpus.contains("backward")
        || corpus.contains("포도")
        || corpus.contains("막사")
        || corpus.contains("장막")
        || corpus.contains("뒷걸음")
        || corpus.contains("덮어");
    let wants_altar = corpus.contains("altar")
        || corpus.contains("rainbow")
        || corpus.contains("covenant")
        || corpus.contains("제단")
        || corpus.contains("무지개")
        || corpus.contains("언약")
        || corpus.contains("새 땅");

    if wants_shelter {
        if let Some(s) = sets.iter().find(|s| {
            let k = format!("{} {} {}", s.id, s.name, s.description).to_ascii_lowercase();
            k.contains("vineyard")
                || k.contains("shelter")
                || k.contains("tent")
                || k.contains("막사")
                || k.contains("포도")
        }) {
            return Some(s.id.clone());
        }
    }
    if wants_altar {
        if let Some(s) = sets.iter().find(|s| {
            let k = format!("{} {} {}", s.id, s.name, s.description).to_ascii_lowercase();
            k.contains("altar") || k.contains("제단") || k.contains("valley")
        }) {
            return Some(s.id.clone());
        }
    }
    sets.first().map(|s| s.id.clone())
}

pub(crate) fn build_starter_shot_blocking(
    shot: &Shot,
    sheets: &[Sheet],
    line_speakers: &BTreeMap<&str, &str>,
    sets: &[SpatialSet],
) -> ShotBlocking {
    let corpus = format!("{} {}", shot.title, shot.direction).to_ascii_lowercase();
    let set_id = match_starter_set_id(&corpus, sets);
    let ground_y = set_id
        .as_deref()
        .and_then(|id| sets.iter().find(|s| s.id == id))
        .map(|s| s.ground_y)
        .unwrap_or(0.0);
    let pose = infer_starter_pose(&corpus);
    let is_backward = pose == PosePreset::WalkingBackwardCloak;
    let rainbow_arc = corpus.contains("rainbow") || corpus.contains("무지개");

    let active_speakers: Vec<String> = shot
        .lines
        .iter()
        .filter_map(|lr| line_speakers.get(lr.line_id.as_str()).copied())
        .map(|s| s.to_ascii_lowercase())
        .collect();

    let count = shot.sheet_ids.len();
    let mut characters = Vec::with_capacity(count);
    for (idx, sheet_id) in shot.sheet_ids.iter().enumerate() {
        let label = sheets
            .iter()
            .find(|s| &s.id == sheet_id)
            .map(|s| s.character_id.clone())
            .unwrap_or_else(|| sheet_id.clone());
        let x = if count <= 1 {
            0.0
        } else {
            let span = (count - 1) as f32 * 0.9;
            -0.5 * span + (idx as f32) * 0.9
        };
        let start_z = if is_backward { 0.6 } else { 0.0 };
        let end_z = if is_backward { -0.8 } else { 0.0 };
        let yaw_deg = if is_backward {
            0.0
        } else if rainbow_arc {
            165.0
        } else {
            0.0
        };
        let lbl_low = label.to_ascii_lowercase();
        let is_speaking = active_speakers
            .iter()
            .any(|sp| !lbl_low.is_empty() && (sp.contains(&lbl_low) || lbl_low.contains(sp)));
        characters.push(CharacterPlacement {
            character_id: sheet_id.clone(),
            label,
            start_pos: [x, ground_y, start_z],
            start_yaw_deg: yaw_deg,
            start_pose: pose,
            end_pos: [x, ground_y, end_z],
            end_yaw_deg: yaw_deg,
            end_pose: pose,
            custom_pose_note: String::new(),
            height_m: 1.72,
            body_width_m: 0.48,
            is_speaking,
            ..CharacterPlacement::default()
        });
    }

    let (camera, lighting) = if rainbow_arc {
        (
            CameraRig {
                start_pos: [0.0, 1.6, 5.0],
                start_look_at: [0.0, 3.0, -5.0],
                end_pos: [0.0, 1.6, 5.0],
                end_look_at: [0.0, 3.0, -5.0],
                focal_mm: 16.0,
            },
            LightingRig {
                sun_azimuth_deg: 180.0,
                sun_elevation_deg: 12.0,
                mood: "post-rain rainbow breaking through storm clouds".to_string(),
                rainbow_arc: true,
                rainbow_mode: Some("full".to_string()),
            },
        )
    } else {
        (
            CameraRig::default(),
            LightingRig {
                sun_azimuth_deg: 145.0,
                sun_elevation_deg: 28.0,
                mood: String::new(),
                rainbow_arc: false,
                rainbow_mode: None,
            },
        )
    };

    ShotBlocking {
        mode: GuidanceMode::None,
        set_id,
        characters,
        camera,
        lighting,
        ..ShotBlocking::default()
    }
}
