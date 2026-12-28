//! Importer for `03_director` `studio.blocking/v1` JSON files and `studio.place/v1` layouts
//! into `ProjectV4` `SpatialSet` and per-shot `ShotBlocking` records.

use crate::director_schema::{
    DirBlocking, DirBlockingCamera, DirBlockingPerson, DirBlockingTrack, DirPlace, DirScene,
    DirShot,
};
use std::collections::{BTreeMap, BTreeSet};
use vcue_model::{
    CameraRig, CharacterPlacement, GuidanceMode, LightingRig, PosePreset, ShotBlocking,
    SpatialElement, SpatialElementKind, SpatialSet,
};

const SCHEMA_STUDIO_BLOCKING_V1: &str = "studio.blocking/v1";
const TRACK_START_TOL_M: f32 = 0.25;

fn sanitize(raw: &str) -> String {
    raw.replace('\u{00B7}', " ")
}

fn map_blocking_pose(raw: Option<&str>) -> (PosePreset, String) {
    let cleaned = raw.unwrap_or("").trim();
    match cleaned.to_ascii_lowercase().as_str() {
        "" | "stand" | "standing" => (PosePreset::Standing, String::new()),
        "walk_back" | "walking_backward" | "walking_backward_cloak" | "walk_backward" => {
            (PosePreset::WalkingBackwardCloak, String::new())
        }
        "stoop" | "bow" | "bowing" | "kneel" | "kneeling" => (PosePreset::Kneeling, String::new()),
        "sit_ground" | "sit" | "sitting" | "seated" => (PosePreset::Sitting, String::new()),
        "look_up" | "looking_up" => (PosePreset::LookingUp, String::new()),
        "proclaim" | "proclaiming" => (PosePreset::Proclaiming, String::new()),
        "rest" | "resting" | "resting_aged" | "lie" | "lying" => {
            (PosePreset::RestingAged, String::new())
        }
        _ => (PosePreset::Custom, sanitize(cleaned)),
    }
}

fn axis_index(axis: Option<&str>) -> Option<usize> {
    match axis.unwrap_or("").trim().to_ascii_lowercase().as_str() {
        "x" => Some(0),
        "y" => Some(1),
        "z" => Some(2),
        _ => None,
    }
}

fn compute_end_pos(
    person: &DirBlockingPerson,
    start_pos: [f32; 3],
    tracks: &[DirBlockingTrack],
) -> ([f32; 3], Option<String>) {
    let mut end_pos = start_pos;
    let mut through = None;
    for tr in tracks {
        if !tr.who.iter().any(|w| w == &person.id) {
            continue;
        }
        let Some(idx) = axis_index(tr.axis.as_deref()) else {
            continue;
        };
        if (start_pos[idx] - tr.from_m).abs() <= TRACK_START_TOL_M {
            end_pos[idx] = tr.to_m;
            through = tr.through.clone();
            break;
        }
    }
    (end_pos, through)
}

fn mannequin_height_m(mannequin: Option<&str>) -> f32 {
    match mannequin.unwrap_or("").trim().to_ascii_lowercase().as_str() {
        "adult_male" => 1.78,
        "adult_female" => 1.65,
        "elderly" => 1.70,
        "child" => 1.25,
        _ => 1.72,
    }
}

fn human_label(char_id: &str) -> String {
    match char_id {
        "chr_era1_noah" => "노아".to_string(),
        "chr_era1_shem" => "셈".to_string(),
        "chr_era1_ham" => "함".to_string(),
        "chr_era1_japheth" => "야벳".to_string(),
        other => sanitize(other),
    }
}

fn is_blocking_v1(blk: &DirBlocking) -> bool {
    blk.schema.as_deref() == Some(SCHEMA_STUDIO_BLOCKING_V1)
}

fn matches_shot<'a>(
    blk: &'a DirBlocking,
    shot_id: &str,
    dir_shot: Option<&DirShot>,
) -> Option<Option<&'a DirBlockingCamera>> {
    let cam = blk.cameras.iter().find(|c| {
        c.shot.as_deref() == Some(shot_id)
            || dir_shot
                .and_then(|s| s.camera.as_deref())
                .is_some_and(|cid| cid == c.id)
    });
    let has_people = blk
        .people
        .iter()
        .any(|p| p.shots.iter().any(|s| s == shot_id));
    if cam.is_some() || has_people {
        Some(cam)
    } else {
        None
    }
}

fn pick_blocking_for_shot<'a>(
    shot_id: &str,
    dir_shot: Option<&DirShot>,
    scene: Option<&DirScene>,
    blockings: &'a [(String, DirBlocking)],
) -> Option<(&'a DirBlocking, Option<&'a DirBlockingCamera>)> {
    let scene_blocking_file = scene
        .and_then(|sc| sc.blocking.as_deref())
        .and_then(|rel| rel.rsplit('/').next());

    // Priority 1: Exact blocking file linked by the shot's scene.
    if let Some(target_name) = scene_blocking_file {
        for (fname, blk) in blockings {
            if is_blocking_v1(blk) && fname == target_name {
                if let Some(cam) = matches_shot(blk, shot_id, dir_shot) {
                    return Some((blk, cam));
                }
            }
        }
    }
    // Priority 2: Non-decision `studio.blocking/v1` file whose scene matches the shot's scene.
    let shot_scene_id = dir_shot.map(|s| s.scene.as_str());
    if let Some(sc_id) = shot_scene_id {
        for (fname, blk) in blockings {
            if !is_blocking_v1(blk) || fname.starts_with("decision") {
                continue;
            }
            if blk.scene.as_deref() == Some(sc_id) {
                if let Some(cam) = matches_shot(blk, shot_id, dir_shot) {
                    return Some((blk, cam));
                }
            }
        }
    }
    // Priority 3: Any non-decision `studio.blocking/v1` file matching the shot.
    for (fname, blk) in blockings {
        if !is_blocking_v1(blk) || fname.starts_with("decision") {
            continue;
        }
        if let Some(cam) = matches_shot(blk, shot_id, dir_shot) {
            return Some((blk, cam));
        }
    }
    // Priority 4: Any `studio.blocking/v1` file matching the shot.
    for (_, blk) in blockings {
        if !is_blocking_v1(blk) {
            continue;
        }
        if let Some(cam) = matches_shot(blk, shot_id, dir_shot) {
            return Some((blk, cam));
        }
    }
    None
}

fn is_quarter_turn(deg: f32) -> bool {
    let m = deg.rem_euclid(180.0);
    (m - 90.0).abs() <= 20.0
}

fn classify_place_object(id: &str, kind: Option<&str>, solid: Option<bool>) -> SpatialElementKind {
    let id_l = id.to_ascii_lowercase();
    let kind_l = kind.unwrap_or("").trim().to_ascii_lowercase();
    if id_l.contains("altar") {
        SpatialElementKind::Altar
    } else if kind_l == "gable_roof"
        || id_l.contains("roof")
        || id_l.contains("shelter")
        || id_l.contains("house")
        || id_l.contains("hut")
        || id_l.contains("tent")
    {
        SpatialElementKind::Shelter
    } else if id_l.contains("wall") || id_l.contains("floor") || id_l.contains("curb") {
        SpatialElementKind::Architecture
    } else if id_l.contains("ridge")
        || id_l.contains("mountain")
        || id_l.contains("valley")
        || solid == Some(false)
    {
        SpatialElementKind::Landmark
    } else {
        SpatialElementKind::Prop
    }
}

fn dir_place_to_spatial_set(place: &DirPlace) -> Option<SpatialSet> {
    let layout = place.layout.as_ref()?;
    if layout.objects.is_empty() && layout.openings.is_empty() && layout.hidden_volumes.is_empty() {
        return None;
    }
    let ground_y = layout.ground_y.unwrap_or(0.0);
    let mut elements = Vec::new();

    for obj in &layout.objects {
        if obj.curtain == Some(true) {
            continue;
        }
        let rot = obj.rot_deg.unwrap_or([0.0, 0.0, 0.0]);
        let size = if is_quarter_turn(rot[2]) {
            [obj.size_m[1].abs(), obj.size_m[0].abs(), obj.size_m[2].abs()]
        } else {
            [obj.size_m[0].abs(), obj.size_m[1].abs(), obj.size_m[2].abs()]
        };
        let bottom_y = obj.pos_m[1] - size[1] * 0.5;
        let kind = classify_place_object(&obj.id, obj.kind.as_deref(), obj.solid);
        elements.push(SpatialElement {
            id: sanitize(&obj.id),
            name: sanitize(&obj.id),
            kind,
            position: [obj.pos_m[0], bottom_y, obj.pos_m[2]],
            size,
            yaw_deg: rot[1],
            is_hidden_volume: false,
            notes: obj.note.as_deref().map(sanitize).unwrap_or_default(),
        });
    }

    for op in &layout.openings {
        let along_z = op
            .axis
            .as_deref()
            .is_some_and(|a| a.eq_ignore_ascii_case("x"));
        let size = if along_z {
            [0.25, op.height_m.abs(), op.width_m.abs()]
        } else {
            [op.width_m.abs(), op.height_m.abs(), 0.25]
        };
        elements.push(SpatialElement {
            id: sanitize(&op.id),
            name: sanitize(&op.id),
            kind: SpatialElementKind::Doorway,
            position: op.pos_m,
            size,
            yaw_deg: 0.0,
            is_hidden_volume: false,
            notes: op.note.as_deref().map(sanitize).unwrap_or_default(),
        });
    }

    for hv in &layout.hidden_volumes {
        let sx = (hv.max_m[0] - hv.min_m[0]).abs().max(0.1);
        let sy = (hv.max_m[1] - hv.min_m[1]).abs().max(0.1);
        let sz = (hv.max_m[2] - hv.min_m[2]).abs().max(0.1);
        elements.push(SpatialElement {
            id: sanitize(&hv.id),
            name: sanitize(&hv.id),
            kind: SpatialElementKind::OcclusionVolume,
            position: [
                0.5 * (hv.min_m[0] + hv.max_m[0]),
                hv.min_m[1].min(hv.max_m[1]),
                0.5 * (hv.min_m[2] + hv.max_m[2]),
            ],
            size: [sx, sy, sz],
            yaw_deg: 0.0,
            is_hidden_volume: true,
            notes: hv.note.as_deref().map(sanitize).unwrap_or_default(),
        });
    }

    Some(SpatialSet {
        id: sanitize(&place.id),
        name: sanitize(&place.label_ko),
        description: place
            .description_ko
            .as_deref()
            .map(sanitize)
            .unwrap_or_default(),
        ground_y,
        elements,
    })
}

fn fallback_spatial_set(place_id: &str, place_meta: Option<&DirPlace>) -> SpatialSet {
    let name = place_meta
        .map(|p| sanitize(&p.label_ko))
        .unwrap_or_else(|| sanitize(place_id));
    let desc = place_meta
        .and_then(|p| p.description_ko.as_deref())
        .map(sanitize)
        .unwrap_or_default();
    let corpus = format!("{place_id} {name} {desc}").to_ascii_lowercase();

    let elements = if corpus.contains("vineyard")
        || corpus.contains("shelter")
        || corpus.contains("house")
        || corpus.contains("tent")
        || corpus.contains("noah")
        || corpus.contains("움집")
        || corpus.contains("포도")
    {
        vec![
            SpatialElement {
                id: "shelter_main".to_string(),
                name: "Vineyard Shelter".to_string(),
                kind: SpatialElementKind::Shelter,
                position: [0.0, 0.0, -2.5],
                size: [5.0, 3.0, 5.0],
                yaw_deg: 0.0,
                is_hidden_volume: false,
                notes: "Hollow shelter enclosure spanning z=-5..0 with south doorway".to_string(),
            },
            SpatialElement {
                id: "door".to_string(),
                name: "South Doorway".to_string(),
                kind: SpatialElementKind::Doorway,
                position: [0.0, 0.0, 0.0],
                size: [1.6, 1.8, 0.25],
                yaw_deg: 0.0,
                is_hidden_volume: false,
                notes: "South doorway opening at world origin".to_string(),
            },
            SpatialElement {
                id: "noah_lying_spot".to_string(),
                name: "Hidden Interior Zone".to_string(),
                kind: SpatialElementKind::OcclusionVolume,
                position: [-1.85, 0.0, -1.35],
                size: [0.9, 1.0, 1.9],
                yaw_deg: 0.0,
                is_hidden_volume: true,
                notes: "Zero-exposure interior volume behind south-west wall".to_string(),
            },
        ]
    } else if corpus.contains("altar") || corpus.contains("제단") {
        vec![
            SpatialElement {
                id: "stone_altar".to_string(),
                name: "Stone Altar".to_string(),
                kind: SpatialElementKind::Altar,
                position: [0.0, 0.0, 0.0],
                size: [1.0, 0.6, 1.0],
                yaw_deg: 0.0,
                is_hidden_volume: false,
                notes: "Natural field-stone altar".to_string(),
            },
            SpatialElement {
                id: "east_ridge".to_string(),
                name: "Eastern Valley Ridge".to_string(),
                kind: SpatialElementKind::Landmark,
                position: [12.0, 0.0, 0.0],
                size: [4.0, 4.0, 16.0],
                yaw_deg: 0.0,
                is_hidden_volume: false,
                notes: "Distant ridge reference".to_string(),
            },
        ]
    } else {
        vec![SpatialElement {
            id: "landmark_main".to_string(),
            name: format!("{name} Landmark"),
            kind: SpatialElementKind::Landmark,
            position: [0.0, 0.0, -4.0],
            size: [3.0, 2.0, 1.5],
            yaw_deg: 0.0,
            is_hidden_volume: false,
            notes: desc.clone(),
        }]
    };

    SpatialSet {
        id: sanitize(place_id),
        name,
        description: desc,
        ground_y: 0.0,
        elements,
    }
}

/// Build `SpatialSet` definitions and per-shot `ShotBlocking` specs from `studio.blocking/v1`
/// JSON files and optional `library/places/` definitions.
pub(crate) fn build_v4_sets_and_blockings(
    ordered_shot_ids: &[String],
    shot_map: &BTreeMap<&str, &DirShot>,
    scene_map: &BTreeMap<&str, &DirScene>,
    blockings: &[(String, DirBlocking)],
    raw_places: &[DirPlace],
) -> (Vec<SpatialSet>, BTreeMap<String, ShotBlocking>) {
    let place_map: BTreeMap<&str, &DirPlace> =
        raw_places.iter().map(|p| (p.id.as_str(), p)).collect();
    let mut referenced_places: BTreeSet<String> = BTreeSet::new();
    let mut shot_blockings: BTreeMap<String, ShotBlocking> = BTreeMap::new();

    for shot_id in ordered_shot_ids {
        let dir_shot = shot_map.get(shot_id.as_str()).copied();
        let scene = dir_shot.and_then(|s| scene_map.get(s.scene.as_str()).copied());
        let Some((blk, cam_opt)) = pick_blocking_for_shot(shot_id, dir_shot, scene, blockings)
        else {
            continue;
        };

        let set_id = blk
            .place
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(sanitize);
        if let Some(ref pid) = set_id {
            referenced_places.insert(pid.clone());
        }

        let camera = match cam_opt {
            Some(c) => {
                let target = c.target_m.unwrap_or([0.0, 1.4, 0.0]);
                CameraRig {
                    start_pos: c.pos_m,
                    start_look_at: target,
                    end_pos: c.pos_m,
                    end_look_at: target,
                    focal_mm: c.focal_mm.unwrap_or(35.0),
                }
            }
            None => CameraRig::default(),
        };

        let rainbow_arc = cam_opt
            .and_then(|c| c.rainbow.as_deref())
            .is_some_and(|r| !r.trim().is_empty() && !r.trim().eq_ignore_ascii_case("none"));
        let lighting = LightingRig {
            sun_azimuth_deg: blk.sun.as_ref().map(|s| s.azimuth_deg).unwrap_or(145.0),
            sun_elevation_deg: blk.sun.as_ref().map(|s| s.elevation_deg).unwrap_or(28.0),
            mood: String::new(),
            rainbow_arc,
        };

        let mut characters = Vec::new();
        let mut track_through: Option<String> = None;
        for person in &blk.people {
            if !person.shots.iter().any(|s| s == shot_id) {
                continue;
            }
            let start_pos = person.pos_m.unwrap_or([0.0, 0.0, 0.0]);
            let start_yaw_deg = person.yaw_deg.unwrap_or(0.0);
            let (pose, custom_pose_note) = map_blocking_pose(person.pose.as_deref());
            let (end_pos, through) = compute_end_pos(person, start_pos, &blk.tracks);
            if track_through.is_none() {
                track_through = through;
            }
            characters.push(CharacterPlacement {
                character_id: sanitize(&person.id),
                label: human_label(&person.id),
                start_pos,
                start_yaw_deg,
                start_pose: pose,
                end_pos,
                end_yaw_deg: start_yaw_deg,
                end_pose: pose,
                custom_pose_note,
                height_m: mannequin_height_m(person.mannequin.as_deref()),
                body_width_m: 0.48,
                is_speaking: false,
            });
        }

        let mut notes = cam_opt
            .and_then(|c| c.intent.as_deref())
            .map(sanitize)
            .unwrap_or_default();
        if let Some(th) = track_through.filter(|s| !s.trim().is_empty()) {
            let tag = format!("track_through={}", sanitize(&th));
            if notes.is_empty() {
                notes = tag;
            } else {
                notes = format!("{notes} | {tag}");
            }
        }

        shot_blockings.insert(
            shot_id.clone(),
            ShotBlocking {
                mode: GuidanceMode::Blender3D,
                set_id,
                characters,
                camera,
                lighting,
                notes,
                ..ShotBlocking::default()
            },
        );
    }

    let sets: Vec<SpatialSet> = referenced_places
        .into_iter()
        .map(|pid| {
            let meta = place_map.get(pid.as_str()).copied();
            meta.and_then(dir_place_to_spatial_set)
                .unwrap_or_else(|| fallback_spatial_set(&pid, meta))
        })
        .collect();

    (sets, shot_blockings)
}
