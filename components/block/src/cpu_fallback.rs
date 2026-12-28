use serde::{Deserialize, Serialize};

/// 24mm vertical sensor gate for focal-length projection.
pub const SENSOR_HEIGHT_MM: f32 = 24.0;
pub const RAINBOW_HALF_ANGLE_DEG: f32 = 42.0;

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct Vec3f {
    pub x: f32,
    pub y: f32,
    pub z: f32,
}

impl Vec3f {
    pub const fn new(x: f32, y: f32, z: f32) -> Self {
        Self { x, y, z }
    }

    pub fn from_array(a: [f32; 3]) -> Self {
        Self::new(a[0], a[1], a[2])
    }

    pub fn sub(self, o: Self) -> Self {
        Self::new(self.x - o.x, self.y - o.y, self.z - o.z)
    }

    pub fn add(self, o: Self) -> Self {
        Self::new(self.x + o.x, self.y + o.y, self.z + o.z)
    }

    pub fn scale(self, s: f32) -> Self {
        Self::new(self.x * s, self.y * s, self.z * s)
    }

    pub fn dot(self, o: Self) -> f32 {
        self.x * o.x + self.y * o.y + self.z * o.z
    }

    pub fn cross(self, o: Self) -> Self {
        Self::new(
            self.y * o.z - self.z * o.y,
            self.z * o.x - self.x * o.z,
            self.x * o.y - self.y * o.x,
        )
    }

    pub fn length(self) -> f32 {
        self.dot(self).sqrt()
    }

    pub fn normalize(self) -> Self {
        let l = self.length();
        if l > 1e-6 {
            self.scale(1.0 / l)
        } else {
            Self::new(0.0, 0.0, 0.0)
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct Box3f {
    pub min: [f32; 3],
    pub max: [f32; 3],
}

impl Box3f {
    pub fn distance_to_point(&self, p: [f32; 3]) -> f32 {
        let cx = p[0].clamp(self.min[0], self.max[0]);
        let cy = p[1].clamp(self.min[1], self.max[1]);
        let cz = p[2].clamp(self.min[2], self.max[2]);
        Vec3f::from_array(p).sub(Vec3f::new(cx, cy, cz)).length()
    }

    /// Slab ray-AABB intersection for segment `origin + t * dir`, `t in [t_min, t_max]`.
    pub fn intersects_segment(&self, origin: Vec3f, dir: Vec3f, t_min: f32, t_max: f32) -> bool {
        let mut tmin = t_min;
        let mut tmax = t_max;
        let o = [origin.x, origin.y, origin.z];
        let d = [dir.x, dir.y, dir.z];
        for axis in 0..3 {
            if d[axis].abs() < 1e-7 {
                if o[axis] < self.min[axis] || o[axis] > self.max[axis] {
                    return false;
                }
            } else {
                let inv = 1.0 / d[axis];
                let mut t0 = (self.min[axis] - o[axis]) * inv;
                let mut t1 = (self.max[axis] - o[axis]) * inv;
                if t0 > t1 {
                    std::mem::swap(&mut t0, &mut t1);
                }
                tmin = tmin.max(t0);
                tmax = tmax.min(t1);
                if tmax < tmin {
                    return false;
                }
            }
        }
        true
    }
}

/// Character `yaw_deg` (0 = +Z South, 90 = +X East, 180 = -Z North, 270 = -X West) to unit forward vector.
pub fn yaw_to_forward(yaw_deg: f32) -> Vec3f {
    let r = yaw_deg.to_radians();
    Vec3f::new(r.sin(), 0.0, r.cos())
}

/// Compass azimuth (0 = North, 90 = East, 180 = South, 270 = West) from `yaw_deg`.
pub fn yaw_to_azimuth(yaw_deg: f32) -> f32 {
    (180.0 - yaw_deg).rem_euclid(360.0)
}

/// Sun unit direction vector `(sin a cos e, sin e, -cos a cos e)`.
pub fn sun_dir(azimuth_deg: f32, elevation_deg: f32) -> Vec3f {
    let a = azimuth_deg.to_radians();
    let e = elevation_deg.to_radians();
    Vec3f::new(a.sin() * e.cos(), e.sin(), -a.cos() * e.cos()).normalize()
}

/// Projected height ratio of `real_height_m` on a 24mm vertical sensor at `distance_m`.
pub fn face_height_ratio(focal_mm: f32, face_height_m: f32, distance_m: f32) -> f32 {
    (focal_mm * face_height_m) / (SENSOR_HEIGHT_MM * distance_m.max(1e-4))
}

/// Passage width & height check: `body_width + 0.20 <= opening_width` and `height + 0.05 <= opening_height`.
pub fn check_passage_clearance(
    combined_body_width_m: f32,
    max_posed_height_m: f32,
    opening_width_m: f32,
    opening_height_m: f32,
) -> (bool, f32, f32) {
    let req_w = combined_body_width_m + 0.20;
    let req_h = max_posed_height_m + 0.05;
    (
        req_w <= opening_width_m + 1e-4 && req_h <= opening_height_m + 1e-4,
        req_w,
        req_h,
    )
}

/// Ground contact check: `|contact_y - floor_y| <= 0.02 m`.
pub fn check_ground_contact(contact_y_m: f32, floor_y_m: f32) -> bool {
    (contact_y_m - floor_y_m).abs() <= 0.02 + 1e-4
}

/// Camera clearance check: distance to every solid box >= 0.20 m and height above ground >= 0.20 m.
pub fn check_camera_clearance(cam_pos: [f32; 3], ground_y: f32, solids: &[Box3f]) -> (bool, f32) {
    let mut min_d = (cam_pos[1] - ground_y).max(0.0);
    for b in solids {
        min_d = min_d.min(b.distance_to_point(cam_pos));
    }
    (min_d >= 0.20 - 1e-4, min_d)
}

/// Compute screen-space gaze direction (`"left"`, `"right"`, `"camera"`, `"away"`) from 3D coordinates.
pub fn screen_gaze_direction(head_forward: Vec3f, cam_pos: [f32; 3], cam_target: [f32; 3]) -> &'static str {
    let fwd = Vec3f::from_array(cam_target).sub(Vec3f::from_array(cam_pos)).normalize();
    let right = fwd.cross(Vec3f::new(0.0, 1.0, 0.0)).normalize();
    let hf = Vec3f::new(head_forward.x, 0.0, head_forward.z).normalize();
    let r_dot = hf.dot(right);
    let f_dot = hf.dot(Vec3f::new(fwd.x, 0.0, fwd.z).normalize());
    if r_dot.abs() < 0.15 {
        if f_dot < 0.0 { "camera" } else { "away" }
    } else if r_dot > 0.0 {
        "right"
    } else {
        "left"
    }
}

/// Ray-cast hidden-volume visibility check (CPU zero-Blender fallback):
/// samples a 9x5x9 grid inside `hidden_volume`, checks if each point lies inside the camera frustum
/// AND has an unoccluded line-of-sight past all `occluders`. Returns number of visible sample points (0 = PASS).
pub fn count_visible_hidden_volume_samples(
    cam_pos: [f32; 3],
    cam_target: [f32; 3],
    focal_mm: f32,
    aspect: f32,
    hidden_volume: &Box3f,
    occluders: &[Box3f],
) -> usize {
    let cp = Vec3f::from_array(cam_pos);
    let ct = Vec3f::from_array(cam_target);
    let fwd = ct.sub(cp).normalize();
    let right = fwd.cross(Vec3f::new(0.0, 1.0, 0.0)).normalize();
    let up = right.cross(fwd).normalize();

    let tan_half_v = (12.0 / focal_mm.max(1.0)).abs();
    let tan_half_h = tan_half_v * aspect;

    let mut visible = 0usize;
    let nx = 9usize;
    let ny = 5usize;
    let nz = 9usize;
    for ix in 0..nx {
        let fx = ix as f32 / (nx - 1) as f32;
        let x = hidden_volume.min[0] + (hidden_volume.max[0] - hidden_volume.min[0]) * fx;
        for iy in 0..ny {
            let fy = iy as f32 / (ny - 1) as f32;
            let y = hidden_volume.min[1] + (hidden_volume.max[1] - hidden_volume.min[1]) * fy;
            for iz in 0..nz {
                let fz = iz as f32 / (nz - 1) as f32;
                let z = hidden_volume.min[2] + (hidden_volume.max[2] - hidden_volume.min[2]) * fz;
                let pt = Vec3f::new(x, y, z);
                let delta = pt.sub(cp);
                let z_cam = delta.dot(fwd);
                if z_cam <= 0.1 {
                    continue;
                }
                let x_cam = delta.dot(right);
                let y_cam = delta.dot(up);
                if x_cam.abs() > z_cam * tan_half_h || y_cam.abs() > z_cam * tan_half_v {
                    continue;
                }
                let dist = delta.length();
                let dir = delta.scale(1.0 / dist);
                let occluded = occluders
                    .iter()
                    .any(|b| b.intersects_segment(cp, dir, 0.05, dist - 1e-3));
                if !occluded {
                    visible += 1;
                }
            }
        }
    }
    visible
}

/// Evaluate 42-degree anti-solar rainbow projection in CPU fallback.
/// Returns `(passed, arc_in_frame_ratio, apex_from_top_ratio)`.
pub fn check_rainbow_arc(
    sun_azimuth_deg: f32,
    sun_elevation_deg: f32,
    cam_pos: [f32; 3],
    cam_target: [f32; 3],
    focal_mm: f32,
    aspect: f32,
    partial: bool,
) -> (bool, f32, Option<f32>) {
    if sun_elevation_deg < 0.0 || sun_elevation_deg >= RAINBOW_HALF_ANGLE_DEG {
        return (false, 0.0, None);
    }
    let sdir = sun_dir(sun_azimuth_deg, sun_elevation_deg);
    let anti = sdir.scale(-1.0);
    let cp = Vec3f::from_array(cam_pos);
    let ct = Vec3f::from_array(cam_target);
    let fwd = ct.sub(cp).normalize();
    let right = fwd.cross(Vec3f::new(0.0, 1.0, 0.0)).normalize();
    let up = right.cross(fwd).normalize();

    let cam_h = Vec3f::new(fwd.x, 0.0, fwd.z).normalize();
    let anti_h = Vec3f::new(anti.x, 0.0, anti.z).normalize();
    if cam_h.dot(anti_h) <= 0.0 {
        return (false, 0.0, None);
    }

    let tan_v = 12.0 / focal_mm.max(1.0);
    let tan_h = tan_v * aspect;
    let project_ndc = |dir: Vec3f| -> Option<(f32, f32)> {
        let zc = dir.dot(fwd);
        if zc <= 0.01 {
            return None;
        }
        let nx = dir.dot(right) / (zc * tan_h);
        let ny = dir.dot(up) / (zc * tan_v);
        Some((nx, ny))
    };

    let u_right = anti.cross(Vec3f::new(0.0, 1.0, 0.0)).normalize();
    let u_up = u_right.cross(anti).normalize();
    let r = RAINBOW_HALF_ANGLE_DEG.to_radians();
    let (cr, sr) = (r.cos(), r.sin());

    let mut above = 0usize;
    let mut inside = 0usize;
    for i in 0..360 {
        let phi = (i as f32 / 360.0) * std::f32::consts::TAU;
        let dir = anti
            .scale(cr)
            .add(u_up.scale(phi.cos() * sr))
            .add(u_right.scale(phi.sin() * sr))
            .normalize();
        if dir.y >= 0.0 {
            above += 1;
            if let Some((nx, ny)) = project_ndc(dir) {
                if nx.abs() <= 1.0 && ny.abs() <= 1.0 {
                    inside += 1;
                }
            }
        }
    }
    let ratio = if above > 0 { inside as f32 / above as f32 } else { 0.0 };
    let apex_dir = anti.scale(cr).add(u_up.scale(sr)).normalize();
    let apex_top = project_ndc(apex_dir).map(|(_, ny)| (1.0 - ny) * 0.5);

    let passed = if partial {
        ratio > 0.05
    } else {
        ratio >= 0.70 && apex_top.map(|t| (0.10..=1.0).contains(&t)).unwrap_or(false)
    };
    (passed, ratio, apex_top)
}
