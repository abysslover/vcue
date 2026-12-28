//! Serializable Blender scene specifications, articulated pose payloads, props, and layout reports.

use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

fn is_false(v: &bool) -> bool {
    !*v
}

/// Discovered local Blender executable with parsed semantic version.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BlenderBinaryInfo {
    pub path: PathBuf,
    pub version: String,
    pub major: u32,
    pub minor: u32,
}

/// Parametric architectural or prop element in VCUE world coordinates (`+X` East, `+Y` Up, `+Z` South).
/// `position` is the bottom-center `[cx, bottom_y, cz]` resting at `bottom_y`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct BlenderSetElement {
    pub id: String,
    pub name: String,
    pub kind: String,
    pub position: [f32; 3],
    pub size: [f32; 3],
    pub yaw_deg: f32,
    pub is_hidden_volume: bool,
}

/// Parametric scene prop (freestanding on ground or attached to character shoulders/hands/back).
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct BlenderProp {
    pub id: String,
    #[serde(default)]
    pub label: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pos_m: Option<[f32; 3]>,
    pub size_m: [f32; 3],
    #[serde(default)]
    pub yaw_deg: f32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub color_rgb: Option<[u8; 3]>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub attach: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub support: Option<String>,
}

/// Parametric articulated character mannequin in VCUE world coordinates (`pos[1]` is ground height).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct BlenderCharacter {
    pub id: String,
    pub label: String,
    pub pos: [f32; 3],
    pub yaw_deg: f32,
    pub pose: String,
    pub height_m: f32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub end_pos: Option<[f32; 3]>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub end_yaw_deg: Option<f32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub end_pose: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pose_name: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub phase: Option<f32>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub pose_bones_deg: BTreeMap<String, [f32; 3]>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub ground_contacts: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub head_drop_m: Option<f32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub look_at_m: Option<[f32; 3]>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mannequin: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub color_rgb: Option<[u8; 3]>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub end_pose_name: Option<String>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub end_pose_bones_deg: BTreeMap<String, [f32; 3]>,
}

impl Default for BlenderCharacter {
    fn default() -> Self {
        Self {
            id: String::new(),
            label: String::new(),
            pos: [0.0, 0.0, 0.0],
            yaw_deg: 0.0,
            pose: "standing".to_string(),
            height_m: 1.82,
            end_pos: None,
            end_yaw_deg: None,
            end_pose: None,
            pose_name: None,
            phase: None,
            pose_bones_deg: BTreeMap::new(),
            ground_contacts: Vec::new(),
            head_drop_m: None,
            look_at_m: None,
            mannequin: None,
            color_rgb: None,
            end_pose_name: None,
            end_pose_bones_deg: BTreeMap::new(),
        }
    }
}

/// Self-contained scene specification for parametric `.blend` generation and headless pass rendering.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct BlenderSceneSpec {
    pub shot_id: String,
    pub ground_y: f32,
    pub elements: Vec<BlenderSetElement>,
    pub characters: Vec<BlenderCharacter>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub props: Vec<BlenderProp>,
    pub camera_pos: [f32; 3],
    pub camera_look_at: [f32; 3],
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub end_camera_pos: Option<[f32; 3]>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub end_camera_look_at: Option<[f32; 3]>,
    pub focal_mm: f32,
    pub sun_azimuth_deg: f32,
    pub sun_elevation_deg: f32,
    #[serde(default, skip_serializing_if = "is_false")]
    pub rainbow_enabled: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub rainbow_mode: Option<String>,
    pub width: u32,
    pub height: u32,
}

/// Projected 2D head bounding box and framing report emitted by Blender camera projection.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct BlenderPersonLayout {
    pub id: String,
    pub head_bbox_px: Option<[f32; 4]>,
    pub screen_x_center: Option<f32>,
    pub in_frame: bool,
    #[serde(default)]
    pub head_world_min_y: f32,
    #[serde(default)]
    pub head_world_max_y: f32,
    #[serde(default)]
    pub min_body_y: f32,
}

/// Per-shot projected camera layout emitted alongside Blender passes.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct BlenderLayoutReport {
    pub shot: String,
    pub width: u32,
    pub height: u32,
    pub focal_mm: f32,
    pub people: Vec<BlenderPersonLayout>,
}

/// Output artifact paths produced by headless Blender pass rendering (Start + optional End pose).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BlenderPassArtifacts {
    pub blend_path: PathBuf,
    pub viewport_png: PathBuf,
    pub depth_png: PathBuf,
    pub pose_png: PathBuf,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub end_viewport_png: Option<PathBuf>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub end_depth_png: Option<PathBuf>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub end_pose_png: Option<PathBuf>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub layout_json: Option<PathBuf>,
    pub blender_version: String,
}

/// Derive the sibling layout JSON path for a start viewport PNG (`viewport.png` -> `viewport_layout.json`).
pub fn derive_layout_path(viewport_path: &Path) -> PathBuf {
    let stem = viewport_path
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or("viewport");
    let file_name = format!("{stem}_layout.json");
    match viewport_path.parent() {
        Some(parent) if !parent.as_os_str().is_empty() => parent.join(file_name),
        _ => PathBuf::from(file_name),
    }
}
