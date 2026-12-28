use crate::cpu_fallback::{yaw_to_forward, Vec3f};
use serde::{Deserialize, Serialize};
use vcue_model::{CanonicalAngle, CharacterAsset, ViewSheetRef};

/// Result of routing a camera position against a character's forward bone axis
/// into the closest 1-2 canonical turnaround views (`0`, `-90`, `+90`, `180`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ViewRouteDecision {
    pub primary_angle: CanonicalAngle,
    pub primary_weight: f32,
    pub secondary_angle: Option<CanonicalAngle>,
    pub secondary_weight: f32,
    /// Signed horizontal angle of camera relative to character forward in `[-180, +180]` deg.
    /// `0` = dead front, `+90` = character's right / camera `+90`, `-90` = character's left / camera `-90`, `+/-180` = back.
    pub relative_angle_deg: f32,
    /// Raw dot products against `[Front0, LeftNeg90, RightPos90, Back180]`.
    pub dot_scores: [(CanonicalAngle, f32); 4],
}

impl ViewRouteDecision {
    /// Returns the 1 or 2 selected canonical angles ordered by descending weight.
    pub fn selected_angles(&self) -> Vec<CanonicalAngle> {
        let mut out = vec![self.primary_angle];
        if let Some(sec) = self.secondary_angle {
            out.push(sec);
        }
        out
    }
}

/// Resolved character turnaround sheet reference paired with its blend weight.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct RoutedViewRef {
    pub angle: CanonicalAngle,
    pub weight: f32,
    pub image_path: String,
    pub locked: bool,
}

/// Route a camera to the closest 1-2 canonical views (`0`, `-90`, `+90`, `180`) using exact
/// horizontal dot products against the character's bone forward vector.
///
/// Convention:
/// - `forward` is the character's head/chest bone world-space facing vector (`+Z` at `yaw_deg = 0`).
/// - `right_vec = forward x up` (`+X` when facing `-Z`, `-X` when facing `+Z`).
///   Wait: in standard turnaround convention:
///   * `0` (`Front0`): camera directly along `+forward` (`dot = +1`)
///   * `180` (`Back180`): camera directly along `-forward` (`dot = +1`)
///   * `+90` (`RightPos90`): camera rotated `+90 deg` from forward (`+right_axis`, where `right_axis = up x forward` -> `+X` when facing `+Z`? Let's define `pos90_axis = Vec3f::new(fwd.z, 0.0, -fwd.x)` so rotating `(0,0,1)` by `+90` gives `(+1,0,0)` = `+X`!).
///   * `-90` (`LeftNeg90`): opposite `-pos90_axis` (`(-1,0,0)` when facing `+Z`).
/// - Whenever the camera falls in an oblique zone (`secondary_dot >= 0.25`, i.e., within ~`15..75` deg
///   between two orthogonal canonical views), BOTH the closest and second-closest views are returned
///   with normalized positive dot weights summing to `1.0`.
pub fn route_camera_to_canonical_views(
    char_pos_m: [f32; 3],
    bone_forward: Vec3f,
    cam_pos_m: [f32; 3],
) -> ViewRouteDecision {
    let fwd = Vec3f::new(bone_forward.x, 0.0, bone_forward.z).normalize();
    let fwd = if fwd.length() < 1e-4 {
        Vec3f::new(0.0, 0.0, 1.0)
    } else {
        fwd
    };
    // Rotating forward around +Y by +90 deg: (x, z) -> (z, -x)
    // At yaw=0 (fwd = 0,0,1): pos90 = (1,0,0), neg90 = (-1,0,0).
    let pos90_axis = Vec3f::new(fwd.z, 0.0, -fwd.x);
    let neg90_axis = pos90_axis.scale(-1.0);
    let back_axis = fwd.scale(-1.0);

    let to_cam_raw = Vec3f::from_array(cam_pos_m).sub(Vec3f::from_array(char_pos_m));
    let to_cam = Vec3f::new(to_cam_raw.x, 0.0, to_cam_raw.z).normalize();
    let to_cam = if to_cam.length() < 1e-4 { fwd } else { to_cam };

    let dot_front = to_cam.dot(fwd);
    let dot_neg90 = to_cam.dot(neg90_axis);
    let dot_pos90 = to_cam.dot(pos90_axis);
    let dot_back = to_cam.dot(back_axis);

    let dot_scores = [
        (CanonicalAngle::Front0, dot_front),
        (CanonicalAngle::LeftNeg90, dot_neg90),
        (CanonicalAngle::RightPos90, dot_pos90),
        (CanonicalAngle::Back180, dot_back),
    ];

    let mut ranked = dot_scores;
    ranked.sort_by(|a, b| b.1.partial_cmp(&a.1).unwrap_or(std::cmp::Ordering::Equal));

    let (primary_angle, p_dot) = ranked[0];
    let (cand_sec_angle, s_dot) = ranked[1];

    // Oblique 3/4 blend zone: include secondary view when its dot product >= sin(15 deg) ~= 0.2588
    let (primary_weight, secondary_angle, secondary_weight) = if s_dot >= 0.2588 {
        let p_pos = p_dot.max(0.0);
        let s_pos = s_dot.max(0.0);
        let sum = (p_pos + s_pos).max(1e-6);
        (p_pos / sum, Some(cand_sec_angle), s_pos / sum)
    } else {
        (1.0, None, 0.0)
    };

    // Signed relative angle in [-180, +180]: atan2(dot_pos90, dot_front)
    let relative_angle_deg = dot_pos90.atan2(dot_front).to_degrees();

    ViewRouteDecision {
        primary_angle,
        primary_weight,
        secondary_angle,
        secondary_weight,
        relative_angle_deg,
        dot_scores,
    }
}

/// Convenience wrapper accepting character `yaw_deg` (0 = +Z South, 90 = +X East, 180 = -Z North).
pub fn route_camera_by_yaw(
    char_pos_m: [f32; 3],
    yaw_deg: f32,
    cam_pos_m: [f32; 3],
) -> ViewRouteDecision {
    route_camera_to_canonical_views(char_pos_m, yaw_to_forward(yaw_deg), cam_pos_m)
}

/// Resolve the routed 1-2 canonical angles against a `vcue_model::CharacterAsset`'s 4-view turnaround sheet.
pub fn select_character_sheet_refs(
    character: &CharacterAsset,
    decision: &ViewRouteDecision,
) -> Vec<RoutedViewRef> {
    let mut out = Vec::new();
    let push_if_present = |out: &mut Vec<RoutedViewRef>, angle: CanonicalAngle, weight: f32| {
        if let Some(ViewSheetRef {
            image_path, locked, ..
        }) = character.view(angle)
        {
            out.push(RoutedViewRef {
                angle,
                weight,
                image_path: image_path.clone(),
                locked: *locked,
            });
        }
    };
    push_if_present(&mut out, decision.primary_angle, decision.primary_weight);
    if let Some(sec) = decision.secondary_angle {
        push_if_present(&mut out, sec, decision.secondary_weight);
    }
    out
}
