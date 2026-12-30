//! Importer for `03_director` `studio.blocking/v1` JSON files and `studio.place/v1` layouts
//! into `ProjectV4` `SpatialSet` and per-shot `ShotBlocking` records.

use crate::director_schema::{
    DirBlocking, DirBlockingCamera, DirBlockingLookAt, DirBlockingPerson, DirBlockingTrack,
    DirPlace, DirPose, DirPropFull, DirScene, DirShot,
};
use std::collections::{BTreeMap, BTreeSet};
use vcue_model::{
    CameraRig, CharacterPlacement, GuidanceMode, LightingRig, PosePreset, ShotBlocking,
    ShotPropBlocking, SpatialElement, SpatialElementKind, SpatialSet,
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

fn resolve_pose_bones_v1(
    pose: &DirPose,
    phase: Option<f32>,
    overrides: &BTreeMap<String, [f32; 3]>,
) -> (BTreeMap<String, [f32; 3]>, Vec<String>) {
    let mut bones = BTreeMap::new();
    let mut contacts = if pose.ground_contacts.is_empty() {
        vec!["LeftFoot".to_string(), "RightFoot".to_string()]
    } else {
        pose.ground_contacts.clone()
    };

    if !pose.keyframes.is_empty() {
        let ph = phase.unwrap_or(0.0).rem_euclid(1.0);
        let kfs = &pose.keyframes;
        let mut prev_idx = 0usize;
        for (i, kf) in kfs.iter().enumerate() {
            if kf.phase <= ph {
                prev_idx = i;
            }
        }
        let next_idx = (prev_idx + 1) % kfs.len();
        let p0 = kfs[prev_idx].phase;
        let p1 = if next_idx == 0 {
            1.0
        } else {
            kfs[next_idx].phase
        };
        let span = (p1 - p0).max(1e-4);
        let alpha = ((ph - p0) / span).clamp(0.0, 1.0);

        if let Some(ref foot) = kfs[prev_idx].stance_foot {
            contacts = vec![foot.clone()];
        }

        let mut names: BTreeSet<&str> = BTreeSet::new();
        for k in kfs[prev_idx].bones.keys() {
            names.insert(k.as_str());
        }
        for k in kfs[next_idx].bones.keys() {
            names.insert(k.as_str());
        }
        for name in names {
            let a = kfs[prev_idx].bones.get(name).copied().unwrap_or([0.0; 3]);
            let b = kfs[next_idx].bones.get(name).copied().unwrap_or([0.0; 3]);
            bones.insert(
                name.to_string(),
                [
                    a[0] + (b[0] - a[0]) * alpha,
                    a[1] + (b[1] - a[1]) * alpha,
                    a[2] + (b[2] - a[2]) * alpha,
                ],
            );
        }
    } else {
        bones = pose.bones.clone();
    }

    for (k, v) in overrides {
        bones.insert(k.clone(), *v);
    }

    (bones, contacts)
}

fn lookup_pose<'a>(poses: &'a BTreeMap<String, DirPose>, raw_pose: &str) -> Option<&'a DirPose> {
    poses.get(raw_pose).or_else(|| {
        let lower = raw_pose.to_ascii_lowercase();
        poses
            .iter()
            .find(|(k, _)| k.to_ascii_lowercase() == lower)
            .map(|(_, v)| v)
    })
}

fn resolve_look_at_m(
    look_at: Option<&DirBlockingLookAt>,
    people_pos: &BTreeMap<String, [f32; 3]>,
    props_pos: &BTreeMap<String, [f32; 3]>,
) -> Option<[f32; 3]> {
    let la = look_at?;
    if let Some(pt) = la.point_m {
        return Some(pt);
    }
    if let Some(ref pid) = la.person_id {
        if let Some(&p) = people_pos.get(pid) {
            return Some([p[0], p[1] + 1.60, p[2]]);
        }
    }
    if let Some(ref prid) = la.prop_id {
        if let Some(&p) = props_pos.get(prid) {
            return Some(p);
        }
    }
    None
}

fn resolve_character_height_m(
    person: &DirBlockingPerson,
    char_heights: &BTreeMap<(String, String), f32>,
) -> f32 {
    let stage = person.stage.as_deref().unwrap_or("").trim();
    if !stage.is_empty() {
        if let Some(&h) = char_heights.get(&(person.id.clone(), stage.to_string())) {
            return h;
        }
    }
    if let Some(&h) = char_heights.get(&(person.id.clone(), "*".to_string())) {
        return h;
    }
    if stage.eq_ignore_ascii_case("white80") {
        return 1.75;
    }
    match person
        .mannequin
        .as_deref()
        .unwrap_or("")
        .trim()
        .to_ascii_lowercase()
        .as_str()
    {
        "adult_male" | "elderly" => 1.82,
        "adult_female" => 1.70,
        "child" => 1.42,
        _ => 1.82,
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
) -> Option<(&'a str, &'a DirBlocking, Option<&'a DirBlockingCamera>)> {
    let scene_blocking_file = scene
        .and_then(|sc| sc.blocking.as_deref())
        .and_then(|rel| rel.rsplit('/').next());

    // Priority 1: Exact blocking file linked by the shot's scene.
    if let Some(target_name) = scene_blocking_file {
        for (fname, blk) in blockings {
            if is_blocking_v1(blk) && fname == target_name {
                if let Some(cam) = matches_shot(blk, shot_id, dir_shot) {
                    return Some((fname.as_str(), blk, cam));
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
                    return Some((fname.as_str(), blk, cam));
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
            return Some((fname.as_str(), blk, cam));
        }
    }
    // Priority 4: Any `studio.blocking/v1` file matching the shot.
    for (fname, blk) in blockings {
        if !is_blocking_v1(blk) {
            continue;
        }
        if let Some(cam) = matches_shot(blk, shot_id, dir_shot) {
            return Some((fname.as_str(), blk, cam));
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
    } else if kind_l == "gable_roof" || id_l.contains("gable") {
        SpatialElementKind::GableRoof
    } else if id_l.contains("roof")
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
        reference_images: Vec::new(),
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
        reference_images: Vec::new(),
    }
}

/// Build `SpatialSet` definitions and per-shot `ShotBlocking` specs from `studio.blocking/v1`
/// JSON files, `library/poses/*.json` (`studio.pose/v1`), `library/props/*/prop.json`, and
/// `library/places/` definitions. Returns an explicit error if a blocking references a pose name
/// with no matching `library/poses/<name>.json` and no explicit bone overrides.
#[allow(clippy::too_many_arguments)]
pub(crate) fn build_v4_sets_and_blockings(
    ordered_shot_ids: &[String],
    shot_map: &BTreeMap<&str, &DirShot>,
    scene_map: &BTreeMap<&str, &DirScene>,
    blockings: &[(String, DirBlocking)],
    raw_places: &[DirPlace],
    poses: &BTreeMap<String, DirPose>,
    raw_props: &BTreeMap<String, DirPropFull>,
    char_heights: &BTreeMap<(String, String), f32>,
) -> Result<(Vec<SpatialSet>, BTreeMap<String, ShotBlocking>), String> {
    let place_map: BTreeMap<&str, &DirPlace> =
        raw_places.iter().map(|p| (p.id.as_str(), p)).collect();
    let mut referenced_places: BTreeSet<String> = BTreeSet::new();
    let mut shot_blockings: BTreeMap<String, ShotBlocking> = BTreeMap::new();

    for shot_id in ordered_shot_ids {
        let dir_shot = shot_map.get(shot_id.as_str()).copied();
        let scene = dir_shot.and_then(|s| scene_map.get(s.scene.as_str()).copied());
        let Some((blk_name, blk, cam_opt)) =
            pick_blocking_for_shot(shot_id, dir_shot, scene, blockings)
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

        let rainbow_mode = cam_opt
            .and_then(|c| c.rainbow.as_deref())
            .map(str::trim)
            .filter(|r| !r.is_empty() && !r.eq_ignore_ascii_case("none"))
            .map(sanitize);
        let rainbow_arc = rainbow_mode.is_some();
        let lighting = LightingRig {
            sun_azimuth_deg: blk.sun.as_ref().map(|s| s.azimuth_deg).unwrap_or(145.0),
            sun_elevation_deg: blk.sun.as_ref().map(|s| s.elevation_deg).unwrap_or(28.0),
            mood: String::new(),
            rainbow_arc,
            rainbow_mode,
        };

        let mut people_pos_map: BTreeMap<String, [f32; 3]> = BTreeMap::new();
        for person in &blk.people {
            if person.shots.iter().any(|s| s == shot_id) {
                if let Some(p) = person.pos_m {
                    people_pos_map.insert(person.id.clone(), p);
                }
            }
        }
        let mut props_pos_map: BTreeMap<String, [f32; 3]> = BTreeMap::new();
        let mut shot_props: Vec<ShotPropBlocking> = Vec::new();
        for bp in &blk.props {
            if let Some(p) = bp.pos_m {
                props_pos_map.insert(bp.id.clone(), p);
            }
            let card = raw_props.get(&bp.id);
            let label = card
                .map(|c| sanitize(&c.label_ko))
                .filter(|s| !s.is_empty())
                .unwrap_or_else(|| sanitize(&bp.id));
            shot_props.push(ShotPropBlocking {
                id: sanitize(&bp.id),
                label,
                pos_m: bp.pos_m,
                size_m: card.map(|c| c.size_m).unwrap_or([0.3, 0.3, 0.3]),
                yaw_deg: bp.yaw_deg,
                color_rgb: card.and_then(|c| c.color_rgb),
                attach: bp.attach.iter().map(|a| sanitize(a)).collect(),
                support: bp
                    .support
                    .as_deref()
                    .or_else(|| card.and_then(|c| c.support.as_deref()))
                    .map(sanitize),
            });
        }

        let mut characters = Vec::new();
        let mut track_through: Option<String> = None;
        for person in &blk.people {
            if !person.shots.iter().any(|s| s == shot_id) {
                continue;
            }
            let start_pos = person.pos_m.unwrap_or([0.0, 0.0, 0.0]);
            let start_yaw_deg = person.yaw_deg.unwrap_or(0.0);
            let raw_pose = person.pose.as_deref().unwrap_or("").trim();
            let (pose, custom_pose_note) = map_blocking_pose(person.pose.as_deref());

            let (pose_name, pose_bones_deg, ground_contacts, head_drop_m) = if raw_pose.is_empty() {
                if let Some(pf) = lookup_pose(poses, "stand") {
                    let (b, gc) = resolve_pose_bones_v1(pf, person.phase, &person.bone_overrides_deg);
                    (Some(pf.name.clone()), b, gc, pf.head_drop_m)
                } else {
                    (None, person.bone_overrides_deg.clone(), Vec::new(), None)
                }
            } else if let Some(pf) = lookup_pose(poses, raw_pose) {
                let (b, gc) = resolve_pose_bones_v1(pf, person.phase, &person.bone_overrides_deg);
                (Some(sanitize(&pf.name)), b, gc, pf.head_drop_m)
            } else if !person.bone_overrides_deg.is_empty() {
                (
                    Some(sanitize(raw_pose)),
                    person.bone_overrides_deg.clone(),
                    vec!["LeftFoot".to_string(), "RightFoot".to_string()],
                    None,
                )
            } else {
                return Err(format!(
                    "unknown pose '{}' in blocking '{}': missing library/poses/{}.json",
                    raw_pose, blk_name, raw_pose
                ));
            };

            let (end_pos, through) = compute_end_pos(person, start_pos, &blk.tracks);
            if track_through.is_none() {
                track_through = through;
            }
            let look_at_m =
                resolve_look_at_m(person.look_at.as_ref(), &people_pos_map, &props_pos_map);
            let height_m = resolve_character_height_m(person, char_heights);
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
                height_m,
                body_width_m: 0.48,
                is_speaking: false,
                pose_name,
                phase: person.phase,
                pose_bones_deg,
                ground_contacts,
                head_drop_m,
                look_at_m,
                mannequin: person.mannequin.as_deref().map(sanitize),
                color_rgb: person.color_rgb,
                end_pose_name: None,
                end_pose_bones_deg: BTreeMap::new(),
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
                props: shot_props,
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

    Ok((sets, shot_blockings))
}
