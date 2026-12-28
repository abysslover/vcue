//! Blender Python geometry builders for gable roofs, scene props, 42-degree anti-solar rainbow
//! arcs, and exact camera projection layout export.

pub const BLENDER_GEOM_SCRIPT: &str = r#"
def add_world_quads_mesh(col, name, quads, tris, mat):
    bm = bmesh.new()
    for q in quads:
        vs = [bm.verts.new(v_to_b(p)) for p in q]
        try: bm.faces.new(vs)
        except ValueError: pass
    for t in tris:
        vs = [bm.verts.new(v_to_b(p)) for p in t]
        try: bm.faces.new(vs)
        except ValueError: pass
    bmesh.ops.recalc_face_normals(bm, faces=bm.faces)
    return link_mesh(col, name, bm, (0.0,0.0,0.0), (0.0,0.0,0.0), (1.0,1.0,1.0), None, mat)

def build_gable_roof(col, el, openings, roof_mat, wall_mat):
    eid = el["id"]
    pos, sz = el["position"], el["size"]
    sx, sy, sz_d = max(float(sz[0]), 0.1), max(float(sz[1]), 0.1), max(float(sz[2]), 0.1)
    cx, eaves_y, cz = float(pos[0]), float(pos[1]), float(pos[2])
    ridge_y = eaves_y + sy
    hx, hz = sx * 0.5, sz_d * 0.5
    thick = 0.16
    slope_len = max(math.hypot(hx, sy), 1e-4)
    nx, ny = sy / slope_len, hx / slope_len
    off_l = (-nx * thick, ny * thick, 0.0)
    off_r = (nx * thick, ny * thick, 0.0)
    off_t = (0.0, thick / max(ny, 0.4), 0.0)
    yaw = math.radians(float(el.get("yaw_deg", 0.0)))
    ry_m = Matrix.Rotation(yaw, 4, "Y")

    def xform(lx, ly, lz):
        p = ry_m @ Vector((lx, ly, lz))
        return (cx + p.x, eaves_y + p.y, cz + p.z)

    fl_i = xform(-hx, 0.0, hz); fr_i = xform(hx, 0.0, hz); ft_i = xform(0.0, sy, hz)
    bl_i = xform(-hx, 0.0, -hz); br_i = xform(hx, 0.0, -hz); bt_i = xform(0.0, sy, -hz)
    fl_o = xform(-hx + off_l[0], off_l[1], hz); fr_o = xform(hx + off_r[0], off_r[1], hz); ft_o = xform(0.0, sy + off_t[1], hz)
    bl_o = xform(-hx + off_l[0], off_l[1], -hz); br_o = xform(hx + off_r[0], off_r[1], -hz); bt_o = xform(0.0, sy + off_t[1], -hz)

    roof_quads = [
        (bl_o, fl_o, ft_o, bt_o), (fr_o, br_o, bt_o, ft_o),
        (fl_i, bl_i, bt_i, ft_i), (br_i, fr_i, ft_i, bt_i),
        (bl_i, fl_i, fl_o, bl_o), (fr_i, br_i, br_o, fr_o),
        (fl_i, ft_i, ft_o, fl_o), (ft_i, fr_i, fr_o, ft_o),
        (bt_i, bl_i, bl_o, bt_o), (br_i, bt_i, bt_o, br_o),
    ]
    r_obj = add_world_quads_mesh(col, f"VCUE_GableRoof_{eid}", roof_quads, [], roof_mat)
    r_obj["vcue_role"] = "set_element"

    inset_z = min(0.20, hz * 0.15)
    wall_hx = max(hx - 0.20, 0.5)
    def roof_y_at(wx):
        frac = max(0.0, min(1.0, 1.0 - abs(wx - cx) / max(hx, 1e-4)))
        return eaves_y + frac * sy

    w_quads, w_tris = [], []
    y_edge = roof_y_at(cx - wall_hx)
    zb = cz - hz + inset_z
    w_quads.append(((cx + wall_hx, eaves_y, zb), (cx - wall_hx, eaves_y, zb), (cx - wall_hx, y_edge, zb), (cx + wall_hx, y_edge, zb)))
    w_tris.append(((cx + wall_hx, y_edge, zb), (cx - wall_hx, y_edge, zb), (cx, ridge_y, zb)))

    zf_def = cz + hz - inset_z
    front_op = None
    for op in openings:
        if abs(float(op["position"][2]) - zf_def) < 0.65:
            front_op = op; break
    if front_op is not None:
        zf = float(front_op["position"][2])
        ox = float(front_op["position"][0]); oy0 = float(front_op["position"][1])
        ow = float(front_op["size"][0]); oh = float(front_op["size"][1])
        oy_top = oy0 + oh
        if eaves_y < oy_top - 0.05:
            ox0 = max(ox - ow * 0.5, cx - wall_hx); ox1 = min(ox + ow * 0.5, cx + wall_hx)
            base_y = min(eaves_y, oy0)
            if ox0 > cx - wall_hx + 0.02:
                xl = cx - wall_hx
                w_quads.append(((xl, base_y, zf), (ox0, base_y, zf), (ox0, roof_y_at(ox0), zf), (xl, roof_y_at(xl), zf)))
            if ox1 < cx + wall_hx - 0.02:
                xr = cx + wall_hx
                w_quads.append(((ox1, base_y, zf), (xr, base_y, zf), (xr, roof_y_at(xr), zf), (ox1, roof_y_at(ox1), zf)))
            lbot = max(oy_top, eaves_y)
            if lbot < ridge_y - 0.02:
                half_b = hx * max(0.0, min(1.0, (ridge_y - lbot) / max(sy, 1e-4)))
                lx0 = max(ox0, cx - half_b); lx1 = min(ox1, cx + half_b)
                yl0 = max(roof_y_at(lx0), lbot); yl1 = max(roof_y_at(lx1), lbot)
                if yl0 > lbot + 0.01 or yl1 > lbot + 0.01:
                    w_quads.append(((lx0, lbot, zf), (lx1, lbot, zf), (lx1, yl1, zf), (lx0, yl0, zf)))
                w_tris.append(((lx0, yl0, zf), (lx1, yl1, zf), (cx, ridge_y, zf)))
        else:
            w_quads.append(((cx - wall_hx, eaves_y, zf), (cx + wall_hx, eaves_y, zf), (cx + wall_hx, y_edge, zf), (cx - wall_hx, y_edge, zf)))
            w_tris.append(((cx - wall_hx, y_edge, zf), (cx + wall_hx, y_edge, zf), (cx, ridge_y, zf)))
    else:
        w_quads.append(((cx - wall_hx, eaves_y, zf_def), (cx + wall_hx, eaves_y, zf_def), (cx + wall_hx, y_edge, zf_def), (cx - wall_hx, y_edge, zf_def)))
        w_tris.append(((cx - wall_hx, y_edge, zf_def), (cx + wall_hx, y_edge, zf_def), (cx, ridge_y, zf_def)))

    w_obj = add_world_quads_mesh(col, f"VCUE_GableWall_{eid}", w_quads, w_tris, wall_mat)
    w_obj["vcue_role"] = "set_element"

def build_props(col, props_list, char_evals):
    by_id = {c["id"]: c for c in char_evals}
    for idx, pr in enumerate(props_list):
        pid = pr["id"]
        sz = pr.get("size_m") or [0.3, 0.3, 0.3]
        sx, sy, sz_d = max(float(sz[0]), 0.02), max(float(sz[1]), 0.02), max(float(sz[2]), 0.02)
        rgb = pr.get("color_rgb")
        col4 = (rgb[0]/255.0, rgb[1]/255.0, rgb[2]/255.0, 1.0) if (isinstance(rgb, list) and len(rgb) == 3) else (0.65, 0.51, 0.35, 1.0)
        pmat = make_principled(f"VCUE_PropMat_{pid}_{idx}", col4, 0.75)
        attach = pr.get("attach") or []
        if len(attach) >= 2:
            id0 = str(attach[0]).split(":")[0]; id1 = str(attach[1]).split(":")[0]
            c0, c1 = by_id.get(id0), by_id.get(id1)
            if c0 and c1:
                def sh_mid(ce):
                    la = ce["mats"]["LeftUpperArm"].translation; ra = ce["mats"]["RightUpperArm"].translation
                    return (la + ra) * 0.5
                s0, s1 = sh_mid(c0), sh_mid(c1)
                mid = (s0 + s1) * 0.5
                span = max((s1 - s0).length, 0.35)
                d = (s1 - s0).normalized() if (s1 - s0).length > 1e-4 else Vector((1.0, 0.0, 0.0))
                yaw_r = -math.atan2(d.z, d.x)
                f0 = Vector((math.sin(math.radians(c0["yaw_deg"])), 0.0, math.cos(math.radians(c0["yaw_deg"]))))
                f1 = Vector((math.sin(math.radians(c1["yaw_deg"])), 0.0, math.cos(math.radians(c1["yaw_deg"]))))
                af = f0 + f1
                af = af.normalized() if af.length > 1e-4 else Vector((0.0, 0.0, 1.0))
                bdir = Vector((-af.x, 0.0, -af.z)).normalized()
                top_c = mid + bdir * 0.10 + Vector((0.0, 0.03, 0.0))
                drape_c = mid + bdir * 0.18 + Vector((0.0, -0.28, 0.0))
                add_box(col, f"VCUE_Prop_{pid}_top", (span + 0.34, 0.14, 0.08), v_to_b(top_c), (0.0, 0.0, yaw_r), None, pmat)["vcue_role"] = "prop"
                add_box(col, f"VCUE_Prop_{pid}_drape", (span + 0.38, 0.06, 0.60), v_to_b(drape_c), (0.0, 0.0, yaw_r), None, pmat)["vcue_role"] = "prop"
        elif len(attach) == 1:
            parts = str(attach[0]).split(":")
            cid = parts[0]; slot = parts[1].lower() if len(parts) > 1 else "right_hand"
            ce = by_id.get(cid)
            if ce:
                yaw_r = math.radians(ce["yaw_deg"])
                fwd = Vector((math.sin(yaw_r), 0.0, math.cos(yaw_r)))
                if "left_hand" in slot and "LeftHand" in ce["mats"]:
                    p = ce["mats"]["LeftHand"].translation
                elif "hand" in slot and "RightHand" in ce["mats"]:
                    p = ce["mats"]["RightHand"].translation
                elif "shoulder" in slot and "Chest" in ce["mats"]:
                    p = ce["mats"]["Chest"].translation + Vector((0.0, 0.16, 0.0)) - fwd * 0.14
                    add_box(col, f"VCUE_Prop_{pid}_{idx}", (0.44, 0.10, 0.56), v_to_b(p - Vector((0.0, 0.22, 0.0))), (0.0, 0.0, yaw_r), None, pmat)["vcue_role"] = "prop"
                    continue
                else:
                    p = ce["mats"]["Chest"].translation + Vector((0.0, 0.08, 0.0)) - fwd * (0.14 + sz_d * 0.5)
                add_box(col, f"VCUE_Prop_{pid}_{idx}", (sx, sz_d, sy), v_to_b(p), (0.0, 0.0, yaw_r), None, pmat)["vcue_role"] = "prop"
        elif pr.get("pos_m") is not None:
            pos = pr["pos_m"]
            c = (float(pos[0]), float(pos[1]) + sy * 0.5, float(pos[2]))
            yaw_r = math.radians(float(pr.get("yaw_deg", 0.0)))
            add_box(col, f"VCUE_Prop_{pid}_{idx}", (sx, sz_d, sy), v_to_b(c), (0.0, 0.0, yaw_r), None, pmat)["vcue_role"] = "prop"

def build_rainbow_arc(col, spec):
    if not spec.get("rainbow_enabled", False): return
    el_deg = float(spec.get("sun_elevation_deg", 20.0))
    if el_deg < 0.0 or el_deg >= 42.0: return
    az = math.radians(float(spec.get("sun_azimuth_deg", 270.0)))
    el = math.radians(el_deg)
    sun_w = Vector((math.sin(az) * math.cos(el), math.sin(el), -math.cos(az) * math.cos(el))).normalized()
    anti = -sun_w
    u_r = anti.cross(Vector((0.0, 1.0, 0.0)))
    if u_r.length < 1e-4: u_r = Vector((1.0, 0.0, 0.0))
    u_r.normalize()
    u_u = u_r.cross(anti).normalized()
    cp = Vector((float(spec["camera_pos"][0]), float(spec["camera_pos"][1]), float(spec["camera_pos"][2])))
    dist = 85.0
    bands = [
        (39.8, 40.25, (0.54, 0.28, 0.88)), (40.25, 40.68, (0.27, 0.42, 0.95)),
        (40.68, 41.10, (0.22, 0.78, 0.91)), (41.10, 41.52, (0.31, 0.84, 0.38)),
        (41.52, 41.94, (0.96, 0.89, 0.27)), (41.94, 42.36, (0.96, 0.58, 0.19)),
        (42.36, 42.80, (0.93, 0.27, 0.24)),
    ]
    steps = 72
    for bi, (a0_d, a1_d, rgb) in enumerate(bands):
        a0, a1 = math.radians(a0_d), math.radians(a1_d)
        quads = []; pts0, pts1 = [], []
        for s in range(steps + 1):
            phi = -math.pi * 0.55 + (s / steps) * (math.pi * 1.10)
            d0 = (anti * math.cos(a0) + (u_u * math.cos(phi) + u_r * math.sin(phi)) * math.sin(a0)).normalized()
            d1 = (anti * math.cos(a1) + (u_u * math.cos(phi) + u_r * math.sin(phi)) * math.sin(a1)).normalized()
            if d0.y >= -0.02 or d1.y >= -0.02:
                pts0.append(cp + d0 * dist); pts1.append(cp + d1 * dist)
            else:
                if len(pts0) >= 2:
                    for k in range(len(pts0) - 1):
                        quads.append((pts0[k], pts0[k+1], pts1[k+1], pts1[k]))
                pts0, pts1 = [], []
        if len(pts0) >= 2:
            for k in range(len(pts0) - 1):
                quads.append((pts0[k], pts0[k+1], pts1[k+1], pts1[k]))
        if quads:
            rmat = make_emission(f"VCUE_RainbowMat_{bi}", rgb, 1.35)
            obj = add_world_quads_mesh(col, f"VCUE_Rainbow_{bi}", quads, [], rmat)
            obj["vcue_role"] = "rainbow_arc"

def write_layout_json(scene, layout_out, shot_id, char_evals):
    if not layout_out or scene.camera is None: return
    cam = scene.camera
    w = int(scene.render.resolution_x); h = int(scene.render.resolution_y)
    focal = float(cam.data.lens)
    people_out = []
    for ce in char_evals:
        hmin, hmax = ce["bbs"]["Head"]
        tmin, tmax = ce["tot_bb"]
        min_x, min_y, max_x, max_y = 1e9, 1e9, -1e9, -1e9
        any_h = False
        for cx in (hmin.x, hmax.x):
            for cy in (hmin.y, hmax.y):
                for cz in (hmin.z, hmax.z):
                    co = world_to_camera_view(scene, cam, v_to_b((cx, cy, cz)))
                    if co.z > 0.1:
                        sx = float(co.x) * w; sy = (1.0 - float(co.y)) * h
                        min_x = min(min_x, sx); min_y = min(min_y, sy)
                        max_x = max(max_x, sx); max_y = max(max_y, sy)
                        any_h = True
        head_bbox_px = [min_x, min_y, max_x, max_y] if any_h else None
        bc = world_to_camera_view(scene, cam, v_to_b((tmin + tmax) * 0.5))
        scx = (0.5 * (head_bbox_px[0] + head_bbox_px[2])) if head_bbox_px is not None else (float(bc.x) * w if bc.z > 0.1 else None)

        body_vis = False
        for bmin, bmax in ce["bbs"].values():
            bx0, by0, bx1, by1 = 1e9, 1e9, -1e9, -1e9
            any_b = False
            for cx in (bmin.x, bmax.x):
                for cy in (bmin.y, bmax.y):
                    for cz in (bmin.z, bmax.z):
                        co = world_to_camera_view(scene, cam, v_to_b((cx, cy, cz)))
                        if co.z > 0.1:
                            sx = float(co.x) * w; sy = (1.0 - float(co.y)) * h
                            bx0 = min(bx0, sx); by0 = min(by0, sy)
                            bx1 = max(bx1, sx); by1 = max(by1, sy)
                            any_b = True
            if any_b and bx1 >= 0.0 and bx0 <= w and by1 >= 0.0 and by0 <= h:
                body_vis = True; break
        in_frame = bool(body_vis and scx is not None and 0.0 <= scx <= w)
        people_out.append({
            "id": ce["id"], "head_bbox_px": head_bbox_px, "screen_x_center": scx,
            "in_frame": in_frame, "head_world_min_y": float(hmin.y),
            "head_world_max_y": float(hmax.y), "min_body_y": float(tmin.y),
        })
    os.makedirs(os.path.dirname(os.path.abspath(layout_out)), exist_ok=True)
    with open(layout_out, "w", encoding="utf-8") as fh:
        json.dump({"shot": shot_id, "width": w, "height": h, "focal_mm": focal, "people": people_out}, fh, indent=2)
"#;
