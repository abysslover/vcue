//! Hollow-room / doorway-cutout architecture expansion and headless Blender 4.x/5.x
//! Python scene-builder + dual-phase (Start & End pose) multi-pass renderer script.

use crate::blender_cli::BlenderSetElement;

const MIN_WALL_SLICE_M: f32 = 0.02;
const DOORWAY_BORDER_MARGIN_M: f32 = 0.45;
const DOORWAY_WALL_Z_TOL_M: f32 = 0.38;

#[derive(Debug, Clone, Copy)]
struct LocalBox {
    x0: f32,
    x1: f32,
    y0: f32,
    y1: f32,
    z0: f32,
    z1: f32,
}

impl LocalBox {
    fn width_x(&self) -> f32 {
        self.x1 - self.x0
    }
    fn height_y(&self) -> f32 {
        self.y1 - self.y0
    }
    fn depth_z(&self) -> f32 {
        self.z1 - self.z0
    }
    fn overlaps_y(&self, other: &LocalBox) -> bool {
        self.y1 > other.y0 + MIN_WALL_SLICE_M && self.y0 < other.y1 - MIN_WALL_SLICE_M
    }
    fn near_xz(&self, other: &LocalBox, margin: f32) -> bool {
        self.x0 <= other.x1 + margin
            && self.x1 >= other.x0 - margin
            && self.z0 <= other.z1 + margin
            && self.z1 >= other.z0 - margin
    }
}

fn is_doorway_kind(kind: &str) -> bool {
    matches!(
        kind.trim().to_ascii_lowercase().as_str(),
        "doorway" | "door" | "opening" | "arch"
    )
}

fn is_enclosure_kind(kind: &str) -> bool {
    matches!(
        kind.trim().to_ascii_lowercase().as_str(),
        "shelter" | "building" | "structure" | "architecture" | "house" | "hut" | "tent" | "room"
    )
}

fn is_wall_kind(kind: &str) -> bool {
    matches!(
        kind.trim().to_ascii_lowercase().as_str(),
        "wall" | "architecture" | "structure" | "shelter" | "building" | "tent"
    )
}

/// Transform a doorway element into the local space of `host` (origin at `host.position`,
/// rotated by `-host.yaw_deg` around Y).
fn doorway_in_host_local(door: &BlenderSetElement, host: &BlenderSetElement) -> LocalBox {
    let dx = door.position[0] - host.position[0];
    let dy = door.position[1] - host.position[1];
    let dz = door.position[2] - host.position[2];
    let rad = (-host.yaw_deg).to_radians();
    let (s, c) = rad.sin_cos();
    let lx = dx * c + dz * s;
    let lz = -dx * s + dz * c;

    let rel_yaw = (door.yaw_deg - host.yaw_deg).to_radians();
    let rc = rel_yaw.cos().abs();
    let rs = rel_yaw.sin().abs();
    let dsx = door.size[0].abs();
    let dsy = door.size[1].abs();
    let dsz = door.size[2].abs();
    let hx = 0.5 * (rc * dsx + rs * dsz);
    let hz = 0.5 * (rs * dsx + rc * dsz);
    LocalBox {
        x0: lx - hx,
        x1: lx + hx,
        y0: dy,
        y1: dy + dsy,
        z0: lz - hz,
        z1: lz + hz,
    }
}

/// Convert a local sub-box back into a world-space `BlenderSetElement` inheriting `host`'s yaw.
fn local_box_to_world_element(
    host: &BlenderSetElement,
    suffix: &str,
    b: LocalBox,
) -> BlenderSetElement {
    let lcx = 0.5 * (b.x0 + b.x1);
    let lcz = 0.5 * (b.z0 + b.z1);
    let rad = host.yaw_deg.to_radians();
    let (s, c) = rad.sin_cos();
    let wx = host.position[0] + (lcx * c + lcz * s);
    let wz = host.position[2] + (-lcx * s + lcz * c);
    let wy = host.position[1] + b.y0;
    BlenderSetElement {
        id: format!("{}_{}", host.id, suffix),
        name: format!("{} ({})", host.name, suffix),
        kind: "wall".to_string(),
        position: [wx, wy, wz],
        size: [b.width_x(), b.height_y(), b.depth_z()],
        yaw_deg: host.yaw_deg,
        is_hidden_volume: false,
    }
}

/// Split an axis-aligned wall panel around every overlapping/bordering doorway,
/// producing left jamb, right jamb, lintel header above opening, and sill (if raised).
fn split_wall_around_doorways(panel: LocalBox, doors: &[LocalBox]) -> Vec<LocalBox> {
    let along_x = panel.width_x() >= panel.depth_z();
    let mut pieces = vec![panel];

    for door in doors {
        let mut next = Vec::with_capacity(pieces.len() + 3);
        for p in pieces {
            let perp_near = if along_x {
                door.z0 <= p.z1 + DOORWAY_WALL_Z_TOL_M && door.z1 >= p.z0 - DOORWAY_WALL_Z_TOL_M
            } else {
                door.x0 <= p.x1 + DOORWAY_WALL_Z_TOL_M && door.x1 >= p.x0 - DOORWAY_WALL_Z_TOL_M
            };
            if !perp_near {
                next.push(p);
                continue;
            }
            let oy0 = p.y0.max(door.y0);
            let oy1 = p.y1.min(door.y1);
            if oy1 - oy0 <= MIN_WALL_SLICE_M {
                next.push(p);
                continue;
            }
            if along_x {
                let ox0 = p.x0.max(door.x0);
                let ox1 = p.x1.min(door.x1);
                if ox1 - ox0 <= MIN_WALL_SLICE_M {
                    next.push(p);
                    continue;
                }
                if ox0 - p.x0 > MIN_WALL_SLICE_M {
                    next.push(LocalBox { x1: ox0, ..p });
                }
                if p.x1 - ox1 > MIN_WALL_SLICE_M {
                    next.push(LocalBox { x0: ox1, ..p });
                }
                if p.y1 - oy1 > MIN_WALL_SLICE_M {
                    next.push(LocalBox { x0: ox0, x1: ox1, y0: oy1, ..p });
                }
                if oy0 - p.y0 > MIN_WALL_SLICE_M {
                    next.push(LocalBox { x0: ox0, x1: ox1, y1: oy0, ..p });
                }
            } else {
                let oz0 = p.z0.max(door.z0);
                let oz1 = p.z1.min(door.z1);
                if oz1 - oz0 <= MIN_WALL_SLICE_M {
                    next.push(p);
                    continue;
                }
                if oz0 - p.z0 > MIN_WALL_SLICE_M {
                    next.push(LocalBox { z1: oz0, ..p });
                }
                if p.z1 - oz1 > MIN_WALL_SLICE_M {
                    next.push(LocalBox { z0: oz1, ..p });
                }
                if p.y1 - oy1 > MIN_WALL_SLICE_M {
                    next.push(LocalBox { z0: oz0, z1: oz1, y0: oy1, ..p });
                }
                if oy0 - p.y0 > MIN_WALL_SLICE_M {
                    next.push(LocalBox { z0: oz0, z1: oz1, y1: oy0, ..p });
                }
            }
        }
        pieces = next;
    }
    pieces
}

/// Expand any building/shelter enclosure or standalone wall overlapping/bordering a `Doorway`
/// into a hollow room (floor, roof/ceiling, back/left/right walls, and doorway-split front wall
/// with left jamb, right jamb, and lintel header) so cameras inside the room can look cleanly
/// out through the open doorway.
pub fn expand_hollow_architecture(
    elements: &[BlenderSetElement],
    ground_y: f32,
) -> Vec<BlenderSetElement> {
    let doorways: Vec<&BlenderSetElement> = elements
        .iter()
        .filter(|e| !e.is_hidden_volume && is_doorway_kind(&e.kind))
        .collect();
    if doorways.is_empty() {
        return elements.to_vec();
    }

    let mut out = Vec::with_capacity(elements.len() + 8);
    for el in elements {
        if el.is_hidden_volume || is_doorway_kind(&el.kind) {
            out.push(el.clone());
            continue;
        }
        let sx = el.size[0].abs();
        let sy = el.size[1].abs();
        let sz = el.size[2].abs();
        let host_local = LocalBox {
            x0: -0.5 * sx,
            x1: 0.5 * sx,
            y0: 0.0,
            y1: sy,
            z0: -0.5 * sz,
            z1: 0.5 * sz,
        };
        let local_doors: Vec<LocalBox> = doorways
            .iter()
            .map(|d| doorway_in_host_local(d, el))
            .filter(|db| host_local.overlaps_y(db) && host_local.near_xz(db, DOORWAY_BORDER_MARGIN_M))
            .collect();

        if local_doors.is_empty() {
            out.push(el.clone());
            continue;
        }

        if is_enclosure_kind(&el.kind) && sx >= 1.5 && sz >= 1.5 && sy >= 1.2 {
            let t = (sx.min(sz) * 0.12).clamp(0.14, 0.24);
            let floor_t = if el.position[1] <= ground_y + 0.15 {
                (sy * 0.04).clamp(0.05, 0.08)
            } else {
                0.0
            };
            let roof_t = t.min(sy * 0.15).max(0.08);
            if floor_t > 0.0 {
                let floor = LocalBox { y0: 0.0, y1: floor_t, ..host_local };
                out.push(local_box_to_world_element(el, "floor", floor));
            }
            let roof = LocalBox { y0: sy - roof_t, y1: sy, ..host_local };
            out.push(local_box_to_world_element(el, "roof", roof));

            let wy0 = floor_t;
            let wy1 = (sy - roof_t).max(wy0 + 0.1);
            let walls = [
                ("south", LocalBox { x0: host_local.x0, x1: host_local.x1, y0: wy0, y1: wy1, z0: host_local.z1 - t, z1: host_local.z1 }),
                ("north", LocalBox { x0: host_local.x0, x1: host_local.x1, y0: wy0, y1: wy1, z0: host_local.z0, z1: host_local.z0 + t }),
                ("west", LocalBox { x0: host_local.x0, x1: host_local.x0 + t, y0: wy0, y1: wy1, z0: host_local.z0 + t, z1: host_local.z1 - t }),
                ("east", LocalBox { x0: host_local.x1 - t, x1: host_local.x1, y0: wy0, y1: wy1, z0: host_local.z0 + t, z1: host_local.z1 - t }),
            ];
            for (tag, wall_box) in walls {
                let pieces = split_wall_around_doorways(wall_box, &local_doors);
                for (i, piece) in pieces.into_iter().enumerate() {
                    let sfx = if i == 0 { format!("wall_{tag}") } else { format!("wall_{tag}_{i}") };
                    out.push(local_box_to_world_element(el, &sfx, piece));
                }
            }
        } else if is_wall_kind(&el.kind) {
            let pieces = split_wall_around_doorways(host_local, &local_doors);
            for (i, piece) in pieces.into_iter().enumerate() {
                out.push(local_box_to_world_element(el, &format!("seg_{i}"), piece));
            }
        } else {
            out.push(el.clone());
        }
    }
    out
}

/// Deterministic VCUE Blender scene-builder and dual-phase (Start & End pose) multi-pass renderer.
/// Compatible with both Blender 4.0.2 and Blender 5.2.x in headless CPU Cycles mode.
pub const BLENDER_DRIVER_SCRIPT: &str = r#"
import bpy, bmesh, json, math, os, sys
from mathutils import Vector, Euler

def v_to_b(p): return Vector((float(p[0]), -float(p[2]), float(p[1])))

def enable_nodes(item):
    if hasattr(item, "use_nodes"):
        try: item.use_nodes = True
        except Exception: pass

def make_principled(name, rgba, rough=0.72):
    m = bpy.data.materials.new(name); enable_nodes(m)
    nt = m.node_tree; nt.nodes.clear()
    bsdf = nt.nodes.new("ShaderNodeBsdfPrincipled")
    bsdf.inputs["Base Color"].default_value = rgba
    bsdf.inputs["Roughness"].default_value = rough
    out = nt.nodes.new("ShaderNodeOutputMaterial")
    nt.links.new(bsdf.outputs["BSDF"], out.inputs["Surface"])
    return m

def make_emission(name, rgb, strength=1.0):
    m = bpy.data.materials.new(name); enable_nodes(m)
    nt = m.node_tree; nt.nodes.clear()
    em = nt.nodes.new("ShaderNodeEmission")
    em.inputs["Color"].default_value = (rgb[0], rgb[1], rgb[2], 1.0)
    em.inputs["Strength"].default_value = strength
    out = nt.nodes.new("ShaderNodeOutputMaterial")
    nt.links.new(em.outputs["Emission"], out.inputs["Surface"])
    return m

def make_depth_mat(near_m, far_m):
    m = bpy.data.materials.new("VCUE_DepthOverride"); enable_nodes(m)
    nt = m.node_tree; nt.nodes.clear()
    cam = nt.nodes.new("ShaderNodeCameraData")
    mr = nt.nodes.new("ShaderNodeMapRange"); mr.clamp = True
    mr.inputs["From Min"].default_value = float(near_m)
    mr.inputs["From Max"].default_value = float(far_m)
    mr.inputs["To Min"].default_value = 1.0
    mr.inputs["To Max"].default_value = 0.0
    em = nt.nodes.new("ShaderNodeEmission")
    out = nt.nodes.new("ShaderNodeOutputMaterial")
    nt.links.new(cam.outputs["View Z Depth"], mr.inputs["Value"])
    nt.links.new(mr.outputs["Result"], em.inputs["Color"])
    nt.links.new(em.outputs["Emission"], out.inputs["Surface"])
    return m

def set_world_bg(scene, rgba, strength):
    if scene.world is None: scene.world = bpy.data.worlds.new("VCUE_World")
    w = scene.world; enable_nodes(w)
    nt = w.node_tree; nt.nodes.clear()
    bg = nt.nodes.new("ShaderNodeBackground")
    bg.inputs["Color"].default_value = rgba; bg.inputs["Strength"].default_value = strength
    out = nt.nodes.new("ShaderNodeOutputWorld")
    nt.links.new(bg.outputs["Background"], out.inputs["Surface"])

def link_mesh(col, name, bm, loc, rot=(0.0, 0.0, 0.0), scale=(1.0, 1.0, 1.0), parent=None, mat=None):
    mesh = bpy.data.meshes.new(name + "_Mesh"); bm.to_mesh(mesh); bm.free()
    obj = bpy.data.objects.new(name, mesh)
    obj.location = loc; obj.rotation_euler = rot; obj.scale = scale
    if mat is not None: obj.data.materials.append(mat)
    col.objects.link(obj)
    if parent is not None: obj.parent = parent
    return obj

def add_box(col, name, dims, loc, rot=(0.0, 0.0, 0.0), parent=None, mat=None):
    bm = bmesh.new(); bmesh.ops.create_cube(bm, size=1.0)
    sc = (max(dims[0], 0.01), max(dims[1], 0.01), max(dims[2], 0.01))
    return link_mesh(col, name, bm, loc, rot, sc, parent, mat)

def add_cyl(col, name, radius, depth, loc, rot=(0.0, 0.0, 0.0), parent=None, mat=None):
    bm = bmesh.new()
    bmesh.ops.create_cone(bm, cap_ends=True, cap_tris=False, segments=14, radius1=radius, radius2=radius, depth=depth)
    return link_mesh(col, name, bm, loc, rot, (1.0, 1.0, 1.0), parent, mat)

def add_sphere(col, name, radius, loc, parent=None, mat=None):
    bm = bmesh.new(); bmesh.ops.create_uvsphere(bm, u_segments=14, v_segments=10, radius=radius)
    return link_mesh(col, name, bm, loc, (0.0, 0.0, 0.0), (1.0, 1.0, 1.0), parent, mat)

POSE_PRESETS = {
    "standing": (0.94, 0.0, 0.0, 0.0, (0.08, 0.14, 0.0), (-0.12, 0.0, 0.0), (0.08, -0.14, 0.0), (-0.12, 0.0, 0.0), (0.0, 0.0, 0.0), (0.0, 0.0, 0.0)),
    "looking_up": (0.94, -0.10, -0.52, 0.0, (-0.55, 0.30, 0.0), (-0.35, 0.0, 0.0), (-0.55, -0.30, 0.0), (-0.35, 0.0, 0.0), (0.0, 0.0, 0.0), (0.0, 0.0, 0.0)),
    "walking_backward_cloak": (0.92, 0.08, 0.0, 0.0, (-1.25, 0.48, 0.25), (-0.60, 0.0, 0.0), (-1.25, -0.48, -0.25), (-0.60, 0.0, 0.0), (0.28, 0.0, 0.0), (-0.28, 0.0, 0.0)),
    "kneeling": (0.56, 0.18, 0.24, 0.0, (-0.50, 0.22, 0.0), (-0.85, 0.0, 0.0), (-0.50, -0.22, 0.0), (-0.85, 0.0, 0.0), (1.25, 0.0, 0.0), (1.25, 0.0, 0.0)),
    "sitting": (0.48, 0.04, 0.05, 0.0, (-0.35, 0.16, 0.0), (-0.75, 0.0, 0.0), (-0.35, -0.16, 0.0), (-0.75, 0.0, 0.0), (-1.30, 0.0, 0.0), (-1.30, 0.0, 0.0)),
    "proclaiming": (0.95, -0.06, -0.18, 0.0, (-0.45, 0.55, 0.0), (-0.25, 0.0, 0.0), (-2.25, -0.30, 0.0), (-0.20, 0.0, 0.0), (0.12, 0.0, 0.0), (-0.12, 0.0, 0.0)),
    "resting_aged": (0.26, -0.85, -0.20, 0.18, (0.15, 0.42, 0.0), (-0.15, 0.0, 0.0), (0.15, -0.42, 0.0), (-0.15, 0.0, 0.0), (-1.38, 0.08, 0.0), (-1.32, -0.08, 0.0)),
}

POSE_COLORS = {
    "head": (1.0, 0.88, 0.08), "torso": (0.95, 0.12, 0.55),
    "l_upper_arm": (0.10, 0.92, 0.25), "l_lower_arm": (0.45, 1.0, 0.15),
    "r_upper_arm": (1.0, 0.22, 0.10), "r_lower_arm": (1.0, 0.55, 0.08),
    "l_leg": (0.10, 0.48, 1.0), "r_leg": (0.62, 0.18, 1.0),
}

def tag_limb(obj, cid, part):
    obj["vcue_role"] = "character_limb"; obj["vcue_char_id"] = cid
    obj["vcue_part"] = part; obj["vcue_pose_rgb"] = list(POSE_COLORS.get(part, (0.9, 0.9, 0.9)))

def build_mannequin(col, ch, idx):
    cid = ch["id"]
    hm = max(float(ch.get("height_m", 1.80)), 0.50)
    s = hm / 1.80
    pose_name = str(ch.get("pose", "standing")).strip().lower()
    pz_r, t_rx, h_rx, h_rz, lau, lal, rau, ral, ll, rl = POSE_PRESETS.get(pose_name, POSE_PRESETS["standing"])
    root = bpy.data.objects.new(f"VCUE_Char_{cid}", None)
    root.empty_display_type = "ARROWS"; root.empty_display_size = 0.35 * s
    root.location = v_to_b(ch["pos"])
    root.rotation_euler = Euler((0.0, 0.0, math.radians(float(ch.get("yaw_deg", 0.0)))), "XYZ")
    root["vcue_role"] = "character_root"; root["vcue_char_id"] = cid
    root["vcue_height_m"] = hm; root["vcue_pose"] = pose_name
    if ch.get("end_pos") is not None: root["vcue_end_pos"] = [float(v) for v in ch["end_pos"]]
    if ch.get("end_yaw_deg") is not None: root["vcue_end_yaw_deg"] = float(ch["end_yaw_deg"])
    if ch.get("end_pose") is not None: root["vcue_end_pose"] = str(ch["end_pose"]).strip().lower()
    col.objects.link(root)

    pal = [(0.76, 0.54, 0.36, 1.0), (0.36, 0.56, 0.74, 1.0), (0.50, 0.68, 0.42, 1.0), (0.70, 0.44, 0.58, 1.0)]
    bmat = make_principled(f"VCUE_CharMat_{cid}", pal[idx % len(pal)], 0.62)
    hmat = make_principled(f"VCUE_HeadMat_{cid}", (0.86, 0.73, 0.60, 1.0), 0.55)
    pz, torso_h = pz_r * s, 0.54 * s
    torso = add_box(col, f"{cid}_torso", (0.36*s, 0.22*s, torso_h), (0.0, 0.0, pz + torso_h*0.5), (t_rx, 0.0, 0.0), root, bmat)
    torso["vcue_joint"] = "torso"; tag_limb(torso, cid, "torso")
    head = add_sphere(col, f"{cid}_head", 0.115*s, (0.0, -0.02*s, pz + torso_h + 0.16*s), root, hmat)
    head.rotation_euler = Euler((h_rx, 0.0, h_rz), "XYZ"); head["vcue_joint"] = "head"; tag_limb(head, cid, "head")
    tag_limb(add_box(col, f"{cid}_nose", (0.04*s, 0.06*s, 0.04*s), (0.0, -0.12*s, 0.0), (0.0, 0.0, 0.0), head, hmat), cid, "head")

    sh_z = pz + torso_h - 0.06 * s
    for side, sx, urot, lrot, upart, lpart in [("L", -0.24*s, lau, lal, "l_upper_arm", "l_lower_arm"), ("R", 0.24*s, rau, ral, "r_upper_arm", "r_lower_arm")]:
        sh = bpy.data.objects.new(f"{cid}_{side}_sh", None)
        sh.location = (sx, 0.0, sh_z); sh.rotation_euler = Euler(urot, "XYZ"); sh.parent = root
        sh["vcue_joint"] = f"{side.lower()}_sh"; col.objects.link(sh)
        tag_limb(add_cyl(col, f"{cid}_{upart}", 0.048*s, 0.30*s, (0.0, 0.0, -0.15*s), (0.0, 0.0, 0.0), sh, bmat), cid, upart)
        elb = bpy.data.objects.new(f"{cid}_{side}_el", None)
        elb.location = (0.0, 0.0, -0.30*s); elb.rotation_euler = Euler(lrot, "XYZ"); elb.parent = sh
        elb["vcue_joint"] = f"{side.lower()}_el"; col.objects.link(elb)
        tag_limb(add_cyl(col, f"{cid}_{lpart}", 0.040*s, 0.28*s, (0.0, 0.0, -0.14*s), (0.0, 0.0, 0.0), elb, bmat), cid, lpart)

    leg_len = max(0.32 * s, pz)
    for side, hx, lrot, lpart in [("L", -0.10*s, ll, "l_leg"), ("R", 0.10*s, rl, "r_leg")]:
        hip = bpy.data.objects.new(f"{cid}_{side}_hip", None)
        hip.location = (hx, 0.0, pz); hip.rotation_euler = Euler(lrot, "XYZ"); hip.parent = root
        hip["vcue_joint"] = f"{side.lower()}_hip"; col.objects.link(hip)
        tag_limb(add_cyl(col, f"{cid}_{lpart}", 0.062*s, leg_len, (0.0, 0.0, -leg_len*0.5), (0.0, 0.0, 0.0), hip, bmat), cid, lpart)

def apply_end_poses(scene):
    for root in [o for o in scene.objects if o.get("vcue_role") == "character_root"]:
        if root.get("vcue_end_pos") is not None:
            root.location = v_to_b(root["vcue_end_pos"])
        if root.get("vcue_end_yaw_deg") is not None:
            root.rotation_euler = Euler((0.0, 0.0, math.radians(float(root["vcue_end_yaw_deg"]))), "XYZ")
        ep = root.get("vcue_end_pose")
        if ep and ep != root.get("vcue_pose"):
            s = max(float(root.get("vcue_height_m", 1.80)), 0.50) / 1.80
            pz_r, t_rx, h_rx, h_rz, lau, lal, rau, ral, ll, rl = POSE_PRESETS.get(str(ep).lower(), POSE_PRESETS["standing"])
            pz, torso_h = pz_r * s, 0.54 * s
            sh_z = pz + torso_h - 0.06 * s
            jmap = {
                "torso": ((0.0, 0.0, pz + torso_h*0.5), (t_rx, 0.0, 0.0)),
                "head": ((0.0, -0.02*s, pz + torso_h + 0.16*s), (h_rx, 0.0, h_rz)),
                "l_sh": ((-0.24*s, 0.0, sh_z), lau), "r_sh": ((0.24*s, 0.0, sh_z), rau),
                "l_el": ((0.0, 0.0, -0.30*s), lal), "r_el": ((0.0, 0.0, -0.30*s), ral),
                "l_hip": ((-0.10*s, 0.0, pz), ll), "r_hip": ((0.10*s, 0.0, pz), rl),
            }
            stack = list(root.children)
            while stack:
                c = stack.pop()
                stack.extend(c.children)
                jt = c.get("vcue_joint")
                if jt in jmap:
                    c.location = jmap[jt][0]; c.rotation_euler = Euler(jmap[jt][1], "XYZ")
            root["vcue_pose"] = str(ep).lower()
    if scene.camera is not None and scene.get("vcue_end_cam_pos") is not None:
        cloc = v_to_b(scene["vcue_end_cam_pos"])
        ctgt = v_to_b(scene.get("vcue_end_cam_look_at") or scene.get("vcue_cam_target") or [0.0, 1.4, 0.0])
        lv = ctgt - cloc
        if lv.length < 1e-4: lv = Vector((0.0, 1.0, 0.0))
        scene.camera.location = cloc; scene.camera.rotation_euler = lv.to_track_quat("-Z", "Y").to_euler()
        if scene.get("vcue_end_cam_look_at") is not None:
            scene["vcue_cam_target"] = list(scene["vcue_end_cam_look_at"])
    bpy.context.view_layer.update()

def build_scene(spec):
    bpy.ops.wm.read_factory_settings(use_empty=True)
    scene = bpy.context.scene; col = scene.collection
    gy = float(spec.get("ground_y", 0.0))
    g = add_box(col, "VCUE_Ground", (48.0, 48.0, 0.08), (0.0, 0.0, gy - 0.04), (0.0, 0.0, 0.0), None, make_principled("VCUE_GroundMat", (0.40, 0.37, 0.32, 1.0), 0.90))
    g["vcue_role"] = "ground"
    wall_mat = make_principled("VCUE_WallMat", (0.58, 0.52, 0.44, 1.0), 0.84)
    prop_mat = make_principled("VCUE_PropMat", (0.50, 0.45, 0.38, 1.0), 0.75)
    frame_mat = make_principled("VCUE_DoorFrameMat", (0.42, 0.30, 0.20, 1.0), 0.78)

    for el in spec.get("elements", []):
        eid, kind = el["id"], str(el.get("kind", "box")).strip().lower()
        pos, sz = el["position"], el["size"]
        sx, sy, sz_d = max(float(sz[0]), 0.02), max(float(sz[1]), 0.02), max(float(sz[2]), 0.02)
        yaw = math.radians(float(el.get("yaw_deg", 0.0)))
        center = Vector((float(pos[0]), -float(pos[2]), float(pos[1]) + sy * 0.5))
        if el.get("is_hidden_volume", False):
            hv = add_box(col, f"VCUE_Hidden_{eid}", (sx, sz_d, sy), center, (0.0, 0.0, yaw))
            hv.display_type = "WIRE"; hv.hide_render = True; hv["vcue_role"] = "hidden_volume"
        elif kind in ("doorway", "door", "opening", "arch"):
            dr = bpy.data.objects.new(f"VCUE_Door_{eid}", None)
            dr.location = Vector((float(pos[0]), -float(pos[2]), float(pos[1]))); dr.rotation_euler = Euler((0.0, 0.0, yaw), "XYZ")
            col.objects.link(dr)
            pt, dd, ow = max(0.08, min(sx, sz_d)*0.15), max(0.12, min(sx, sz_d)), max(sx, sz_d)
            if sx >= sz_d:
                for tag, ox in [("L", -(ow*0.5 + pt*0.5)), ("R", ow*0.5 + pt*0.5)]:
                    add_box(col, f"VCUE_Door_{eid}_{tag}", (pt, dd, sy), (ox, 0.0, sy*0.5), (0.0, 0.0, 0.0), dr, frame_mat)["vcue_role"] = "set_element"
                add_box(col, f"VCUE_Door_{eid}_Top", (ow + pt*2.0, dd, pt), (0.0, 0.0, sy + pt*0.5), (0.0, 0.0, 0.0), dr, frame_mat)["vcue_role"] = "set_element"
            else:
                for tag, oy in [("L", -(ow*0.5 + pt*0.5)), ("R", ow*0.5 + pt*0.5)]:
                    add_box(col, f"VCUE_Door_{eid}_{tag}", (dd, pt, sy), (0.0, oy, sy*0.5), (0.0, 0.0, 0.0), dr, frame_mat)["vcue_role"] = "set_element"
                add_box(col, f"VCUE_Door_{eid}_Top", (dd, ow + pt*2.0, pt), (0.0, 0.0, sy + pt*0.5), (0.0, 0.0, 0.0), dr, frame_mat)["vcue_role"] = "set_element"
        elif kind in ("pillar", "column", "tree"):
            add_cyl(col, f"VCUE_Set_{eid}", max(sx, sz_d)*0.5, sy, center, (0.0, 0.0, yaw), None, prop_mat)["vcue_role"] = "set_element"
        elif kind in ("rock", "dome", "bush"):
            obj = add_sphere(col, f"VCUE_Set_{eid}", 0.5, center, None, prop_mat)
            obj.scale = (sx, sz_d, sy); obj.rotation_euler = Euler((0.0, 0.0, yaw), "XYZ"); obj["vcue_role"] = "set_element"
        else:
            mat = wall_mat if kind in ("wall", "tent", "curtain", "structure", "architecture", "shelter") else prop_mat
            add_box(col, f"VCUE_Set_{eid}", (sx, sz_d, sy), center, (0.0, 0.0, yaw), None, mat)["vcue_role"] = "set_element"

    for idx, ch in enumerate(spec.get("characters", [])): build_mannequin(col, ch, idx)

    cd = bpy.data.cameras.new("VCUE_Camera")
    cd.lens = max(float(spec.get("focal_mm", 35.0)), 8.0); cd.sensor_fit = "VERTICAL"; cd.sensor_height = 24.0
    cd.clip_start = 0.05; cd.clip_end = 500.0
    cam = bpy.data.objects.new("VCUE_Camera", cd)
    cloc, ctgt = v_to_b(spec["camera_pos"]), v_to_b(spec["camera_look_at"])
    lv = ctgt - cloc
    if lv.length < 1e-4: lv = Vector((0.0, 1.0, 0.0))
    cam.location = cloc; cam.rotation_euler = lv.to_track_quat("-Z", "Y").to_euler()
    col.objects.link(cam); scene.camera = cam
    scene["vcue_cam_target"] = [float(v) for v in spec["camera_look_at"]]
    if spec.get("end_camera_pos") is not None:
        scene["vcue_end_cam_pos"] = [float(v) for v in spec["end_camera_pos"]]
    if spec.get("end_camera_look_at") is not None:
        scene["vcue_end_cam_look_at"] = [float(v) for v in spec["end_camera_look_at"]]

    sd = bpy.data.lights.new("VCUE_Sun", type="SUN"); sd.energy = 3.5
    sun = bpy.data.objects.new("VCUE_Sun", sd)
    az, el = math.radians(float(spec.get("sun_azimuth_deg", 135.0))), math.radians(float(spec.get("sun_elevation_deg", 35.0)))
    to_sun = Vector((math.sin(az)*math.cos(el), math.cos(az)*math.cos(el), math.sin(el)))
    if to_sun.length < 1e-4: to_sun = Vector((0.5, 0.5, 0.7)).normalized()
    sun.location = (0.0, 0.0, gy + 12.0); sun.rotation_euler = (-to_sun).to_track_quat("-Z", "Y").to_euler()
    col.objects.link(sun)

    set_world_bg(scene, (0.34, 0.42, 0.54, 1.0), 1.0)
    scene.render.resolution_x = max(16, int(spec.get("width", 512)))
    scene.render.resolution_y = max(16, int(spec.get("height", 288)))
    scene.render.resolution_percentage = 100
    scene.render.image_settings.file_format = "PNG"; scene.render.use_file_extension = True
    bpy.context.view_layer.update()
    return scene

def configure_cycles(scene, samples, max_bounces):
    scene.render.engine = "CYCLES"; scene.cycles.device = "CPU"
    scene.cycles.samples = samples; scene.cycles.use_denoising = False
    scene.cycles.max_bounces = max_bounces
    scene.cycles.diffuse_bounces = min(1, max_bounces); scene.cycles.glossy_bounces = min(1, max_bounces)
    scene.cycles.transmission_bounces = 0; scene.cycles.volume_bounces = 0

def compute_depth_bounds(scene):
    if scene.camera is None: return (0.5, 12.0)
    cp = scene.camera.matrix_world.translation
    subj_dists = []
    for o in scene.objects:
        if o.get("vcue_role") == "character_root":
            s = max(float(o.get("vcue_height_m", 1.80)), 0.50) / 1.80
            d = (o.matrix_world.translation + Vector((0.0, 0.0, 0.9 * s)) - cp).length
            if d > 0.1: subj_dists.append(d)
    if not subj_dists:
        for o in scene.objects:
            if o.type == "MESH" and not o.hide_render and o.get("vcue_role") == "character_limb":
                d = (o.matrix_world.translation - cp).length
                if d > 0.1: subj_dists.append(d)
    tgt_dist = None
    if scene.get("vcue_cam_target") is not None:
        td = (v_to_b(scene["vcue_cam_target"]) - cp).length
        if td > 0.2: tgt_dist = td
    if subj_dists:
        min_d = min(subj_dists)
        max_d = max(subj_dists + ([tgt_dist] if tgt_dist is not None else []))
        near_m = max(0.5, min(min_d * 0.6, 10.0))
        far_m = min(12.0, max(near_m + 1.5, max_d * 1.6))
        if far_m <= near_m + 0.5: far_m = near_m + 1.5
        return (near_m, far_m)
    if tgt_dist is not None:
        near_m = max(0.5, min(tgt_dist * 0.45, 8.0))
        far_m = min(12.0, max(near_m + 2.0, tgt_dist * 1.6))
        return (near_m, far_m)
    dists = [(o.matrix_world.translation - cp).length for o in scene.objects
             if o.type == "MESH" and not o.hide_render and o.get("vcue_role") != "ground"]
    dists = [d for d in dists if 0.1 < d <= 15.0]
    if not dists: return (0.5, 12.0)
    near_m = max(0.5, min(min(dists) * 0.6, 8.0))
    return (near_m, min(12.0, max(near_m + 2.0, max(dists) * 1.5)))

def render_all_passes(scene, viewport_out, depth_out, pose_out):
    if scene.camera is None:
        scene.camera = next((o for o in scene.objects if o.type == "CAMERA"), None)
    if scene.camera is None: raise RuntimeError("No camera object present in Blender scene")
    scene.render.image_settings.file_format = "PNG"; scene.render.use_file_extension = True
    vl = scene.view_layers[0]

    orig_mats = {o.name: list(o.data.materials) for o in scene.objects if o.type == "MESH"}
    orig_vt = getattr(scene.view_settings, "view_transform", None)

    vl.material_override = None; configure_cycles(scene, 4, 2)
    scene.render.filepath = viewport_out; bpy.ops.render.render(write_still=True)

    near_m, far_m = compute_depth_bounds(scene)
    try: scene.view_settings.view_transform = "Standard"
    except Exception: pass
    set_world_bg(scene, (0.0, 0.0, 0.0, 1.0), 0.0)
    vl.material_override = make_depth_mat(near_m, far_m); configure_cycles(scene, 1, 0)
    scene.render.filepath = depth_out; bpy.ops.render.render(write_still=True)

    vl.material_override = None
    black_mat = make_emission("VCUE_BlackOccluder", (0.0, 0.0, 0.0), 0.0)
    pose_cache = {}
    for o in scene.objects:
        if o.type != "MESH" or o.hide_render: continue
        if o.get("vcue_role") == "character_limb" or o.name.startswith("VCUE_Char_"):
            rgb = o.get("vcue_pose_rgb") or (0.2, 0.9, 0.8)
            k = (round(float(rgb[0]), 3), round(float(rgb[1]), 3), round(float(rgb[2]), 3))
            if k not in pose_cache: pose_cache[k] = make_emission(f"VCUE_Pose_{len(pose_cache)}", k, 1.0)
            o.data.materials.clear(); o.data.materials.append(pose_cache[k])
        else:
            o.data.materials.clear(); o.data.materials.append(black_mat)
    configure_cycles(scene, 1, 0)
    scene.render.filepath = pose_out; bpy.ops.render.render(write_still=True)

    vl.material_override = None
    for o in scene.objects:
        if o.type == "MESH" and o.name in orig_mats:
            o.data.materials.clear()
            for m in orig_mats[o.name]: o.data.materials.append(m)
    if orig_vt is not None:
        try: scene.view_settings.view_transform = orig_vt
        except Exception: pass
    set_world_bg(scene, (0.34, 0.42, 0.54, 1.0), 1.0)

def main():
    v = bpy.app.version
    print(f"VCUE_BLENDER_VERSION:{v[0]}.{v[1]}.{v[2]}")
    argv = sys.argv
    if "--" not in argv: raise RuntimeError("Missing payload path after --")
    with open(argv[argv.index("--") + 1], "r", encoding="utf-8") as fh: payload = json.load(fh)
    if payload["mode"] == "build":
        scene = build_scene(payload["spec"])
        bpy.ops.wm.save_as_mainfile(filepath=payload["blend_tmp"], compress=False)
        os.replace(payload["blend_tmp"], payload["blend_out"])
        render_all_passes(scene, payload["viewport_out"], payload["depth_out"], payload["pose_out"])
        if payload.get("end_viewport_out") and payload.get("end_depth_out") and payload.get("end_pose_out"):
            apply_end_poses(scene)
            render_all_passes(scene, payload["end_viewport_out"], payload["end_depth_out"], payload["end_pose_out"])
    elif payload["mode"] == "rerender":
        scene = bpy.context.scene
        scene.render.resolution_x = max(16, int(payload["width"]))
        scene.render.resolution_y = max(16, int(payload["height"]))
        scene.render.resolution_percentage = 100
        render_all_passes(scene, payload["viewport_out"], payload["depth_out"], payload["pose_out"])
        if payload.get("end_viewport_out") and payload.get("end_depth_out") and payload.get("end_pose_out"):
            apply_end_poses(scene)
            render_all_passes(scene, payload["end_viewport_out"], payload["end_depth_out"], payload["end_pose_out"])
    else:
        raise RuntimeError(f"Unknown mode: {payload['mode']}")

if __name__ == "__main__": main()
"#;

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_el(id: &str, kind: &str, pos: [f32; 3], size: [f32; 3]) -> BlenderSetElement {
        BlenderSetElement {
            id: id.to_string(),
            name: id.to_string(),
            kind: kind.to_string(),
            position: pos,
            size,
            yaw_deg: 0.0,
            is_hidden_volume: false,
        }
    }

    fn point_inside(el: &BlenderSetElement, p: [f32; 3]) -> bool {
        let hx = el.size[0].abs() * 0.5;
        let hz = el.size[2].abs() * 0.5;
        p[0] > el.position[0] - hx + 1e-3
            && p[0] < el.position[0] + hx - 1e-3
            && p[1] > el.position[1] + 1e-3
            && p[1] < el.position[1] + el.size[1].abs() - 1e-3
            && p[2] > el.position[2] - hz + 1e-3
            && p[2] < el.position[2] + hz - 1e-3
    }

    #[test]
    fn shelter_with_south_doorway_becomes_hollow_with_open_door_hole() {
        let elements = vec![
            sample_el("shelter_main", "shelter", [0.0, 0.0, -2.5], [5.0, 3.0, 5.0]),
            sample_el("door_south", "doorway", [0.0, 0.0, 0.0], [1.6, 1.8, 0.25]),
        ];
        let expanded = expand_hollow_architecture(&elements, 0.0);
        // Should emit floor, roof, north, west, east, plus 3 south wall pieces (left, right, lintel) + doorway
        assert!(expanded.len() >= 9, "got {} elements: {expanded:#?}", expanded.len());
        let solids: Vec<&BlenderSetElement> = expanded
            .iter()
            .filter(|e| !is_doorway_kind(&e.kind))
            .collect();
        // Interior camera position [0.0, 1.4, -2.8] must NOT be inside any solid box
        assert!(
            !solids.iter().any(|s| point_inside(s, [0.0, 1.4, -2.8])),
            "camera inside shelter must be in hollow cavity"
        );
        // Ray center through doorway opening [0.0, 1.3, 0.0] must NOT be blocked by any solid box
        for z in [-0.2, -0.1, 0.0, 0.1] {
            assert!(
                !solids.iter().any(|s| point_inside(s, [0.0, 1.3, z])),
                "doorway opening blocked at z={z}"
            );
        }
        // Left jamb, right jamb, and lintel above doorway MUST exist
        assert!(solids.iter().any(|s| point_inside(s, [-1.8, 1.2, -0.1])));
        assert!(solids.iter().any(|s| point_inside(s, [1.8, 1.2, -0.1])));
        assert!(solids.iter().any(|s| point_inside(s, [0.0, 2.3, -0.1])));
    }

    #[test]
    fn standalone_wall_splits_cleanly_around_doorway() {
        let elements = vec![
            sample_el("front_wall", "wall", [0.0, 0.0, 0.0], [5.0, 2.6, 0.24]),
            sample_el("door_01", "doorway", [0.0, 0.0, 0.0], [1.6, 1.8, 0.30]),
        ];
        let expanded = expand_hollow_architecture(&elements, 0.0);
        let wall_segs: Vec<&BlenderSetElement> = expanded
            .iter()
            .filter(|e| e.id.starts_with("front_wall_"))
            .collect();
        assert_eq!(wall_segs.len(), 3, "expected left jamb + right jamb + lintel");
        assert!(!wall_segs.iter().any(|s| point_inside(s, [0.0, 1.0, 0.0])));
        assert!(wall_segs.iter().any(|s| point_inside(s, [0.0, 2.2, 0.0])));
    }

    #[test]
    fn walking_backward_cloak_head_yaw_is_zero_in_driver_script() {
        let line = BLENDER_DRIVER_SCRIPT
            .lines()
            .find(|l| l.contains("\"walking_backward_cloak\""))
            .expect("walking_backward_cloak preset present");
        assert!(
            line.contains("(0.92, 0.08, 0.0, 0.0,"),
            "expected forward-facing head (h_rx=0.0, h_rz=0.0) in: {line}"
        );
    }
}
