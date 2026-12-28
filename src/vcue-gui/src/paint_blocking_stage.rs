//! Pure-Rust software-rendered Top-Down 3D Spatial Stage Canvas (`+X` East, `+Z` South).
//! Draws world meter grid, set architecture/props/doorways, red-hatched `HIDDEN ZONE`
//! occlusion volumes, camera FOV frustum cone + target reticle, and interactive Start/End
//! character pins with yaw facing arrows and motion trails.

use crate::state::WorkbenchState;
use cosmic_text::{FontSystem, SwashCache};
use vcue_gui_primitives::{
    controls::{Action, Controls, Rect},
    pixels::{blend, color_from_argb, rect, rect_border},
    theme::tone,
    ACCENT_AMBER, ACCENT_BLUE, ACCENT_PURPLE, BORDER, STATUS_FAIL, STATUS_PASS, TEXT_MUTED,
    TEXT_PRIMARY,
};
use vcue_model::{ShotBlocking, SpatialElementKind, SpatialSet};

#[inline]
fn put_clipped_px(
    buf: &mut [u32],
    width: usize,
    height: usize,
    clip: [i32; 4],
    x: i32,
    y: i32,
    argb: u32,
) {
    if x < clip[0] || x >= clip[2] || y < clip[1] || y >= clip[3] {
        return;
    }
    if x < 0 || y < 0 || x >= width as i32 || y >= height as i32 {
        return;
    }
    let idx = y as usize * width + x as usize;
    let Some(dst) = buf.get_mut(idx) else {
        return;
    };
    let c = tone(argb);
    let a = (c >> 24) & 0xFF;
    let r = (c >> 16) & 0xFF;
    let g = (c >> 8) & 0xFF;
    let b = c & 0xFF;
    blend(dst, r, g, b, a);
}

#[allow(clippy::too_many_arguments)]
fn draw_line(
    buf: &mut [u32],
    width: usize,
    height: usize,
    clip: [i32; 4],
    mut x0: i32,
    mut y0: i32,
    x1: i32,
    y1: i32,
    color: u32,
) {
    let dx = (x1 - x0).abs();
    let sx = if x0 < x1 { 1 } else { -1 };
    let dy = -(y1 - y0).abs();
    let sy = if y0 < y1 { 1 } else { -1 };
    let mut err = dx + dy;
    let mut steps = 0usize;
    let max_steps = (dx.abs() + (-dy).abs() + 2) as usize;
    while steps <= max_steps {
        put_clipped_px(buf, width, height, clip, x0, y0, color);
        if x0 == x1 && y0 == y1 {
            break;
        }
        let e2 = 2 * err;
        if e2 >= dy {
            err += dy;
            x0 += sx;
        }
        if e2 <= dx {
            err += dx;
            y0 += sy;
        }
        steps += 1;
    }
}

#[allow(clippy::too_many_arguments)]
fn draw_circle_filled(
    buf: &mut [u32],
    width: usize,
    height: usize,
    clip: [i32; 4],
    cx: i32,
    cy: i32,
    radius: i32,
    color: u32,
) {
    let r2 = radius * radius;
    for dy in -radius..=radius {
        for dx in -radius..=radius {
            if dx * dx + dy * dy <= r2 {
                put_clipped_px(buf, width, height, clip, cx + dx, cy + dy, color);
            }
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn draw_circle_ring(
    buf: &mut [u32],
    width: usize,
    height: usize,
    clip: [i32; 4],
    cx: i32,
    cy: i32,
    radius: i32,
    color: u32,
) {
    let r_out = radius * radius;
    let r_in = (radius - 2).max(0) * (radius - 2).max(0);
    for dy in -radius..=radius {
        for dx in -radius..=radius {
            let d2 = dx * dx + dy * dy;
            if d2 <= r_out && d2 >= r_in {
                put_clipped_px(buf, width, height, clip, cx + dx, cy + dy, color);
            }
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn draw_hatched_rect(
    buf: &mut [u32],
    width: usize,
    height: usize,
    clip: [i32; 4],
    rx0: i32,
    ry0: i32,
    rx1: i32,
    ry1: i32,
    fill_col: u32,
    hatch_col: u32,
    border_col: u32,
) {
    let x0 = rx0.max(clip[0]);
    let y0 = ry0.max(clip[1]);
    let x1 = rx1.min(clip[2]);
    let y1 = ry1.min(clip[3]);
    if x0 >= x1 || y0 >= y1 {
        return;
    }
    rect(buf, width, height, x0, y0, x1 - x0, y1 - y0, fill_col);
    for py in y0..y1 {
        for px in x0..x1 {
            if ((px + py).rem_euclid(8)) < 2 {
                put_clipped_px(buf, width, height, clip, px, py, hatch_col);
            }
        }
    }
    rect_border(buf, width, height, x0, y0, x1 - x0, y1 - y0, 2, border_col);
}

fn compute_world_bounds(blk: &ShotBlocking, set: Option<&SpatialSet>) -> (f32, f32, f32, f32) {
    let mut min_x = -6.0f32;
    let mut max_x = 6.0f32;
    let mut min_z = -8.0f32;
    let mut max_z = 7.0f32;

    let mut include = |x: f32, z: f32, pad: f32| {
        min_x = min_x.min(x - pad);
        max_x = max_x.max(x + pad);
        min_z = min_z.min(z - pad);
        max_z = max_z.max(z + pad);
    };

    if let Some(st) = set {
        for el in &st.elements {
            let hx = el.size[0].abs() * 0.5 + 1.2;
            let hz = el.size[2].abs() * 0.5 + 1.2;
            // Clamp huge distant horizon landmarks so foreground stage remains crisp
            if el.position[2] > -12.0 {
                include(el.position[0] - hx, el.position[2] - hz, 0.5);
                include(el.position[0] + hx, el.position[2] + hz, 0.5);
            }
        }
    }
    for ch in &blk.characters {
        include(ch.start_pos[0], ch.start_pos[2], 1.5);
        include(ch.end_pos[0], ch.end_pos[2], 1.5);
    }
    include(blk.camera.start_pos[0], blk.camera.start_pos[2], 1.5);
    include(blk.camera.start_look_at[0], blk.camera.start_look_at[2], 1.5);
    include(blk.camera.end_pos[0], blk.camera.end_pos[2], 1.5);
    include(blk.camera.end_look_at[0], blk.camera.end_look_at[2], 1.5);

    (min_x, max_x, min_z, max_z)
}

/// Render interactive Top-Down 3D Stage Canvas inside `canvas` rect.
#[allow(clippy::too_many_arguments)]
pub(crate) fn paint_topdown_stage(
    state: &WorkbenchState,
    controls: &mut Controls,
    fs: &mut FontSystem,
    swash: &mut SwashCache,
    buf: &mut [u32],
    width: usize,
    height: usize,
    canvas: Rect,
    blk: &ShotBlocking,
    set: Option<&SpatialSet>,
) {
    let i18n = &state.i18n;
    let cx0 = canvas[0].round() as i32;
    let cy0 = canvas[1].round() as i32;
    let cw = (canvas[2] - canvas[0]).round() as i32;
    let ch = (canvas[3] - canvas[1]).round() as i32;
    if cw < 40 || ch < 40 {
        return;
    }

    let clip = [cx0 + 1, cy0 + 1, cx0 + cw - 1, cy0 + ch - 1];
    rect(buf, width, height, cx0, cy0, cw, ch, 0xFF0C_111A);

    let (min_x, max_x, min_z, max_z) = compute_world_bounds(blk, set);
    let span_x = (max_x - min_x).max(2.0);
    let span_z = (max_z - min_z).max(2.0);
    let inner_w = (cw - 16).max(20) as f32;
    let inner_h = (ch - 16).max(20) as f32;
    let scale = (inner_w / span_x).min(inner_h / span_z);
    let world_w_px = span_x * scale;
    let world_h_px = span_z * scale;
    let ox = canvas[0] + (cw as f32 - world_w_px) * 0.5;
    let oy = canvas[1] + (ch as f32 - world_h_px) * 0.5;
    let active_rect: Rect = [ox, oy, ox + world_w_px, oy + world_h_px];

    // Register stage coordinate zone for click-to-place & pointer dragging
    controls.stage_zone(active_rect, min_x, max_x, min_z, max_z);

    let to_px = |wx: f32, wz: f32| -> (i32, i32) {
        let px = (ox + (wx - min_x) * scale).round() as i32;
        let py = (oy + (wz - min_z) * scale).round() as i32;
        (px, py)
    };

    // 1. Meter Grid (every 1m; bolder axes at X=0, Z=0)
    let gx0 = min_x.floor() as i32;
    let gx1 = max_x.ceil() as i32;
    for gx in gx0..=gx1 {
        let (px, _) = to_px(gx as f32, 0.0);
        let col = if gx == 0 { 0xFF28_3852 } else { 0xFF16_1F2E };
        draw_line(buf, width, height, clip, px, clip[1], px, clip[3] - 1, col);
    }
    let gz0 = min_z.floor() as i32;
    let gz1 = max_z.ceil() as i32;
    for gz in gz0..=gz1 {
        let (_, py) = to_px(0.0, gz as f32);
        let col = if gz == 0 { 0xFF28_3852 } else { 0xFF16_1F2E };
        draw_line(buf, width, height, clip, clip[0], py, clip[2] - 1, py, col);
    }

    // 2. Spatial Set Elements (architecture, props, doorways, and red-hatched HIDDEN ZONE)
    if let Some(st) = set {
        for el in &st.elements {
            let hx = (el.size[0].abs() * 0.5).max(0.15);
            let hz = (el.size[2].abs() * 0.5).max(0.15);
            let (rx0, ry0) = to_px(el.position[0] - hx, el.position[2] - hz);
            let (rx1, ry1) = to_px(el.position[0] + hx, el.position[2] + hz);
            let x0 = rx0.min(rx1);
            let x1 = rx0.max(rx1);
            let y0 = ry0.min(ry1);
            let y1 = ry0.max(ry1);
            if x1 < clip[0] || x0 > clip[2] || y1 < clip[1] || y0 > clip[3] {
                continue;
            }
            if el.is_hidden_volume {
                draw_hatched_rect(
                    buf,
                    width,
                    height,
                    clip,
                    x0,
                    y0,
                    x1,
                    y1,
                    0x6699_1B1B,
                    0xCCEF_4444,
                    STATUS_FAIL,
                );
                let hz_lbl = i18n.t("blocking.stage.hidden_zone");
                controls.text_styled(
                    fs,
                    swash,
                    buf,
                    width,
                    height,
                    (x0.max(clip[0]) + 4) as f32,
                    (y0.max(clip[1]) + 3) as f32,
                    (x1.min(clip[2]) - 2).max(x0 + 20),
                    hz_lbl,
                    true,
                    72,
                    color_from_argb(0xFFFCA5A5),
                );
            } else {
                let (fill_c, border_c) = match el.kind {
                    SpatialElementKind::Doorway => (0x55F5_9E0B, ACCENT_AMBER),
                    SpatialElementKind::Altar => (0x6647_5569, 0xFF94_A3B8),
                    SpatialElementKind::Shelter
                    | SpatialElementKind::GableRoof
                    | SpatialElementKind::Architecture => {
                        (0x5533_4155, 0xFF64_748B)
                    }
                    SpatialElementKind::Prop => (0x552E_4A3D, STATUS_PASS),
                    SpatialElementKind::Landmark => (0x443B_82F6, ACCENT_BLUE),
                    SpatialElementKind::OcclusionVolume => (0x6699_1B1B, STATUS_FAIL),
                };
                let cx_a = x0.max(clip[0]);
                let cy_a = y0.max(clip[1]);
                let cx_b = x1.min(clip[2]);
                let cy_b = y1.min(clip[3]);
                if cx_b > cx_a && cy_b > cy_a {
                    rect(buf, width, height, cx_a, cy_a, cx_b - cx_a, cy_b - cy_a, fill_c);
                    rect_border(buf, width, height, cx_a, cy_a, cx_b - cx_a, cy_b - cy_a, 1, border_c);
                    if cx_b - cx_a >= 34 && cy_b - cy_a >= 14 {
                        controls.text_styled(
                            fs,
                            swash,
                            buf,
                            width,
                            height,
                            (cx_a + 4) as f32,
                            (cy_a + 2) as f32,
                            cx_b - 2,
                            &el.name,
                            false,
                            70,
                            color_from_argb(TEXT_MUTED),
                        );
                    }
                }
            }
        }
    }

    // 3. Camera Frustum Cone + Camera & Look-At Reticle Pins
    let edit_end = state.blocking_ui.edit_end;
    let cam_pos = if edit_end {
        blk.camera.end_pos
    } else {
        blk.camera.start_pos
    };
    let cam_tgt = if edit_end {
        blk.camera.end_look_at
    } else {
        blk.camera.start_look_at
    };
    let (cam_px, cam_py) = to_px(cam_pos[0], cam_pos[2]);
    let (tgt_px, tgt_py) = to_px(cam_tgt[0], cam_tgt[2]);

    let dx = cam_tgt[0] - cam_pos[0];
    let dz = cam_tgt[2] - cam_pos[2];
    let dist = (dx * dx + dz * dz).sqrt().max(0.5);
    let fwd_x = dx / dist;
    let fwd_z = dz / dist;
    let aspect =
        (state.project.chapter.width.max(1) as f32) / (state.project.chapter.height.max(1) as f32);
    let half_tan = (12.0 / blk.camera.focal_mm.max(10.0)) * aspect;
    let cone_len = dist.max(4.5).min(12.0);
    let perp_x = -fwd_z;
    let perp_z = fwd_x;
    let spread = cone_len * half_tan.min(2.2);
    let lx = cam_pos[0] + fwd_x * cone_len + perp_x * spread;
    let lz = cam_pos[2] + fwd_z * cone_len + perp_z * spread;
    let rx = cam_pos[0] + fwd_x * cone_len - perp_x * spread;
    let rz = cam_pos[2] + fwd_z * cone_len - perp_z * spread;
    let (l_px, l_py) = to_px(lx, lz);
    let (r_px, r_py) = to_px(rx, rz);

    // Subtle fan rays inside frustum cone
    for step in 1..6 {
        let t = step as f32 / 6.0;
        let mx = l_px + ((r_px - l_px) as f32 * t).round() as i32;
        let my = l_py + ((r_py - l_py) as f32 * t).round() as i32;
        draw_line(buf, width, height, clip, cam_px, cam_py, mx, my, 0x333B_82F6);
    }
    draw_line(buf, width, height, clip, cam_px, cam_py, l_px, l_py, 0xAA60_A5FA);
    draw_line(buf, width, height, clip, cam_px, cam_py, r_px, r_py, 0xAA60_A5FA);
    draw_line(buf, width, height, clip, l_px, l_py, r_px, r_py, 0x5560_A5FA);
    draw_line(buf, width, height, clip, cam_px, cam_py, tgt_px, tgt_py, 0xCC93_C5FD);

    // Camera pin (draggable handle kind=1)
    let cam_sel = state.blocking_ui.selected_handle_kind == 1;
    draw_circle_filled(buf, width, height, clip, cam_px, cam_py, 8, ACCENT_BLUE);
    if cam_sel {
        draw_circle_ring(buf, width, height, clip, cam_px, cam_py, 12, ACCENT_AMBER);
    }
    controls.text_styled(
        fs,
        swash,
        buf,
        width,
        height,
        (cam_px + 10) as f32,
        (cam_py - 8) as f32,
        clip[2] - 4,
        &format!("CAM {:.0}mm", blk.camera.focal_mm),
        true,
        74,
        color_from_argb(0xFF93_C5FD),
    );
    controls.target(
        [
            (cam_px - 12) as f32,
            (cam_py - 12) as f32,
            (cam_px + 12) as f32,
            (cam_py + 12) as f32,
        ],
        Action::SelectStageHandle(1, 0),
    );

    // Target reticle (draggable handle kind=2)
    let tgt_sel = state.blocking_ui.selected_handle_kind == 2;
    draw_line(buf, width, height, clip, tgt_px - 7, tgt_py, tgt_px + 7, tgt_py, ACCENT_AMBER);
    draw_line(buf, width, height, clip, tgt_px, tgt_py - 7, tgt_px, tgt_py + 7, ACCENT_AMBER);
    draw_circle_ring(
        buf,
        width,
        height,
        clip,
        tgt_px,
        tgt_py,
        if tgt_sel { 9 } else { 6 },
        ACCENT_AMBER,
    );
    controls.target(
        [
            (tgt_px - 10) as f32,
            (tgt_py - 10) as f32,
            (tgt_px + 10) as f32,
            (tgt_py + 10) as f32,
        ],
        Action::SelectStageHandle(2, 0),
    );

    // 4. Character Start/End Pins + Motion Trails + Facing Arrows
    let char_palette = [STATUS_PASS, ACCENT_PURPLE, ACCENT_AMBER, 0xFF38_BDF8];
    for (ci, ch) in blk.characters.iter().enumerate() {
        let base_col = char_palette[ci % char_palette.len()];
        let (sx, sy) = to_px(ch.start_pos[0], ch.start_pos[2]);
        let (ex, ey) = to_px(ch.end_pos[0], ch.end_pos[2]);
        let moved = (sx - ex).abs() > 2 || (sy - ey).abs() > 2;
        if moved {
            draw_line(buf, width, height, clip, sx, sy, ex, ey, 0xAAFB_BF24);
            // Ghost pin for the non-active phase
            let (gx, gy) = if edit_end { (sx, sy) } else { (ex, ey) };
            draw_circle_ring(buf, width, height, clip, gx, gy, 7, 0xAAFB_BF24);
        }

        let (px, py, yaw_deg) = if edit_end {
            (ex, ey, ch.end_yaw_deg)
        } else {
            (sx, sy, ch.start_yaw_deg)
        };
        let rad = yaw_deg.to_radians();
        // VCUE yaw: 0 deg faces +Z (South), +90 deg faces +X (East)
        let fx = rad.sin();
        let fz = rad.cos();
        let ax = px + (fx * 18.0).round() as i32;
        let ay = py + (fz * 18.0).round() as i32;
        draw_line(buf, width, height, clip, px, py, ax, ay, TEXT_PRIMARY);

        let is_sel =
            state.blocking_ui.selected_handle_kind == 0 && state.blocking_ui.selected_char == ci;
        draw_circle_filled(buf, width, height, clip, px, py, 8, base_col);
        if is_sel {
            draw_circle_ring(buf, width, height, clip, px, py, 12, TEXT_PRIMARY);
        }
        let tag = if ch.label.is_empty() {
            ch.character_id.as_str()
        } else {
            ch.label.as_str()
        };
        controls.text_styled(
            fs,
            swash,
            buf,
            width,
            height,
            (px + 10) as f32,
            (py - 9) as f32,
            clip[2] - 4,
            tag,
            true,
            76,
            color_from_argb(TEXT_PRIMARY),
        );
        controls.target(
            [
                (px - 13) as f32,
                (py - 13) as f32,
                (px + 13) as f32,
                (py + 13) as f32,
            ],
            Action::SelectStageHandle(0, ci),
        );
    }

    // 5. Outer border + compact axis/hint overlays
    rect_border(buf, width, height, cx0, cy0, cw, ch, 1, BORDER);
    controls.text_styled(
        fs,
        swash,
        buf,
        width,
        height,
        canvas[0] + 8.0,
        canvas[1] + 5.0,
        (canvas[2] - 8.0) as i32,
        i18n.t("blocking.stage.title"),
        true,
        74,
        color_from_argb(TEXT_MUTED),
    );
    controls.text_styled(
        fs,
        swash,
        buf,
        width,
        height,
        canvas[0] + 8.0,
        canvas[3] - 18.0,
        (canvas[2] - 8.0) as i32,
        i18n.t("blocking.stage.click_hint"),
        false,
        72,
        color_from_argb(TEXT_MUTED),
    );
}
