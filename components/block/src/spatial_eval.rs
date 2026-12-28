use crate::blender_cli::{BlenderCharacter, BlenderSceneSpec, BlenderSetElement};
use crate::cpu_fallback::{
    check_camera_clearance, check_ground_contact, check_passage_clearance, check_rainbow_arc,
    count_visible_hidden_volume_samples, screen_gaze_direction, yaw_to_forward, Box3f, Vec3f,
};
use crate::router::route_camera_by_yaw;
use serde::{Deserialize, Serialize};
use vcue_model::CanonicalAngle;

const DEFAULT_SHOULDER_WIDTH_M: f32 = 0.48;
const DOORWAY_PROXIMITY_M: f32 = 2.0;

/// Single spatial constraint evaluation check result.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SpatialEvalCheck {
    pub id: String,
    pub label: String,
    pub passed: bool,
    pub detail: String,
}

/// Routed canonical 4-view turnaround sheet decision for a character in the shot.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct RoutedCharacterView {
    pub character_id: String,
    pub primary_angle: String,
    pub primary_weight: f32,
    pub secondary_angle: Option<String>,
    pub secondary_weight: f32,
}

/// Complete high-level spatial constraint & canonical camera routing report for a shot.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SpatialEvalReport {
    pub all_passed: bool,
    pub checks: Vec<SpatialEvalCheck>,
    pub routed_views: Vec<RoutedCharacterView>,
    pub prompt_spatial_hint: String,
}

/// Evaluate all spatial blocking constraints for `spec` and compute canonical 4-view sheet routing
/// and a concise English spatial prompt hint.
pub fn evaluate_spatial_blocking(
    spec: &BlenderSceneSpec,
    prev_camera_pos: Option<[f32; 3]>,
    rainbow_arc: bool,
) -> SpatialEvalReport {
    let aspect = (spec.width.max(1) as f32) / (spec.height.max(1) as f32);
    let mut solids: Vec<Box3f> = Vec::new();
    let mut doorways: Vec<&BlenderSetElement> = Vec::new();
    let mut hidden_volumes: Vec<(&BlenderSetElement, Box3f)> = Vec::new();

    for el in &spec.elements {
        let aabb = element_to_box3f(el);
        if el.is_hidden_volume {
            hidden_volumes.push((el, aabb));
        } else if is_doorway_kind(&el.kind) {
            doorways.push(el);
        } else if el.kind.trim().eq_ignore_ascii_case("gable_roof") {
            let ridge_top = el.position[1] + el.size[1].abs();
            let hx = el.size[0].abs() * 0.2;
            let hz = el.size[2].abs() * 0.5;
            solids.push(Box3f {
                min: [el.position[0] - hx, ridge_top - 0.16, el.position[2] - hz],
                max: [el.position[0] + hx, ridge_top, el.position[2] + hz],
            });
        } else {
            solids.push(aabb);
        }
    }

    let mut checks = Vec::new();
    checks.push(eval_ground_contact(spec));
    checks.push(eval_camera_clearance(spec, &solids));
    checks.push(eval_doorway_passage(spec, &doorways));
    checks.push(eval_hidden_volumes(spec, aspect, &hidden_volumes, &solids));

    if let Some(prev_cam) = prev_camera_pos {
        checks.push(eval_line_of_action_180(spec, prev_cam));
    }

    let (gaze_check, char_placements) = eval_gaze_and_framing(spec, aspect);
    checks.push(gaze_check);

    if rainbow_arc {
        checks.push(eval_rainbow_arc(spec, aspect));
    }

    let mut routed_views = Vec::with_capacity(spec.characters.len());
    let mut hint_parts = vec![format!("Camera {:.0}mm", spec.focal_mm)];

    for (idx, ch) in spec.characters.iter().enumerate() {
        let decision = route_camera_by_yaw(ch.pos, ch.yaw_deg, spec.camera_pos);
        let primary_name = canonical_angle_label(decision.primary_angle).to_string();
        let secondary_name = decision
            .secondary_angle
            .map(|a| canonical_angle_label(a).to_string());

        let display_name = if ch.label.trim().is_empty() {
            ch.id.as_str()
        } else {
            ch.label.as_str()
        };
        let zone = char_placements
            .get(idx)
            .map(|(z, _)| *z)
            .unwrap_or("center");
        let angle_desc = match &secondary_name {
            Some(sec) => format!("{primary_name}+{sec}"),
            None => primary_name.clone(),
        };
        hint_parts.push(format!("{display_name} {zone} facing {angle_desc}"));

        routed_views.push(RoutedCharacterView {
            character_id: ch.id.clone(),
            primary_angle: primary_name,
            primary_weight: decision.primary_weight,
            secondary_angle: secondary_name,
            secondary_weight: decision.secondary_weight,
        });
    }

    let all_passed = checks.iter().all(|c| c.passed);
    let prompt_spatial_hint = hint_parts.join(", ");

    SpatialEvalReport {
        all_passed,
        checks,
        routed_views,
        prompt_spatial_hint,
    }
}

fn is_doorway_kind(kind: &str) -> bool {
    matches!(
        kind.trim().to_ascii_lowercase().as_str(),
        "doorway" | "door" | "opening" | "arch"
    )
}

fn element_to_box3f(el: &BlenderSetElement) -> Box3f {
    let rad = el.yaw_deg.to_radians();
    let c = rad.cos().abs();
    let s = rad.sin().abs();
    let sx = el.size[0].abs();
    let sy = el.size[1].abs();
    let sz = el.size[2].abs();
    let hx = 0.5 * (c * sx + s * sz);
    let hz = 0.5 * (s * sx + c * sz);
    Box3f {
        min: [el.position[0] - hx, el.position[1], el.position[2] - hz],
        max: [
            el.position[0] + hx,
            el.position[1] + sy,
            el.position[2] + hz,
        ],
    }
}

fn posed_height_m(ch: &BlenderCharacter) -> f32 {
    let h = ch.height_m.max(0.5);
    if let Some(drop_m) = ch.head_drop_m {
        return (h - drop_m).max(0.35);
    }
    match ch.pose.trim().to_ascii_lowercase().as_str() {
        "kneeling" => h * 0.72,
        "sitting" => h * 0.68,
        "resting_aged" => h * 0.45,
        _ => h,
    }
}

fn eval_ground_contact(spec: &BlenderSceneSpec) -> SpatialEvalCheck {
    if spec.characters.is_empty() {
        return SpatialEvalCheck {
            id: "ground_contact".to_string(),
            label: "Ground Contact".to_string(),
            passed: true,
            detail: "No characters in scene".to_string(),
        };
    }
    let mut failures = Vec::new();
    let mut max_delta = 0.0f32;
    for ch in &spec.characters {
        let delta = (ch.pos[1] - spec.ground_y).abs();
        max_delta = max_delta.max(delta);
        if !check_ground_contact(ch.pos[1], spec.ground_y) {
            let name = if ch.label.is_empty() { &ch.id } else { &ch.label };
            failures.push(format!("{name} delta={delta:.3}m"));
        }
    }
    if failures.is_empty() {
        SpatialEvalCheck {
            id: "ground_contact".to_string(),
            label: "Ground Contact".to_string(),
            passed: true,
            detail: format!("All {} character(s) grounded (max delta={max_delta:.3}m <= 0.020m)", spec.characters.len()),
        }
    } else {
        SpatialEvalCheck {
            id: "ground_contact".to_string(),
            label: "Ground Contact".to_string(),
            passed: false,
            detail: format!("Floating/sunken (>0.020m): {}", failures.join(", ")),
        }
    }
}

fn eval_camera_clearance(spec: &BlenderSceneSpec, solids: &[Box3f]) -> SpatialEvalCheck {
    let (passed, min_dist) = check_camera_clearance(spec.camera_pos, spec.ground_y, solids);
    SpatialEvalCheck {
        id: "camera_clearance".to_string(),
        label: "Camera Solid Clearance".to_string(),
        passed,
        detail: if passed {
            format!("Camera clearance {min_dist:.2}m >= 0.20m")
        } else {
            format!("Camera too close to solid/ground ({min_dist:.2}m < 0.20m)")
        },
    }
}

fn eval_doorway_passage(
    spec: &BlenderSceneSpec,
    doorways: &[&BlenderSetElement],
) -> SpatialEvalCheck {
    if doorways.is_empty() || spec.characters.is_empty() {
        return SpatialEvalCheck {
            id: "doorway_passage".to_string(),
            label: "Doorway Passage Clearance".to_string(),
            passed: true,
            detail: if doorways.is_empty() {
                "No doorway elements in scene".to_string()
            } else {
                "No characters to check against doorways".to_string()
            },
        };
    }

    let mut failures = Vec::new();
    for door in doorways {
        let opening_w = door.size[0].abs().max(door.size[2].abs());
        let opening_h = door.size[1].abs();

        let nearby: Vec<&BlenderCharacter> = spec
            .characters
            .iter()
            .filter(|ch| {
                let dx = ch.pos[0] - door.position[0];
                let dz = ch.pos[2] - door.position[2];
                (dx * dx + dz * dz).sqrt() <= DOORWAY_PROXIMITY_M
            })
            .collect();

        let (combined_w, max_h) = if !nearby.is_empty() {
            let cw = DEFAULT_SHOULDER_WIDTH_M * (nearby.len() as f32);
            let mh = nearby
                .iter()
                .map(|c| posed_height_m(c))
                .fold(0.0f32, f32::max);
            (cw, mh)
        } else {
            let mh = spec
                .characters
                .iter()
                .map(posed_height_m)
                .fold(0.0f32, f32::max);
            (DEFAULT_SHOULDER_WIDTH_M, mh)
        };

        let (ok, req_w, req_h) =
            check_passage_clearance(combined_w, max_h, opening_w, opening_h);
        if !ok {
            failures.push(format!(
                "{} ({opening_w:.2}x{opening_h:.2}m < req {req_w:.2}x{req_h:.2}m)",
                door.name
            ));
        }
    }

    if failures.is_empty() {
        SpatialEvalCheck {
            id: "doorway_passage".to_string(),
            label: "Doorway Passage Clearance".to_string(),
            passed: true,
            detail: format!("All {} doorway(s) satisfy body+0.20m / height+0.05m", doorways.len()),
        }
    } else {
        SpatialEvalCheck {
            id: "doorway_passage".to_string(),
            label: "Doorway Passage Clearance".to_string(),
            passed: false,
            detail: format!("Insufficient doorway clearance: {}", failures.join("; ")),
        }
    }
}

fn eval_hidden_volumes(
    spec: &BlenderSceneSpec,
    aspect: f32,
    hidden_volumes: &[(&BlenderSetElement, Box3f)],
    solids: &[Box3f],
) -> SpatialEvalCheck {
    if hidden_volumes.is_empty() {
        return SpatialEvalCheck {
            id: "hidden_volume_occlusion".to_string(),
            label: "Hidden-Volume Ray Occlusion".to_string(),
            passed: true,
            detail: "No hidden volumes in scene".to_string(),
        };
    }

    let mut exposed = Vec::new();
    for (el, hv_box) in hidden_volumes {
        let vis = count_visible_hidden_volume_samples(
            spec.camera_pos,
            spec.camera_look_at,
            spec.focal_mm,
            aspect,
            hv_box,
            solids,
        );
        if vis > 0 {
            exposed.push(format!("{} ({vis} visible samples)", el.name));
        }
    }

    if exposed.is_empty() {
        SpatialEvalCheck {
            id: "hidden_volume_occlusion".to_string(),
            label: "Hidden-Volume Ray Occlusion".to_string(),
            passed: true,
            detail: format!("All {} hidden volume(s) fully occluded (0 visible samples)", hidden_volumes.len()),
        }
    } else {
        SpatialEvalCheck {
            id: "hidden_volume_occlusion".to_string(),
            label: "Hidden-Volume Ray Occlusion".to_string(),
            passed: false,
            detail: format!("Hidden volume exposed to camera: {}", exposed.join(", ")),
        }
    }
}

fn eval_line_of_action_180(spec: &BlenderSceneSpec, prev_cam: [f32; 3]) -> SpatialEvalCheck {
    // Define horizontal axis of action (anchor + unit direction in XZ):
    // 2+ characters -> line between first two characters; 1 character -> character's facing line.
    let (anchor, axis_dir) = if spec.characters.len() >= 2 {
        let a = spec.characters[0].pos;
        let b = spec.characters[1].pos;
        let d = Vec3f::new(b[0] - a[0], 0.0, b[2] - a[2]).normalize();
        if d.length() > 1e-4 {
            (a, d)
        } else {
            (a, yaw_to_forward(spec.characters[0].yaw_deg))
        }
    } else if let Some(ch) = spec.characters.first() {
        (ch.pos, yaw_to_forward(ch.yaw_deg))
    } else {
        let d = Vec3f::new(
            spec.camera_look_at[0] - prev_cam[0],
            0.0,
            spec.camera_look_at[2] - prev_cam[2],
        )
        .normalize();
        let perp = Vec3f::new(-d.z, 0.0, d.x);
        (spec.camera_look_at, perp)
    };

    let normal = Vec3f::new(-axis_dir.z, 0.0, axis_dir.x);
    let v_prev = Vec3f::new(prev_cam[0] - anchor[0], 0.0, prev_cam[2] - anchor[2]);
    let v_curr = Vec3f::new(
        spec.camera_pos[0] - anchor[0],
        0.0,
        spec.camera_pos[2] - anchor[2],
    );
    let side_prev = v_prev.dot(normal);
    let side_curr = v_curr.dot(normal);

    let crossed = if side_prev.abs() > 0.05 && side_curr.abs() > 0.05 {
        side_prev * side_curr < 0.0
    } else {
        // One camera sits near the axis; check whether camera jumped > 150 deg around anchor.
        let p_n = v_prev.normalize();
        let c_n = v_curr.normalize();
        p_n.length() > 1e-4 && c_n.length() > 1e-4 && p_n.dot(c_n) < -0.866
    };

    SpatialEvalCheck {
        id: "line_of_action_180".to_string(),
        label: "180-Degree Line of Action".to_string(),
        passed: !crossed,
        detail: if !crossed {
            format!("Camera stayed on same side of action axis (prev={side_prev:+.2}m, curr={side_curr:+.2}m)")
        } else {
            format!("180-degree violation: camera crossed action axis (prev={side_prev:+.2}m -> curr={side_curr:+.2}m)")
        },
    }
}

fn eval_gaze_and_framing(
    spec: &BlenderSceneSpec,
    aspect: f32,
) -> (SpatialEvalCheck, Vec<(&'static str, &'static str)>) {
    let cp = Vec3f::from_array(spec.camera_pos);
    let ct = Vec3f::from_array(spec.camera_look_at);
    let raw_fwd = ct.sub(cp);
    if raw_fwd.length() < 1e-4 {
        return (
            SpatialEvalCheck {
                id: "gaze_and_framing".to_string(),
                label: "Gaze & Screen Placement".to_string(),
                passed: false,
                detail: "Degenerate camera look-at equals camera position".to_string(),
            },
            Vec::new(),
        );
    }

    let fwd = raw_fwd.normalize();
    let right = fwd.cross(Vec3f::new(0.0, 1.0, 0.0)).normalize();
    let tan_v = (12.0 / spec.focal_mm.max(1.0)).abs();
    let tan_h = tan_v * aspect;

    let mut placements = Vec::with_capacity(spec.characters.len());
    let mut descriptions = Vec::with_capacity(spec.characters.len());
    let mut in_front_count = 0usize;

    for ch in &spec.characters {
        let eye = Vec3f::new(ch.pos[0], ch.pos[1] + posed_height_m(ch) * 0.9, ch.pos[2]);
        let delta = eye.sub(cp);
        let z_cam = delta.dot(fwd);
        let zone = if z_cam <= 0.1 {
            "behind-camera"
        } else {
            in_front_count += 1;
            let nx = delta.dot(right) / (z_cam * tan_h).max(1e-4);
            classify_horizontal_zone(nx)
        };
        let gaze = screen_gaze_direction(yaw_to_forward(ch.yaw_deg), spec.camera_pos, spec.camera_look_at);
        let name = if ch.label.is_empty() { &ch.id } else { &ch.label };
        descriptions.push(format!("{name}: {zone} (gaze {gaze})"));
        placements.push((zone, gaze));
    }

    let passed = spec.characters.is_empty() || in_front_count > 0;
    let detail = if descriptions.is_empty() {
        "No characters in scene".to_string()
    } else {
        descriptions.join(", ")
    };

    (
        SpatialEvalCheck {
            id: "gaze_and_framing".to_string(),
            label: "Gaze & Screen Placement".to_string(),
            passed,
            detail,
        },
        placements,
    )
}

fn classify_horizontal_zone(nx: f32) -> &'static str {
    if nx.abs() > 1.05 {
        "offscreen"
    } else if nx < -0.55 {
        "left"
    } else if nx < -0.15 {
        "center-left"
    } else if nx <= 0.15 {
        "center"
    } else if nx <= 0.55 {
        "center-right"
    } else {
        "right"
    }
}

fn eval_rainbow_arc(spec: &BlenderSceneSpec, aspect: f32) -> SpatialEvalCheck {
    let (passed, ratio, apex_top) = check_rainbow_arc(
        spec.sun_azimuth_deg,
        spec.sun_elevation_deg,
        spec.camera_pos,
        spec.camera_look_at,
        spec.focal_mm,
        aspect,
        false,
    );
    let apex_str = apex_top
        .map(|v| format!("{:.1}%", v * 100.0))
        .unwrap_or_else(|| "none".to_string());
    SpatialEvalCheck {
        id: "rainbow_arc".to_string(),
        label: "42-Degree Anti-Solar Rainbow Arc".to_string(),
        passed,
        detail: format!(
            "Arc in frame={:.1}%, apex from top={apex_str} (sun az={:.0} el={:.0})",
            ratio * 100.0,
            spec.sun_azimuth_deg,
            spec.sun_elevation_deg
        ),
    }
}

fn canonical_angle_label(angle: CanonicalAngle) -> &'static str {
    match angle {
        CanonicalAngle::Front0 => "Front0",
        CanonicalAngle::LeftNeg90 => "LeftNeg90",
        CanonicalAngle::RightPos90 => "RightPos90",
        CanonicalAngle::Back180 => "Back180",
    }
}
