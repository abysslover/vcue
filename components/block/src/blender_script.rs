//! Headless Blender 4.x/5.x Python scene-builder, 17-bone articulated mannequin rig,
//! props/gable-roof/rainbow geometry, camera layout projector, and dual-phase multi-pass renderer.

pub use crate::blender_hollow::expand_hollow_architecture;
use crate::blender_script_geom::BLENDER_GEOM_SCRIPT;

/// Assemble the complete deterministic VCUE Blender Python driver script (4.0.2 & 5.2.x compatible).
pub fn blender_driver_script() -> String {
    format!("{BLENDER_RIG_SCRIPT}\n{BLENDER_GEOM_SCRIPT}\n{BLENDER_MAIN_SCRIPT}")
}

/// Core 17-bone articulated mannequin rig, FK/look_at/ground-snap solver, and material helpers.
pub const BLENDER_RIG_SCRIPT: &str = r#"
import bpy, bmesh, json, math, os, sys
from mathutils import Vector, Euler, Matrix
from bpy_extras.object_utils import world_to_camera_view

B_FROM_W = Matrix((
    (1.0,  0.0,  0.0, 0.0),
    (0.0,  0.0, -1.0, 0.0),
    (0.0,  1.0,  0.0, 0.0),
    (0.0,  0.0,  0.0, 1.0),
))

def v_to_b(p):
    return Vector((float(p[0]), -float(p[2]), float(p[1])))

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

def link_mesh(col, name, bm, loc=(0.0,0.0,0.0), rot=(0.0,0.0,0.0), scale=(1.0,1.0,1.0), parent=None, mat=None):
    mesh = bpy.data.meshes.new(name + "_Mesh"); bm.to_mesh(mesh); bm.free()
    obj = bpy.data.objects.new(name, mesh)
    obj.location = loc; obj.rotation_euler = rot; obj.scale = scale
    if mat is not None: obj.data.materials.append(mat)
    col.objects.link(obj)
    if parent is not None:
        obj.parent = parent
        obj.matrix_parent_inverse = Matrix.Identity(4)
    return obj

def add_box(col, name, dims, loc, rot=(0.0,0.0,0.0), parent=None, mat=None):
    bm = bmesh.new(); bmesh.ops.create_cube(bm, size=1.0)
    sc = (max(dims[0], 0.01), max(dims[1], 0.01), max(dims[2], 0.01))
    return link_mesh(col, name, bm, loc, rot, sc, parent, mat)

def add_cyl(col, name, radius, depth, loc, rot=(0.0,0.0,0.0), parent=None, mat=None):
    bm = bmesh.new()
    bmesh.ops.create_cone(bm, cap_ends=True, cap_tris=False, segments=14, radius1=radius, radius2=radius, depth=depth)
    return link_mesh(col, name, bm, loc, rot, (1.0,1.0,1.0), parent, mat)

def add_sphere(col, name, radius, loc, parent=None, mat=None):
    bm = bmesh.new(); bmesh.ops.create_uvsphere(bm, u_segments=14, v_segments=10, radius=radius)
    return link_mesh(col, name, bm, loc, (0.0,0.0,0.0), (1.0,1.0,1.0), parent, mat)

def add_local_aabb_mesh(col, name, bmin, bmax, parent, mat):
    bm = bmesh.new()
    x0, y0, z0 = bmin; x1, y1, z1 = bmax
    vs = [bm.verts.new(p) for p in [
        (x0,y0,z0),(x1,y0,z0),(x1,y1,z0),(x0,y1,z0),
        (x0,y0,z1),(x1,y0,z1),(x1,y1,z1),(x0,y1,z1),
    ]]
    for q in [(4,5,6,7),(1,0,3,2),(5,1,2,6),(0,4,7,3),(7,6,2,3),(0,1,5,4)]:
        bm.faces.new([vs[i] for i in q])
    bmesh.ops.recalc_face_normals(bm, faces=bm.faces)
    return link_mesh(col, name, bm, (0.0,0.0,0.0), (0.0,0.0,0.0), (1.0,1.0,1.0), parent, mat)

def add_nose_wedge(col, name, parent, mat):
    bm = bmesh.new()
    v_tip = bm.verts.new((0.0, 0.10, 0.155))
    v_top = bm.verts.new((0.0, 0.135, 0.095))
    v_l   = bm.verts.new((0.025, 0.085, 0.095))
    v_r   = bm.verts.new((-0.025, 0.085, 0.095))
    for tri in [(v_top, v_l, v_tip), (v_top, v_tip, v_r), (v_l, v_r, v_tip), (v_top, v_r, v_l)]:
        bm.faces.new(tri)
    bmesh.ops.recalc_face_normals(bm, faces=bm.faces)
    return link_mesh(col, name, bm, (0.0,0.0,0.0), (0.0,0.0,0.0), (1.0,1.0,1.0), parent, mat)

# 17-bone articulated mannequin skeleton in world coordinates (+X East, +Y Up, +Z South).
# Rest height = 1.83m (feet min_y = -0.05, head max_y = 1.78).
BONE_TREE = [
    ("Hips",          None,            (0.0,     0.94, 0.0), (-0.1344,-0.07,-0.09),  (0.1344, 0.07, 0.09),   "torso"),
    ("Spine",         "Hips",          (0.0,     0.12, 0.0), (-0.1386, 0.0, -0.085), (0.1386, 0.20, 0.085),  "torso"),
    ("Chest",         "Spine",         (0.0,     0.20, 0.0), (-0.1575, 0.0, -0.095), (0.1575, 0.22, 0.095),  "torso"),
    ("Neck",          "Chest",         (0.0,     0.22, 0.0), (-0.05,   0.0, -0.05),  (0.05,   0.08, 0.05),   "head"),
    ("Head",          "Neck",          (0.0,     0.08, 0.0), (-0.085,  0.0, -0.10),  (0.085,  0.22, 0.10),   "head"),
    ("LeftUpperArm",  "Chest",         (0.1827,  0.18, 0.0), (-0.045, -0.28,-0.045), (0.045,  0.0,  0.045),  "l_upper_arm"),
    ("LeftLowerArm",  "LeftUpperArm",  (0.0,    -0.28, 0.0), (-0.0375,-0.25,-0.0375),(0.0375, 0.0,  0.0375), "l_lower_arm"),
    ("LeftHand",      "LeftLowerArm",  (0.0,    -0.25, 0.0), (-0.03,  -0.10,-0.04),  (0.03,   0.0,  0.04),   "l_lower_arm"),
    ("RightUpperArm", "Chest",         (-0.1827, 0.18, 0.0), (-0.045, -0.28,-0.045), (0.045,  0.0,  0.045),  "r_upper_arm"),
    ("RightLowerArm", "RightUpperArm", (0.0,    -0.28, 0.0), (-0.0375,-0.25,-0.0375),(0.0375, 0.0,  0.0375), "r_lower_arm"),
    ("RightHand",     "RightLowerArm", (0.0,    -0.25, 0.0), (-0.03,  -0.10,-0.04),  (0.03,   0.0,  0.04),   "r_lower_arm"),
    ("LeftUpperLeg",  "Hips",          (0.08602,-0.05, 0.0), (-0.06,  -0.44,-0.06),  (0.06,   0.0,  0.06),   "l_leg"),
    ("LeftLowerLeg",  "LeftUpperLeg",  (0.0,    -0.44, 0.0), (-0.0475,-0.43,-0.0475),(0.0475, 0.0,  0.0475), "l_leg"),
    ("LeftFoot",      "LeftLowerLeg",  (0.0,    -0.43, 0.0), (-0.045, -0.07,-0.06),  (0.045,  0.0,  0.16),   "l_leg"),
    ("RightUpperLeg", "Hips",          (-0.08602,-0.05,0.0), (-0.06,  -0.44,-0.06),  (0.06,   0.0,  0.06),   "r_leg"),
    ("RightLowerLeg", "RightUpperLeg", (0.0,    -0.44, 0.0), (-0.0475,-0.43,-0.0475),(0.0475, 0.0,  0.0475), "r_leg"),
    ("RightFoot",     "RightLowerLeg", (0.0,    -0.43, 0.0), (-0.045, -0.07,-0.06),  (0.045,  0.0,  0.16),   "r_leg"),
]

LEGACY_PRESET_BONES = {
    "standing": {"LeftUpperArm": [0.0,0.0,5.0], "RightUpperArm": [0.0,0.0,-5.0], "LeftLowerArm": [-8.0,0.0,0.0], "RightLowerArm": [-8.0,0.0,0.0]},
    "looking_up": {"Spine": [-6.0,0.0,0.0], "Neck": [-12.0,0.0,0.0], "Head": [-22.0,0.0,0.0], "LeftUpperArm": [-28.0,0.0,14.0], "RightUpperArm": [-28.0,0.0,-14.0], "LeftLowerArm": [-22.0,0.0,0.0], "RightLowerArm": [-22.0,0.0,0.0]},
    "walking_backward_cloak": {"Spine": [8.0,0.0,0.0], "Chest": [4.0,0.0,0.0], "LeftUpperArm": [-65.0,0.0,15.0], "RightUpperArm": [-65.0,0.0,-15.0], "LeftLowerArm": [-40.0,0.0,0.0], "RightLowerArm": [-40.0,0.0,0.0], "LeftUpperLeg": [14.0,0.0,0.0], "RightUpperLeg": [-14.0,0.0,0.0]},
    "kneeling": {"Spine": [8.0,0.0,0.0], "Chest": [6.0,0.0,0.0], "LeftUpperLeg": [-10.0,0.0,0.0], "RightUpperLeg": [-10.0,0.0,0.0], "LeftLowerLeg": [105.0,0.0,0.0], "RightLowerLeg": [105.0,0.0,0.0], "LeftFoot": [65.0,0.0,0.0], "RightFoot": [65.0,0.0,0.0]},
    "sitting": {"Hips": [-12.0,0.0,0.0], "Spine": [12.0,0.0,0.0], "LeftUpperLeg": [-105.0,0.0,10.0], "RightUpperLeg": [-105.0,0.0,-10.0], "LeftLowerLeg": [85.0,0.0,0.0], "RightLowerLeg": [85.0,0.0,0.0], "LeftFoot": [40.0,0.0,0.0], "RightFoot": [40.0,0.0,0.0]},
    "proclaiming": {"Spine": [-4.0,0.0,0.0], "Head": [-10.0,0.0,0.0], "RightUpperArm": [-128.0,0.0,-16.0], "RightLowerArm": [-12.0,0.0,0.0], "LeftUpperArm": [-22.0,0.0,12.0], "LeftLowerArm": [-15.0,0.0,0.0]},
    "resting_aged": {"Hips": [-18.0,0.0,0.0], "Spine": [26.0,0.0,0.0], "Chest": [16.0,0.0,0.0], "Neck": [20.0,0.0,0.0], "Head": [16.0,0.0,0.0], "LeftUpperLeg": [-115.0,0.0,12.0], "RightUpperLeg": [-115.0,0.0,-12.0], "LeftLowerLeg": [84.0,0.0,0.0], "RightLowerLeg": [84.0,0.0,0.0]},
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

def euler_xyz_mat(deg3):
    rx, ry, rz = math.radians(float(deg3[0])), math.radians(float(deg3[1])), math.radians(float(deg3[2]))
    return Matrix.Rotation(rx, 4, "X") @ Matrix.Rotation(ry, 4, "Y") @ Matrix.Rotation(rz, 4, "Z")

def rest_bone_rx_deg(mannequin_kind, bone_name):
    if mannequin_kind == "elderly" and bone_name in ("Spine", "Chest"):
        return 8.0
    return 0.0

def eval_fk(root_mat, bones_deg, mannequin_kind):
    mats = {}
    local_mats = {}
    node_bbs = {}
    tot_min = Vector((1e9, 1e9, 1e9))
    tot_max = Vector((-1e9, -1e9, -1e9))
    for name, parent, trans, bmin, bmax, _ in BONE_TREE:
        pmat = mats[parent] if parent is not None else root_mat
        rrx = rest_bone_rx_deg(mannequin_kind, name)
        rmat = Matrix.Rotation(math.radians(rrx), 4, "X") if rrx != 0.0 else Matrix.Identity(4)
        drot = euler_xyz_mat(bones_deg[name]) if name in bones_deg else Matrix.Identity(4)
        lmat = Matrix.Translation(Vector(trans)) @ rmat @ drot
        wmat = pmat @ lmat
        mats[name] = wmat
        local_mats[name] = lmat
        nmin = Vector((1e9, 1e9, 1e9)); nmax = Vector((-1e9, -1e9, -1e9))
        for cx in (bmin[0], bmax[0]):
            for cy in (bmin[1], bmax[1]):
                for cz in (bmin[2], bmax[2]):
                    wp = wmat @ Vector((cx, cy, cz))
                    for i in range(3):
                        if wp[i] < nmin[i]: nmin[i] = wp[i]
                        if wp[i] > nmax[i]: nmax[i] = wp[i]
                        if wp[i] < tot_min[i]: tot_min[i] = wp[i]
                        if wp[i] > tot_max[i]: tot_max[i] = wp[i]
        node_bbs[name] = (nmin, nmax)
    return mats, local_mats, node_bbs, (tot_min, tot_max)

def rest_height_for_mannequin(mannequin_kind):
    _, _, _, (tmin, tmax) = eval_fk(Matrix.Identity(4), {}, mannequin_kind)
    return max(tmax.y - tmin.y, 0.5)

def resolve_bones_dict(ch, use_end=False):
    if use_end:
        eb = ch.get("end_pose_bones_deg")
        if isinstance(eb, dict) and len(eb) > 0:
            return {k: [float(v[0]), float(v[1]), float(v[2])] for k, v in eb.items()}
        ep = ch.get("end_pose_name") or ch.get("end_pose")
        if ep and str(ep).strip().lower() != str(ch.get("pose_name") or ch.get("pose", "")).strip().lower():
            lp = str(ep).strip().lower()
            if lp in LEGACY_PRESET_BONES:
                return {k: list(v) for k, v in LEGACY_PRESET_BONES[lp].items()}
    pb = ch.get("pose_bones_deg")
    if isinstance(pb, dict) and len(pb) > 0:
        return {k: [float(v[0]), float(v[1]), float(v[2])] for k, v in pb.items()}
    pname = str(ch.get("pose_name") or ch.get("pose", "standing")).strip().lower()
    if pname in LEGACY_PRESET_BONES:
        return {k: list(v) for k, v in LEGACY_PRESET_BONES[pname].items()}
    return {}

def solve_character_rig(ch, use_end=False):
    pos = list(ch["end_pos"]) if (use_end and ch.get("end_pos") is not None) else list(ch["pos"])
    yaw = float(ch["end_yaw_deg"]) if (use_end and ch.get("end_yaw_deg") is not None) else float(ch.get("yaw_deg", 0.0))
    hm = max(float(ch.get("height_m", 1.82)), 0.50)
    m_kind = str(ch.get("mannequin") or "adult_male").strip().lower()
    rest_h = rest_height_for_mannequin(m_kind)
    scale = max(0.5, min(1.6, hm / rest_h))
    bones = resolve_bones_dict(ch, use_end=use_end)

    def make_root_w(p):
        return (Matrix.Translation(Vector((float(p[0]), float(p[1]), float(p[2]))))
                @ Matrix.Rotation(math.radians(yaw), 4, "Y")
                @ Matrix.Diagonal((scale, scale, scale, 1.0)))

    mats0, _, bbs0, _ = eval_fk(make_root_w(pos), bones, m_kind)
    la = ch.get("look_at_m")
    if la is not None and not use_end:
        neck_mat = mats0.get("Neck") or mats0.get("Chest")
        head_bb = bbs0.get("Head")
        if neck_mat is not None and head_bb is not None:
            head_origin = (head_bb[0] + head_bb[1]) * 0.5
            wdir = Vector((float(la[0]), float(la[1]), float(la[2]))) - head_origin
            if wdir.length_squared > 1e-6:
                wdir.normalize()
                neck_rot = neck_mat.to_3x3().normalized().to_quaternion()
                ldir = (neck_rot.inverted() @ wdir).normalized()
                yaw_c = max(-70.0, min(70.0, math.degrees(math.atan2(ldir.x, ldir.z))))
                pitch_c = max(-45.0, min(45.0, math.degrees(math.atan2(-ldir.y, math.hypot(ldir.x, ldir.z)))))
                eh = list(bones.get("Head", [0.0, 0.0, 0.0]))
                bones["Head"] = [eh[0] + pitch_c * 0.65, eh[1] + yaw_c * 0.65, eh[2]]
                en = list(bones.get("Neck", [0.0, 0.0, 0.0]))
                bones["Neck"] = [en[0] + pitch_c * 0.35, en[1] + yaw_c * 0.35, en[2]]

    _, _, _, (tmin1, _) = eval_fk(make_root_w(pos), bones, m_kind)
    expected_floor_y = float(pos[1])
    snap_y = expected_floor_y - tmin1.y
    snapped_pos = [float(pos[0]), float(pos[1]) + snap_y, float(pos[2])]
    root_w = make_root_w(snapped_pos)
    mats, local_mats, bbs, tot_bb = eval_fk(root_w, bones, m_kind)
    return root_w, mats, local_mats, bbs, tot_bb

def build_mannequin(col, ch, idx):
    cid = ch["id"]
    hm = max(float(ch.get("height_m", 1.82)), 0.50)
    root_w, mats, local_mats, bbs, tot_bb = solve_character_rig(ch, use_end=False)

    root = bpy.data.objects.new(f"VCUE_Char_{cid}", None)
    root.empty_display_type = "ARROWS"; root.empty_display_size = 0.28
    root.matrix_basis = B_FROM_W @ root_w
    root["vcue_role"] = "character_root"; root["vcue_char_id"] = cid
    root["vcue_height_m"] = hm
    root["vcue_char_spec"] = json.dumps(ch)
    col.objects.link(root)

    pal = [(0.76, 0.54, 0.36, 1.0), (0.36, 0.56, 0.74, 1.0), (0.50, 0.68, 0.42, 1.0), (0.70, 0.44, 0.58, 1.0)]
    rgb = ch.get("color_rgb")
    bcol = (rgb[0]/255.0, rgb[1]/255.0, rgb[2]/255.0, 1.0) if (isinstance(rgb, list) and len(rgb) == 3) else pal[idx % len(pal)]
    bmat = make_principled(f"VCUE_CharMat_{cid}", bcol, 0.65)
    hmat = make_principled(f"VCUE_HeadMat_{cid}", (0.86, 0.73, 0.60, 1.0), 0.55)
    nmat = make_principled(f"VCUE_NoseMat_{cid}", (0.95, 0.35, 0.22, 1.0), 0.50)

    bone_objs = {}
    for name, parent, _, bmin, bmax, part in BONE_TREE:
        bobj = bpy.data.objects.new(f"{cid}_{name}", None)
        bobj.empty_display_type = "PLAIN_AXES"; bobj.empty_display_size = 0.05
        col.objects.link(bobj)
        bobj.parent = bone_objs[parent] if parent is not None else root
        bobj.matrix_parent_inverse = Matrix.Identity(4)
        bobj.matrix_basis = local_mats[name]
        bobj["vcue_bone"] = name; bobj["vcue_char_id"] = cid
        bone_objs[name] = bobj

        mat = hmat if name == "Head" else bmat
        mobj = add_local_aabb_mesh(col, f"{cid}_{name}_mesh", bmin, bmax, bobj, mat)
        tag_limb(mobj, cid, part)
        mobj["vcue_bone_mesh"] = name
        if name == "Head":
            nose = add_nose_wedge(col, f"{cid}_nose", bobj, nmat)
            tag_limb(nose, cid, "head")

    return {"id": cid, "mats": mats, "bbs": bbs, "tot_bb": tot_bb, "yaw_deg": float(ch.get("yaw_deg", 0.0))}

def apply_end_poses(scene):
    for root in [o for o in scene.objects if o.get("vcue_role") == "character_root"]:
        raw = root.get("vcue_char_spec")
        if not raw: continue
        ch = json.loads(raw)
        root_w, _, local_mats, _, _ = solve_character_rig(ch, use_end=True)
        root.matrix_basis = B_FROM_W @ root_w
        stack = list(root.children)
        while stack:
            c = stack.pop(); stack.extend(c.children)
            bn = c.get("vcue_bone")
            if bn in local_mats:
                c.matrix_basis = local_mats[bn]
    if scene.camera is not None and scene.get("vcue_end_cam_pos") is not None:
        cloc = v_to_b(scene["vcue_end_cam_pos"])
        ctgt = v_to_b(scene.get("vcue_end_cam_look_at") or scene.get("vcue_cam_target") or [0.0, 1.4, 0.0])
        lv = ctgt - cloc
        if lv.length < 1e-4: lv = Vector((0.0, 1.0, 0.0))
        scene.camera.location = cloc; scene.camera.rotation_euler = lv.to_track_quat("-Z", "Y").to_euler()
        if scene.get("vcue_end_cam_look_at") is not None:
            scene["vcue_cam_target"] = list(scene["vcue_end_cam_look_at"])
    bpy.context.view_layer.update()

"#;

/// Scene assembly, Cycles multi-pass rendering (Start + End), and CLI entrypoint.
pub const BLENDER_MAIN_SCRIPT: &str = r#"
def build_scene(spec):
    bpy.ops.wm.read_factory_settings(use_empty=True)
    scene = bpy.context.scene; col = scene.collection
    gy = float(spec.get("ground_y", 0.0))
    g = add_box(col, "VCUE_Ground", (72.0, 72.0, 0.08), (0.0, 0.0, gy - 0.045), (0.0, 0.0, 0.0), None, make_principled("VCUE_GroundMat", (0.40, 0.37, 0.32, 1.0), 0.90))
    g["vcue_role"] = "ground"
    wall_mat = make_principled("VCUE_WallMat", (0.52, 0.45, 0.36, 1.0), 0.84)
    roof_mat = make_principled("VCUE_RoofMat", (0.64, 0.54, 0.38, 1.0), 0.86)
    prop_mat = make_principled("VCUE_PropMat", (0.50, 0.45, 0.38, 1.0), 0.75)
    frame_mat = make_principled("VCUE_DoorFrameMat", (0.42, 0.30, 0.20, 1.0), 0.78)

    openings = [e for e in spec.get("elements", []) if not e.get("is_hidden_volume", False) and str(e.get("kind", "")).strip().lower() in ("doorway", "door", "opening", "arch")]

    for el in spec.get("elements", []):
        eid, kind = el["id"], str(el.get("kind", "box")).strip().lower()
        pos, sz = el["position"], el["size"]
        sx, sy, sz_d = max(float(sz[0]), 0.02), max(float(sz[1]), 0.02), max(float(sz[2]), 0.02)
        yaw = math.radians(float(el.get("yaw_deg", 0.0)))
        center = Vector((float(pos[0]), -float(pos[2]), float(pos[1]) + sy * 0.5))
        if el.get("is_hidden_volume", False):
            hv = add_box(col, f"VCUE_Hidden_{eid}", (sx, sz_d, sy), center, (0.0, 0.0, yaw))
            hv.display_type = "WIRE"; hv.hide_render = True; hv["vcue_role"] = "hidden_volume"
        elif kind == "gable_roof" or "gable" in eid.lower():
            build_gable_roof(col, el, openings, roof_mat, wall_mat)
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

    char_evals = [build_mannequin(col, ch, idx) for idx, ch in enumerate(spec.get("characters", []))]
    build_props(col, spec.get("props", []), char_evals)
    build_rainbow_arc(col, spec)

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
    scene["vcue_shot_id"] = str(spec.get("shot_id", "shot"))
    if spec.get("end_camera_pos") is not None:
        scene["vcue_end_cam_pos"] = [float(v) for v in spec["end_camera_pos"]]
    if spec.get("end_camera_look_at") is not None:
        scene["vcue_end_cam_look_at"] = [float(v) for v in spec["end_camera_look_at"]]

    sd = bpy.data.lights.new("VCUE_Sun", type="SUN"); sd.energy = 3.5
    sun = bpy.data.objects.new("VCUE_Sun", sd)
    az_d, el_d = float(spec.get("sun_azimuth_deg", 135.0)), float(spec.get("sun_elevation_deg", 35.0))
    az, el = math.radians(az_d), math.radians(el_d)
    to_sun = Vector((math.sin(az)*math.cos(el), math.cos(az)*math.cos(el), math.sin(el)))
    if to_sun.length < 1e-4: to_sun = Vector((0.5, 0.5, 0.7)).normalized()
    sun.location = (0.0, 0.0, gy + 12.0); sun.rotation_euler = (-to_sun).to_track_quat("-Z", "Y").to_euler()
    col.objects.link(sun)

    if el_d <= 15.0 and az_d >= 200.0:
        sky_rgba = (0.72, 0.48, 0.30, 1.0)
    elif el_d <= 15.0:
        sky_rgba = (0.58, 0.56, 0.52, 1.0)
    else:
        sky_rgba = (0.38, 0.47, 0.60, 1.0)
    scene["vcue_sky_rgba"] = list(sky_rgba)
    set_world_bg(scene, sky_rgba, 1.0)
    scene.render.resolution_x = max(16, int(spec.get("width", 512)))
    scene.render.resolution_y = max(16, int(spec.get("height", 288)))
    scene.render.resolution_percentage = 100
    scene.render.image_settings.file_format = "PNG"; scene.render.use_file_extension = True
    bpy.context.view_layer.update()
    return scene, char_evals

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
        return (near_m, min(12.0, max(near_m + 2.0, tgt_dist * 1.6)))
    return (0.5, 12.0)

def render_all_passes(scene, viewport_out, depth_out, pose_out):
    if scene.camera is None:
        scene.camera = next((o for o in scene.objects if o.type == "CAMERA"), None)
    if scene.camera is None: raise RuntimeError("No camera object present in Blender scene")
    scene.render.image_settings.file_format = "PNG"; scene.render.use_file_extension = True
    vl = scene.view_layers[0]

    orig_mats = {o.name: list(o.data.materials) for o in scene.objects if o.type == "MESH"}
    orig_vt = getattr(scene.view_settings, "view_transform", None)
    rainbows = [o for o in scene.objects if o.get("vcue_role") == "rainbow_arc"]
    sky_rgba = tuple(scene.get("vcue_sky_rgba") or (0.38, 0.47, 0.60, 1.0))

    vl.material_override = None; configure_cycles(scene, 4, 2)
    scene.render.filepath = viewport_out; bpy.ops.render.render(write_still=True)

    for rb in rainbows: rb.hide_render = True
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
    for rb in rainbows: rb.hide_render = False
    for o in scene.objects:
        if o.type == "MESH" and o.name in orig_mats:
            o.data.materials.clear()
            for m in orig_mats[o.name]: o.data.materials.append(m)
    if orig_vt is not None:
        try: scene.view_settings.view_transform = orig_vt
        except Exception: pass
    set_world_bg(scene, sky_rgba, 1.0)

def eval_existing_scene_chars(scene):
    out = []
    for root in [o for o in scene.objects if o.get("vcue_role") == "character_root"]:
        raw = root.get("vcue_char_spec")
        if not raw: continue
        ch = json.loads(raw)
        _, mats, _, bbs, tot_bb = solve_character_rig(ch, use_end=False)
        out.append({"id": ch["id"], "mats": mats, "bbs": bbs, "tot_bb": tot_bb})
    return out

def main():
    v = bpy.app.version
    print(f"VCUE_BLENDER_VERSION:{v[0]}.{v[1]}.{v[2]}")
    argv = sys.argv
    if "--" not in argv: raise RuntimeError("Missing payload path after --")
    with open(argv[argv.index("--") + 1], "r", encoding="utf-8") as fh: payload = json.load(fh)
    if payload["mode"] == "build":
        scene, char_evals = build_scene(payload["spec"])
        bpy.ops.wm.save_as_mainfile(filepath=payload["blend_tmp"], compress=False)
        os.replace(payload["blend_tmp"], payload["blend_out"])
        write_layout_json(scene, payload.get("layout_out"), str(payload["spec"].get("shot_id", "shot")), char_evals)
        render_all_passes(scene, payload["viewport_out"], payload["depth_out"], payload["pose_out"])
        if payload.get("end_viewport_out") and payload.get("end_depth_out") and payload.get("end_pose_out"):
            apply_end_poses(scene)
            render_all_passes(scene, payload["end_viewport_out"], payload["end_depth_out"], payload["end_pose_out"])
    elif payload["mode"] == "rerender":
        scene = bpy.context.scene
        scene.render.resolution_x = max(16, int(payload["width"]))
        scene.render.resolution_y = max(16, int(payload["height"]))
        scene.render.resolution_percentage = 100
        write_layout_json(scene, payload.get("layout_out"), str(scene.get("vcue_shot_id", "shot")), eval_existing_scene_chars(scene))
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

    #[test]
    fn driver_script_supports_articulated_bones_props_gable_roof_and_rainbow() {
        let script = blender_driver_script();
        assert!(script.contains("BONE_TREE"));
        assert!(script.contains("pose_bones_deg"));
        assert!(script.contains("build_gable_roof"));
        assert!(script.contains("build_props"));
        assert!(script.contains("build_rainbow_arc"));
        assert!(script.contains("write_layout_json"));
    }

    #[test]
    fn walking_backward_cloak_legacy_bones_keep_forward_head() {
        let script = blender_driver_script();
        let line = script
            .lines()
            .find(|l| l.contains("\"walking_backward_cloak\""))
            .expect("walking_backward_cloak preset present");
        assert!(
            !line.contains("\"Head\""),
            "walking_backward_cloak must keep head forward (no yaw turn): {line}"
        );
    }
}
