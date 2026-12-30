//! Backwards-compatible `ProjectV4` spatial sets, per-shot 2D/3D blocking, and
//! progressive guidance escalation (`None -> Animatic2D -> Stage3D -> Blender3D`).
//!
//! Right-handed world coordinates in meters: `+X` East, `+Y` Up, `+Z` South.

use crate::v4::FileRef;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::fmt;

/// Progressive spatial/motion guidance tier for a shot.
#[derive(
    Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Default, Serialize, Deserialize,
)]
#[serde(rename_all = "snake_case")]
pub enum GuidanceMode {
    #[default]
    None,
    #[serde(rename = "animatic_2d", alias = "animatic2_d")]
    Animatic2D,
    #[serde(rename = "stage_3d", alias = "stage3_d")]
    Stage3D,
    #[serde(rename = "blender_3d", alias = "blender3_d")]
    Blender3D,
}

impl GuidanceMode {
    pub const ALL: [GuidanceMode; 4] = [
        GuidanceMode::None,
        GuidanceMode::Animatic2D,
        GuidanceMode::Stage3D,
        GuidanceMode::Blender3D,
    ];

    /// Canonical snake_case identifier.
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::None => "none",
            Self::Animatic2D => "animatic_2d",
            Self::Stage3D => "stage_3d",
            Self::Blender3D => "blender_3d",
        }
    }

    /// Localization key for UI mode badges and selectors.
    pub fn label_key(&self) -> &'static str {
        match self {
            Self::None => "blocking.mode.none",
            Self::Animatic2D => "blocking.mode.animatic_2d",
            Self::Stage3D => "blocking.mode.stage_3d",
            Self::Blender3D => "blocking.mode.blender_3d",
        }
    }

    /// Returns the next higher escalation mode, or `None` once at `Blender3D`.
    pub fn escalate(&self) -> Option<GuidanceMode> {
        match self {
            Self::None => Some(Self::Animatic2D),
            Self::Animatic2D => Some(Self::Stage3D),
            Self::Stage3D => Some(Self::Blender3D),
            Self::Blender3D => None,
        }
    }

    /// Numeric progression rank (`0` = `None` .. `3` = `Blender3D`).
    pub fn rank(&self) -> u8 {
        match self {
            Self::None => 0,
            Self::Animatic2D => 1,
            Self::Stage3D => 2,
            Self::Blender3D => 3,
        }
    }
}

impl fmt::Display for GuidanceMode {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// Parametric mannequin pose presets for 3D stage and Blender blocking.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PosePreset {
    #[default]
    Standing,
    LookingUp,
    WalkingBackwardCloak,
    Kneeling,
    Sitting,
    Proclaiming,
    RestingAged,
    Custom,
}

impl PosePreset {
    const ALL: [PosePreset; 8] = [
        PosePreset::Standing,
        PosePreset::LookingUp,
        PosePreset::WalkingBackwardCloak,
        PosePreset::Kneeling,
        PosePreset::Sitting,
        PosePreset::Proclaiming,
        PosePreset::RestingAged,
        PosePreset::Custom,
    ];

    /// All pose presets in canonical UI order.
    pub fn all_presets() -> &'static [PosePreset] {
        &Self::ALL
    }

    /// Canonical snake_case identifier matching Blender rig pose names.
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Standing => "standing",
            Self::LookingUp => "looking_up",
            Self::WalkingBackwardCloak => "walking_backward_cloak",
            Self::Kneeling => "kneeling",
            Self::Sitting => "sitting",
            Self::Proclaiming => "proclaiming",
            Self::RestingAged => "resting_aged",
            Self::Custom => "custom",
        }
    }

    /// Concise English description of the preset pose for prompts and tooltips.
    pub fn description(&self) -> &'static str {
        match self {
            Self::Standing => "Upright neutral stance with relaxed arms at sides",
            Self::LookingUp => "Standing upright with head tilted skyward and lifted gaze",
            Self::WalkingBackwardCloak => {
                "Stepping backward with averted gaze while holding a cloak across shoulders"
            }
            Self::Kneeling => "Kneeling reverently on the ground with bowed or lifted hands",
            Self::Sitting => "Seated posture with knees bent and torso balanced",
            Self::Proclaiming => "Authoritative stance with one arm raised in declaration",
            Self::RestingAged => "Reclining or seated elder resting with relaxed shoulders",
            Self::Custom => "Custom pose described by custom_pose_note",
        }
    }
}

/// Semantic category of an architectural or spatial set element.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SpatialElementKind {
    #[default]
    Architecture,
    Doorway,
    Prop,
    Altar,
    Shelter,
    GableRoof,
    OcclusionVolume,
    Landmark,
}

impl SpatialElementKind {
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Architecture => "architecture",
            Self::Doorway => "doorway",
            Self::Prop => "prop",
            Self::Altar => "altar",
            Self::Shelter => "shelter",
            Self::GableRoof => "gable_roof",
            Self::OcclusionVolume => "occlusion_volume",
            Self::Landmark => "landmark",
        }
    }
}

/// A 3D solid, doorway, landmark, or hidden occlusion volume inside a `SpatialSet`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct SpatialElement {
    pub id: String,
    pub name: String,
    pub kind: SpatialElementKind,
    /// World meters: +X East, +Y Up, +Z South.
    pub position: [f32; 3],
    /// Dimensions (width X, height Y, depth Z) in meters.
    pub size: [f32; 3],
    pub yaw_deg: f32,
    /// True for zero-exposure interior volumes (e.g. behind a doorway).
    pub is_hidden_volume: bool,
    pub notes: String,
}

impl Default for SpatialElement {
    fn default() -> Self {
        Self {
            id: String::new(),
            name: String::new(),
            kind: SpatialElementKind::Architecture,
            position: [0.0, 0.0, 0.0],
            size: [1.0, 1.0, 1.0],
            yaw_deg: 0.0,
            is_hidden_volume: false,
            notes: String::new(),
        }
    }
}

/// Canonical 2D reference ground-truth image (e.g., direction/time-of-day view) attached to
/// a shared `SpatialSet`.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SpatialSetReferenceImage {
    pub id: String,
    pub label: String,
    pub path: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub sha256: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub notes: Option<String>,
}

/// Reusable 3D spatial set shared across one or more shots in `ProjectV4::sets`.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct SpatialSet {
    pub id: String,
    pub name: String,
    pub description: String,
    pub ground_y: f32,
    pub elements: Vec<SpatialElement>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub reference_images: Vec<SpatialSetReferenceImage>,
}

impl SpatialSet {
    /// Looks up a spatial element by its ID within this set.
    pub fn element(&self, id: &str) -> Option<&SpatialElement> {
        self.elements.iter().find(|e| e.id == id)
    }

    /// Looks up a canonical 2D reference image by its ID within this set.
    pub fn reference_image(&self, id: &str) -> Option<&SpatialSetReferenceImage> {
        self.reference_images.iter().find(|r| r.id == id)
    }
}

/// Start/end placement and pose for one character during a shot.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct CharacterPlacement {
    pub character_id: String,
    pub label: String,
    pub start_pos: [f32; 3],
    pub start_yaw_deg: f32,
    pub start_pose: PosePreset,
    pub end_pos: [f32; 3],
    pub end_yaw_deg: f32,
    pub end_pose: PosePreset,
    pub custom_pose_note: String,
    pub height_m: f32,
    pub body_width_m: f32,
    pub is_speaking: bool,
    /// Raw `studio.pose/v1` pose name (e.g. `"walk"`, `"crouch"`, `"bow_down"`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pose_name: Option<String>,
    /// Keyframe phase `[0.0, 1.0)` for keyframed poses like `walk` / `walk_back`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub phase: Option<f32>,
    /// Resolved base pose bone Euler angles in degrees (`library/poses/<name>.json` + overrides).
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub pose_bones_deg: BTreeMap<String, [f32; 3]>,
    /// Ground-contacting bone names from `studio.pose/v1`.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub ground_contacts: Vec<String>,
    /// Nominal head height drop in meters from `studio.pose/v1`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub head_drop_m: Option<f32>,
    /// Optional world-space point `[x, y, z]` the character is looking toward.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub look_at_m: Option<[f32; 3]>,
    /// Optional mannequin archetype (`"adult_male"`, `"elderly"`, `"adult_female"`, `"child"`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mannequin: Option<String>,
    /// Optional wardrobe RGB `[r, g, b]` for viewport rendering.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub color_rgb: Option<[u8; 3]>,
    /// Optional distinct end-pose name when end pose differs from start pose.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub end_pose_name: Option<String>,
    /// Optional distinct end-pose resolved bone Euler angles in degrees.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub end_pose_bones_deg: BTreeMap<String, [f32; 3]>,
}

impl Default for CharacterPlacement {
    fn default() -> Self {
        Self {
            character_id: String::new(),
            label: String::new(),
            start_pos: [0.0, 0.0, 0.0],
            start_yaw_deg: 0.0,
            start_pose: PosePreset::Standing,
            end_pos: [0.0, 0.0, 0.0],
            end_yaw_deg: 0.0,
            end_pose: PosePreset::Standing,
            custom_pose_note: String::new(),
            height_m: 1.72,
            body_width_m: 0.48,
            is_speaking: false,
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

/// A positioned or character-attached prop inside a shot's blocking.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct ShotPropBlocking {
    pub id: String,
    pub label: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pos_m: Option<[f32; 3]>,
    pub size_m: [f32; 3],
    pub yaw_deg: f32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub color_rgb: Option<[u8; 3]>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub attach: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub support: Option<String>,
}

impl Default for ShotPropBlocking {
    fn default() -> Self {
        Self {
            id: String::new(),
            label: String::new(),
            pos_m: None,
            size_m: [0.3, 0.3, 0.3],
            yaw_deg: 0.0,
            color_rgb: None,
            attach: Vec::new(),
            support: None,
        }
    }
}

/// Start/end camera transform and focal length in millimeters.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct CameraRig {
    pub start_pos: [f32; 3],
    pub start_look_at: [f32; 3],
    pub end_pos: [f32; 3],
    pub end_look_at: [f32; 3],
    pub focal_mm: f32,
}

impl Default for CameraRig {
    fn default() -> Self {
        Self {
            start_pos: [0.0, 1.6, 5.0],
            start_look_at: [0.0, 1.4, 0.0],
            end_pos: [0.0, 1.6, 5.0],
            end_look_at: [0.0, 1.4, 0.0],
            focal_mm: 35.0,
        }
    }
}

/// Directional sun and atmospheric lighting specification for a shot.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct LightingRig {
    pub sun_azimuth_deg: f32,
    pub sun_elevation_deg: f32,
    pub mood: String,
    pub rainbow_arc: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub rainbow_mode: Option<String>,
}

impl Default for LightingRig {
    fn default() -> Self {
        Self {
            sun_azimuth_deg: 145.0,
            sun_elevation_deg: 28.0,
            mood: String::new(),
            rainbow_arc: false,
            rainbow_mode: None,
        }
    }
}

/// 2D animatic keyframes, external reference clip, and rendered animatic output.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Animatic2DSpec {
    pub keyframes: Vec<FileRef>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub external_clip: Option<FileRef>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub rendered_animatic: Option<FileRef>,
    pub motion_pan_zoom: bool,
}

/// Rendered 3D/Blender pass outputs and per-character canonical sheet view routing.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct BlockingPassOutputs {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub blend_file: Option<FileRef>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub viewport_png: Option<FileRef>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub depth_png: Option<FileRef>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub pose_png: Option<FileRef>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub end_viewport_png: Option<FileRef>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub end_depth_png: Option<FileRef>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub end_pose_png: Option<FileRef>,
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    pub routed_sheet_views: BTreeMap<String, String>,
}

/// Per-shot spatial blocking, camera/lighting rig, 2D animatic, and Blender pass references.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct ShotBlocking {
    pub mode: GuidanceMode,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub set_id: Option<String>,
    pub characters: Vec<CharacterPlacement>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub props: Vec<ShotPropBlocking>,
    pub camera: CameraRig,
    pub lighting: LightingRig,
    pub animatic_2d: Animatic2DSpec,
    pub passes: BlockingPassOutputs,
    pub override_geometry_gate: bool,
    pub notes: String,
}

impl Default for ShotBlocking {
    fn default() -> Self {
        Self {
            mode: GuidanceMode::None,
            set_id: None,
            characters: Vec::new(),
            props: Vec::new(),
            camera: CameraRig::default(),
            lighting: LightingRig::default(),
            animatic_2d: Animatic2DSpec::default(),
            passes: BlockingPassOutputs::default(),
            override_geometry_gate: false,
            notes: String::new(),
        }
    }
}

impl ShotBlocking {
    /// Creates a `Stage3D` blocking setup attached to `set_id` with the default
    /// human-eye camera at `[0.0, 1.6, 5.0]` looking at `[0.0, 1.4, 0.0]`.
    pub fn default_stage(set_id: Option<String>) -> Self {
        Self {
            mode: GuidanceMode::Stage3D,
            set_id,
            ..Self::default()
        }
    }
}
