//! Center body renderers for Tab 3 (`3. Blocking`):
//! - 2D Animatic Experiment panel (keyframe list, pan/zoom toggle, render MP4, V2V clip import)
//! - 3D Stage & Blender body (Start/End toggle, focal length, 42 deg rainbow toggle, top-down
//!   stage canvas, and selected character pose/yaw/position controls)

use crate::paint_blocking_stage::paint_topdown_stage;
use crate::state::WorkbenchState;
use cosmic_text::{FontSystem, SwashCache};
use vcue_gui_primitives::{
    controls::{Action, Controls, FilePickerKind, Rect},
    pixels::{color_from_argb, rect, rect_border},
    ACCENT_AMBER, ACCENT_BLUE, ACCENT_PURPLE, BORDER, STATUS_FAIL, STATUS_LOCKED, STATUS_PASS,
    SURFACE_ALT, TEXT_MUTED, TEXT_PRIMARY,
};
use vcue_model::{ShotBlocking, SpatialSet};

#[allow(clippy::too_many_arguments)]
pub(crate) fn paint_2d_animatic_body(
    state: &WorkbenchState,
    controls: &mut Controls,
    fs: &mut FontSystem,
    swash: &mut SwashCache,
    buf: &mut [u32],
    width: usize,
    height: usize,
    x: f32,
    mut y: f32,
    w: f32,
    bottom: f32,
    blk: &ShotBlocking,
) {
    let i18n = &state.i18n;
    let a2d = &blk.animatic_2d;
    controls.text_styled(
        fs,
        swash,
        buf,
        width,
        height,
        x,
        y,
        (x + w) as i32,
        i18n.t("blocking.animatic.title"),
        true,
        90,
        color_from_argb(TEXT_PRIMARY),
    );
    y += 24.0;

    let pz_lbl = if a2d.motion_pan_zoom {
        format!("[ON] {}", i18n.t("blocking.animatic.pan_zoom"))
    } else {
        i18n.t("blocking.animatic.pan_zoom").to_string()
    };
    let anim_labels: [&str; 4] = [
        i18n.t("blocking.animatic.add_kf"),
        &pz_lbl,
        i18n.t("blocking.animatic.render"),
        i18n.t("blocking.animatic.import_clip"),
    ];
    let mut anim_w: [f32; 4] = [
        (controls.width(fs, anim_labels[0]) + 12.0).ceil().max(48.0),
        (controls.width(fs, anim_labels[1]) + 12.0).ceil().max(48.0),
        (controls.width(fs, anim_labels[2]) + 12.0).ceil().max(48.0),
        (controls.width(fs, anim_labels[3]) + 12.0).ceil().max(48.0),
    ];
    let avail_anim_w = (w - 18.0).max(160.0);
    let sum_anim: f32 = anim_w.iter().sum();
    if sum_anim > avail_anim_w && sum_anim > 1.0 {
        let sc = avail_anim_w / sum_anim;
        for bw in &mut anim_w { *bw = (*bw * sc).floor().max(40.0); }
    }
    let ax0 = x;
    let ax1 = ax0 + anim_w[0] + 6.0;
    let ax2 = ax1 + anim_w[1] + 6.0;
    let ax3 = ax2 + anim_w[2] + 6.0;
    controls.button(
        fs,
        swash,
        buf,
        width,
        height,
        [ax0, y, ax0 + anim_w[0], y + 28.0],
        anim_labels[0],
        ACCENT_BLUE,
        color_from_argb(TEXT_PRIMARY),
        Action::OpenFilePicker(FilePickerKind::BlockingKeyframe),
    );
    controls.button(
        fs,
        swash,
        buf,
        width,
        height,
        [ax1, y, ax1 + anim_w[1], y + 28.0],
        anim_labels[1],
        if a2d.motion_pan_zoom { STATUS_PASS } else { SURFACE_ALT },
        color_from_argb(if a2d.motion_pan_zoom { 0xFF0A_0D12 } else { TEXT_PRIMARY }),
        Action::ToggleBlockingPanZoom,
    );
    controls.button(
        fs,
        swash,
        buf,
        width,
        height,
        [ax2, y, ax2 + anim_w[2], y + 28.0],
        anim_labels[2],
        if a2d.keyframes.is_empty() { STATUS_LOCKED } else { ACCENT_AMBER },
        color_from_argb(if a2d.keyframes.is_empty() { TEXT_MUTED } else { 0xFF0A_0D12 }),
        Action::RenderBlockingAnimatic2D,
    );
    controls.button(
        fs,
        swash,
        buf,
        width,
        height,
        [ax3, y, x + w, y + 28.0],
        anim_labels[3],
        SURFACE_ALT,
        color_from_argb(TEXT_PRIMARY),
        Action::OpenFilePicker(FilePickerKind::BlockingClipMp4),
    );
    y += 38.0;

    let kf_cnt = a2d.keyframes.len().to_string();
    controls.text_styled(
        fs,
        swash,
        buf,
        width,
        height,
        x,
        y,
        (x + w) as i32,
        &i18n.tf("blocking.animatic.kf_count", &[("count", &kf_cnt)]),
        true,
        84,
        color_from_argb(TEXT_MUTED),
    );
    y += 22.0;

    let kf_bottom = (bottom - 88.0).clamp(y + 24.0, (bottom - 48.0).max(y + 24.0));
    if a2d.keyframes.is_empty() {
        controls.text_wrapped(
            fs,
            swash,
            buf,
            width,
            height,
            x,
            y,
            w,
            kf_bottom,
            i18n.t("blocking.animatic.empty_kfs"),
            false,
            84,
            color_from_argb(TEXT_MUTED),
        );
    } else {
        for (ki, kf) in a2d.keyframes.iter().enumerate() {
            if y + 30.0 > kf_bottom {
                break;
            }
            rect(buf, width, height, x as i32, y as i32, w as i32, 28, SURFACE_ALT);
            rect_border(buf, width, height, x as i32, y as i32, w as i32, 28, 1, BORDER);
            controls.text_styled(
                fs,
                swash,
                buf,
                width,
                height,
                x + 8.0,
                y + 5.0,
                (x + w - 42.0) as i32,
                &format!("#{} | {}", ki + 1, kf.path),
                false,
                82,
                color_from_argb(TEXT_PRIMARY),
            );
            controls.button(
                fs,
                swash,
                buf,
                width,
                height,
                [x + w - 34.0, y + 2.0, x + w - 4.0, y + 26.0],
                "X",
                0xFF3A_1A1E,
                color_from_argb(STATUS_FAIL),
                Action::RemoveBlockingKeyframe(ki),
            );
            y += 32.0;
        }
    }

    let card_y = kf_bottom + 6.0;
    let card_h = (bottom - card_y - 8.0).max(0.0);
    if card_h < 32.0 {
        return;
    }
    rect(buf, width, height, x as i32, card_y as i32, w as i32, card_h as i32, 0xFF10_1622);
    rect_border(buf, width, height, x as i32, card_y as i32, w as i32, card_h as i32, 1, BORDER);
    if let Some(ref vid) = a2d.rendered_animatic.as_ref().or(a2d.external_clip.as_ref()) {
        let lbl = if a2d.rendered_animatic.is_some() {
            i18n.t("blocking.animatic.rendered_preview")
        } else {
            i18n.t("blocking.animatic.external_preview")
        };
        controls.pill(
            fs,
            swash,
            buf,
            width,
            height,
            x + 10.0,
            card_y + 10.0,
            lbl,
            STATUS_PASS,
            color_from_argb(0xFF0A_0D12),
        );
        controls.text_wrapped(
            fs,
            swash,
            buf,
            width,
            height,
            x + 10.0,
            card_y + 38.0,
            w - 20.0,
            card_y + card_h - 6.0,
            &vid.path,
            false,
            82,
            color_from_argb(TEXT_PRIMARY),
        );
    } else {
        controls.text_wrapped(
            fs,
            swash,
            buf,
            width,
            height,
            x + 10.0,
            card_y + 14.0,
            w - 20.0,
            card_y + card_h - 8.0,
            i18n.t("blocking.animatic.no_video"),
            false,
            84,
            color_from_argb(TEXT_MUTED),
        );
    }
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn paint_3d_stage_body(
    state: &WorkbenchState,
    controls: &mut Controls,
    fs: &mut FontSystem,
    swash: &mut SwashCache,
    buf: &mut [u32],
    width: usize,
    height: usize,
    x: f32,
    mut y: f32,
    w: f32,
    bottom: f32,
    blk: &ShotBlocking,
    set: Option<&SpatialSet>,
) {
    let i18n = &state.i18n;
    let edit_end = state.blocking_ui.edit_end;

    let mut tx = x;
    let start_lbl = i18n.t("blocking.stage.edit_start");
    let end_lbl = i18n.t("blocking.stage.edit_end");
    let compact_stage = w < 320.0 || (bottom - y) < 230.0;
    let b_start = if compact_stage {
        (controls.width(fs, start_lbl) + 8.0).clamp(42.0, 62.0)
    } else {
        (controls.width(fs, start_lbl) + 14.0).clamp(72.0, 96.0)
    };
    let b_end = if compact_stage {
        (controls.width(fs, end_lbl) + 8.0).clamp(42.0, 62.0)
    } else {
        (controls.width(fs, end_lbl) + 14.0).clamp(72.0, 96.0)
    };
    controls.button(
        fs,
        swash,
        buf,
        width,
        height,
        [tx, y, tx + b_start, y + 24.0],
        start_lbl,
        if !edit_end { ACCENT_BLUE } else { SURFACE_ALT },
        color_from_argb(TEXT_PRIMARY),
        Action::SetBlockingEditEnd(false),
    );
    tx += b_start + 4.0;
    controls.button(
        fs,
        swash,
        buf,
        width,
        height,
        [tx, y, tx + b_end, y + 24.0],
        end_lbl,
        if edit_end { ACCENT_AMBER } else { SURFACE_ALT },
        color_from_argb(if edit_end { 0xFF0A_0D12 } else { TEXT_PRIMARY }),
        Action::SetBlockingEditEnd(true),
    );
    tx += b_end + 6.0;
    let add_lbl = i18n.t("blocking.chars.add");
    let add_w = (controls.width(fs, add_lbl) + 14.0).ceil().max(if compact_stage { 64.0 } else { 96.0 });
    let add_x = (x + w - add_w).max(x);
    if tx + 32.0 <= add_x - 4.0 {
        controls.button(
            fs,
            swash,
            buf,
            width,
            height,
            [tx, y, tx + 32.0, y + 24.0],
            "-5",
            SURFACE_ALT,
            color_from_argb(TEXT_PRIMARY),
            Action::NudgeBlockingFocal(-5),
        );
        tx += 35.0;
        let focal_pw = controls.pill(
            fs,
            swash,
            buf,
            width,
            height,
            tx,
            y + 2.0,
            &format!("{:.0}mm", blk.camera.focal_mm),
            0xFF1A_2230,
            color_from_argb(TEXT_PRIMARY),
        );
        tx += focal_pw + 4.0;
        if tx + 32.0 <= add_x - 4.0 {
            controls.button(
                fs,
                swash,
                buf,
                width,
                height,
                [tx, y, tx + 32.0, y + 24.0],
                "+5",
                SURFACE_ALT,
                color_from_argb(TEXT_PRIMARY),
                Action::NudgeBlockingFocal(5),
            );
            tx += 37.0;
        }
    }

    let rb_lbl = i18n.t("blocking.camera.rainbow_short");
    let rb_needed = (controls.width(fs, rb_lbl) + 14.0).clamp(76.0, 108.0);
    if tx + rb_needed + 4.0 <= add_x {
        controls.button(
            fs,
            swash,
            buf,
            width,
            height,
            [tx, y, tx + rb_needed, y + 24.0],
            rb_lbl,
            if blk.lighting.rainbow_arc { STATUS_PASS } else { SURFACE_ALT },
            color_from_argb(if blk.lighting.rainbow_arc { 0xFF0A_0D12 } else { TEXT_MUTED }),
            Action::ToggleBlockingRainbow,
        );
    }
    controls.button(
        fs,
        swash,
        buf,
        width,
        height,
        [add_x, y, x + w, y + 24.0],
        add_lbl,
        ACCENT_BLUE,
        color_from_argb(TEXT_PRIMARY),
        Action::AddBlockingChar,
    );
    y += 30.0;

    let avail_after_bar = (bottom - y - 8.0).max(40.0);
    let show_char_footer = avail_after_bar >= 176.0;
    let footer_controls_h = if show_char_footer {
        if avail_after_bar < 240.0 { 88.0 } else { 104.0 }
    } else {
        0.0
    };
    let stage_bottom = if show_char_footer {
        (bottom - footer_controls_h - 10.0).max(y + 80.0)
    } else {
        (bottom - 8.0).max(y + 40.0)
    };
    let stage_rect: Rect = [x, y, x + w, stage_bottom];
    paint_topdown_stage(state, controls, fs, swash, buf, width, height, stage_rect, blk, set);

    if !show_char_footer {
        return;
    }

    let cy = stage_bottom + 8.0;
    let ch_h = (bottom - cy - 8.0).max(60.0);
    rect(buf, width, height, x as i32, cy as i32, w as i32, ch_h as i32, SURFACE_ALT);
    rect_border(buf, width, height, x as i32, cy as i32, w as i32, ch_h as i32, 1, BORDER);

    if blk.characters.is_empty() {
        controls.text_wrapped(
            fs,
            swash,
            buf,
            width,
            height,
            x + 10.0,
            cy + 14.0,
            w - 20.0,
            cy + ch_h - 6.0,
            i18n.t("blocking.chars.empty"),
            false,
            82,
            color_from_argb(TEXT_MUTED),
        );
        return;
    }

    let sel_ci = state.blocking_ui.selected_char.min(blk.characters.len() - 1);
    let mut cx = x + 8.0;
    let row1_y = cy + 8.0;
    for (ci, ch) in blk.characters.iter().enumerate() {
        let lbl = if ch.label.is_empty() {
            ch.character_id.as_str()
        } else {
            ch.label.as_str()
        };
        let bw = (controls.width(fs, lbl) + 18.0).clamp(58.0, 120.0);
        if cx + bw > x + w - 42.0 {
            break;
        }
        let active = ci == sel_ci && state.blocking_ui.selected_handle_kind == 0;
        controls.button(
            fs,
            swash,
            buf,
            width,
            height,
            [cx, row1_y, cx + bw, row1_y + 24.0],
            lbl,
            if active { ACCENT_BLUE } else { 0xFF18_202D },
            color_from_argb(TEXT_PRIMARY),
            Action::SelectBlockingChar(ci),
        );
        cx += bw + 5.0;
    }
    controls.button(
        fs,
        swash,
        buf,
        width,
        height,
        [x + w - 34.0, row1_y, x + w - 8.0, row1_y + 24.0],
        "X",
        0xFF3A_1A1E,
        color_from_argb(STATUS_FAIL),
        Action::RemoveBlockingChar(sel_ci),
    );

    let ch = &blk.characters[sel_ci];
    let (pos, yaw, pose) = if edit_end {
        (ch.end_pos, ch.end_yaw_deg, ch.end_pose)
    } else {
        (ch.start_pos, ch.start_yaw_deg, ch.start_pose)
    };
    let row2_y = cy + 38.0;
    let info = format!(
        "({:.1}m, {:.1}m)  {}: {:.0} deg",
        pos[0],
        pos[2],
        i18n.t("blocking.chars.yaw"),
        yaw
    );
    controls.text_styled(
        fs,
        swash,
        buf,
        width,
        height,
        x + 8.0,
        row2_y + 4.0,
        (x + w - 10.0) as i32,
        &info,
        false,
        80,
        color_from_argb(TEXT_MUTED),
    );

    let row3_y = cy + 62.0;
    if row3_y + 24.0 > cy + ch_h - 2.0 {
        return;
    }
    let mut bx = x + 8.0;
    for (lbl, delta) in [("-45", -45), ("-15", -15), ("+15", 15), ("+45", 45)] {
        if bx + 42.0 > x + w - 8.0 {
            break;
        }
        controls.button(
            fs,
            swash,
            buf,
            width,
            height,
            [bx, row3_y, bx + 42.0, row3_y + 24.0],
            lbl,
            0xFF18_202D,
            color_from_argb(TEXT_PRIMARY),
            Action::NudgeBlockingCharYaw(sel_ci, delta),
        );
        bx += 46.0;
    }
    let pose_key = format!("blocking.pose.{}", pose.as_str());
    let pose_lbl = i18n.tf("blocking.char_pose_btn", &[("pose", i18n.t(&pose_key))]);
    if bx + 80.0 < x + w - 8.0 {
        controls.button(
            fs,
            swash,
            buf,
            width,
            height,
            [bx + 4.0, row3_y, x + w - 8.0, row3_y + 24.0],
            &pose_lbl,
            ACCENT_PURPLE,
            color_from_argb(TEXT_PRIMARY),
            Action::CycleBlockingCharPose(sel_ci),
        );
    }
}
