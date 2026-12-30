//! Right column of Tab 3 (`3. Blocking`):
//! - Live `vcue_block` spatial constraint gate checks (7 geometric/occlusion checks)
//! - Canonical 4-View sheet angle router + prompt spatial hint
//! - Blender 5.2.6 / 4.x bridge (detected version, editable binary path, build/open/re-import,
//!   and viewport/depth/pose pass status cards)

use crate::paint_blocking_refs::paint_spatial_set_2d_ref_card;
use crate::state::WorkbenchState;
use cosmic_text::{FontSystem, SwashCache};
use vcue_gui_primitives::{
    controls::{Action, Controls, Rect, TextFieldPaint, TextInputTarget},
    pixels::{color_from_argb, rect, rect_border},
    ACCENT_AMBER, ACCENT_BLUE, ACCENT_PURPLE, BORDER, STATUS_FAIL, STATUS_LOOK, STATUS_PASS,
    SURFACE_ALT, TEXT_MUTED, TEXT_PRIMARY,
};
use vcue_model::ProjectV4;

/// Resolve a blocking character's display name from its character sheet, falling back to stripping
/// a numeric duplicate suffix like `_2` (e.g. `sheet_shem_era1_2` -> `sheet_shem_era1`).
pub fn lookup_blocking_sheet_name<'a>(project: &'a ProjectV4, char_id: &'a str) -> &'a str {
    if let Some(sh) = project.sheet(char_id) {
        return sh.character_id.as_str();
    }
    if let Some((base, suffix)) = char_id.rsplit_once('_') {
        if !base.is_empty() && !suffix.is_empty() && suffix.bytes().all(|b| b.is_ascii_digit()) {
            if let Some(sh) = project.sheet(base) {
                return sh.character_id.as_str();
            }
        }
    }
    char_id
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn paint_blocking_right_column(
    state: &WorkbenchState,
    controls: &mut Controls,
    fs: &mut FontSystem,
    swash: &mut SwashCache,
    buf: &mut [u32],
    width: usize,
    height: usize,
    bounds: Rect,
) {
    let i18n = &state.i18n;
    let col_w = bounds[2] - bounds[0];
    let pad = if col_w < 260.0 { 8.0 } else { 12.0 };
    let x = bounds[0] + pad;
    let w = (col_w - pad * 2.0).max(120.0);
    let mut y = bounds[1] + 8.0;
    let total_h = (bounds[3] - bounds[1]).max(120.0);

    // 0. Canonical SpatialSet 2D Reference Ground-Truth Viewer Card
    let has_refs = state
        .active_blocking_spatial_set()
        .is_some_and(|st| !st.reference_images.is_empty());
    let ref_h = if total_h < 420.0 {
        if has_refs {
            (total_h * 0.62).clamp(150.0, 196.0)
        } else {
            (total_h * 0.36).clamp(84.0, 118.0)
        }
    } else if has_refs {
        (total_h * 0.42).clamp(192.0, 268.0)
    } else {
        (total_h * 0.19).clamp(96.0, 128.0)
    };
    let ref_rect: Rect = [x, y, x + w, (y + ref_h).min(bounds[3] - 8.0)];
    paint_spatial_set_2d_ref_card(state, controls, fs, swash, buf, width, height, ref_rect);
    y = ref_rect[3] + 8.0;

    if y + 28.0 > bounds[3] - 6.0 {
        return;
    }

    // 1. Live Spatial Constraint Gate
    let ev = &state.blocking_ui.eval_cache;
    let passed_cnt = ev.checks.iter().filter(|c| c.passed).count();
    let total_cnt = ev.checks.len();
    let p_s = passed_cnt.to_string();
    let t_s = total_cnt.to_string();
    let summary = i18n.tf("blocking.gate.summary", &[("passed", &p_s), ("total", &t_s)]);

    let badge_w = (controls.width(fs, &summary) + 18.0).min(110.0);
    controls.text_styled(
        fs,
        swash,
        buf,
        width,
        height,
        x,
        y,
        (x + w - badge_w - 6.0).max(x + 40.0) as i32,
        i18n.t("blocking.gate.title"),
        true,
        if col_w < 260.0 { 78 } else { 86 },
        color_from_argb(TEXT_PRIMARY),
    );
    controls.pill(
        fs,
        swash,
        buf,
        width,
        height,
        x + w - badge_w,
        y - 1.0,
        &summary,
        if ev.all_passed { STATUS_PASS } else { STATUS_FAIL },
        color_from_argb(if ev.all_passed { 0xFF0A_0D12 } else { TEXT_PRIMARY }),
    );
    y += 24.0;

    let show_blender = bounds[3] - y >= 198.0;
    let blender_h = if bounds[3] - y >= 330.0 { 228.0 } else { 188.0 };
    let blender_top = (bounds[3] - blender_h - 6.0).max(y + 42.0);
    let gate_limit = if show_blender {
        blender_top - 8.0
    } else {
        bounds[3] - 8.0
    };

    for check in &ev.checks {
        if y + 26.0 > gate_limit {
            break;
        }
        let line = format!("{}: {}", check.label, check.detail);
        let (_, meas_h) = controls.measure_wrapped(fs, &line, false, 74, w - 58.0);
        let row_h = (meas_h + 8.0).clamp(24.0, 44.0);
        if y + row_h > gate_limit {
            break;
        }
        rect(
            buf,
            width,
            height,
            x as i32,
            y as i32,
            w as i32,
            row_h as i32,
            if check.passed { 0xFF13_1D24 } else { 0xFF2B_1519 },
        );
        rect_border(
            buf,
            width,
            height,
            x as i32,
            y as i32,
            w as i32,
            row_h as i32,
            1,
            if check.passed { BORDER } else { STATUS_FAIL },
        );
        let (p_lbl, p_bg, p_ink) = if check.passed {
            (i18n.t("blocking.gate.pass"), STATUS_PASS, 0xFF0A_0D12)
        } else {
            (i18n.t("blocking.gate.fail"), STATUS_FAIL, TEXT_PRIMARY)
        };
        controls.pill(
            fs,
            swash,
            buf,
            width,
            height,
            x + 5.0,
            y + 2.0,
            p_lbl,
            p_bg,
            color_from_argb(p_ink),
        );
        controls.text_wrapped(
            fs,
            swash,
            buf,
            width,
            height,
            x + 54.0,
            y + 4.0,
            w - 58.0,
            y + row_h - 2.0,
            &line,
            false,
            74,
            color_from_argb(if check.passed { TEXT_PRIMARY } else { 0xFFFCA5A5 }),
        );
        y += row_h + 4.0;
    }

    // 2. 4-View Sheet Angle Router + Prompt Spatial Hint
    if !ev.routed_views.is_empty() && y + 34.0 <= gate_limit {
        y += 2.0;
        controls.text_styled(
            fs,
            swash,
            buf,
            width,
            height,
            x,
            y,
            (x + w) as i32,
            i18n.t("blocking.gate.routed_title"),
            true,
            80,
            color_from_argb(ACCENT_BLUE),
        );
        y += 18.0;
        let parts: Vec<String> = ev
            .routed_views
            .iter()
            .map(|rv| {
                let name = lookup_blocking_sheet_name(&state.project, &rv.character_id);
                if let Some(ref sec) = rv.secondary_angle {
                    format!(
                        "{name}: {} {:.0}% + {sec} {:.0}%",
                        rv.primary_angle,
                        rv.primary_weight * 100.0,
                        rv.secondary_weight * 100.0
                    )
                } else {
                    format!("{name}: {} {:.0}%", rv.primary_angle, rv.primary_weight * 100.0)
                }
            })
            .collect();
        let joined = parts.join(" | ");
        let rh = controls.text_wrapped(
            fs,
            swash,
            buf,
            width,
            height,
            x,
            y,
            w,
            gate_limit,
            &joined,
            false,
            76,
            color_from_argb(TEXT_PRIMARY),
        );
        y += rh + 4.0;
    }

    if !ev.prompt_spatial_hint.is_empty() && y + 24.0 <= gate_limit {
        let hint = format!("{}: {}", i18n.t("blocking.gate.hint_label"), ev.prompt_spatial_hint);
        controls.text_wrapped(
            fs,
            swash,
            buf,
            width,
            height,
            x,
            y,
            w,
            gate_limit,
            &hint,
            false,
            74,
            color_from_argb(TEXT_MUTED),
        );
    }

    // 3. Blender 5.2 / 4.x Precision Bridge Section
    if show_blender {
        paint_blender_bridge_panel(
            state,
            controls,
            fs,
            swash,
            buf,
            width,
            height,
            x,
            blender_top,
            w,
            bounds[3],
        );
    }
}

#[allow(clippy::too_many_arguments)]
fn paint_blender_bridge_panel(
    state: &WorkbenchState,
    controls: &mut Controls,
    fs: &mut FontSystem,
    swash: &mut SwashCache,
    buf: &mut [u32],
    width: usize,
    height: usize,
    x: f32,
    top: f32,
    w: f32,
    bottom: f32,
) {
    let i18n = &state.i18n;
    let h = (bottom - top - 6.0).max(0.0);
    if h < 120.0 {
        return;
    }
    rect(buf, width, height, x as i32, top as i32, w as i32, h as i32, SURFACE_ALT);
    rect_border(buf, width, height, x as i32, top as i32, w as i32, h as i32, 1, BORDER);

    let ix = x + 10.0;
    let iw = (w - 20.0).max(120.0);
    let mut y = top + 8.0;

    controls.text_styled(
        fs,
        swash,
        buf,
        width,
        height,
        ix,
        y,
        (ix + iw - 110.0) as i32,
        i18n.t("blocking.blender.title"),
        true,
        84,
        color_from_argb(TEXT_PRIMARY),
    );
    let binfo = &state.blocking_ui.blender_info;
    let (ver_lbl, ver_bg, ver_ink) = if binfo.found {
        let v = binfo.version.as_deref().unwrap_or("Blender");
        (
            i18n.tf("blocking.blender.found", &[("ver", v)]),
            STATUS_PASS,
            0xFF0A_0D12,
        )
    } else {
        (
            i18n.t("blocking.blender.not_found").to_string(),
            STATUS_LOOK,
            0xFF0A_0D12,
        )
    };
    let vw = (controls.width(fs, &ver_lbl) + 16.0).min(130.0);
    controls.pill(
        fs,
        swash,
        buf,
        width,
        height,
        ix + iw - vw,
        y - 1.0,
        &ver_lbl,
        ver_bg,
        color_from_argb(ver_ink),
    );
    y += 24.0;

    controls.text_styled(
        fs,
        swash,
        buf,
        width,
        height,
        ix,
        y,
        (ix + iw) as i32,
        i18n.t("blocking.blender.bin_path"),
        false,
        74,
        color_from_argb(TEXT_MUTED),
    );
    y += 16.0;
    let save_w = 78.0;
    let input_w = (iw - save_w - 6.0).max(80.0);
    let editing = state.focused_text_input == Some(TextInputTarget::BlenderBinPath);
    let input_box: Rect = [ix, y, ix + input_w, y + 25.0];
    rect(
        buf,
        width,
        height,
        input_box[0] as i32,
        input_box[1] as i32,
        input_w as i32,
        25,
        if editing { 0xFF13_2034 } else { 0xFF10_151E },
    );
    rect_border(
        buf,
        width,
        height,
        input_box[0] as i32,
        input_box[1] as i32,
        input_w as i32,
        25,
        1,
        if editing { ACCENT_AMBER } else { BORDER },
    );
    let found_override = (!editing && state.blocking_ui.blender_bin_input.is_empty())
        .then(|| binfo.path.as_deref())
        .flatten();
    let (bin_cur, bin_sel) = state.text_cursor_for_paint(
        TextInputTarget::BlenderBinPath,
        &state.blocking_ui.blender_bin_input,
    );
    controls.paint_editable_text(
        fs,
        swash,
        buf,
        width,
        height,
        TextFieldPaint {
            target: TextInputTarget::BlenderBinPath,
            box_rect: input_box,
            pad_x: 6.0,
            pad_y: 4.0,
            raw_text: &state.blocking_ui.blender_bin_input,
            unfocused_override: found_override,
            placeholder: i18n.t("blocking.blender.path_placeholder"),
            focused_prefix: None,
            focused: editing,
            cursor_byte: bin_cur,
            affinity_before: state.text_cursor.affinity_before,
            selection: bin_sel,
            ime_preedit: state.ime_preedit.as_deref(),
            bold: false,
            size_pct: 76,
            multiline: false,
            text_ink: color_from_argb(if editing { ACCENT_AMBER } else { TEXT_PRIMARY }),
            placeholder_ink: color_from_argb(TEXT_MUTED),
            caret_color: ACCENT_AMBER,
            selection_bg: 0xFF26_4F78,
            register_hit: true,
        },
    );
    controls.button(
        fs,
        swash,
        buf,
        width,
        height,
        [ix + input_w + 6.0, y, ix + iw, y + 25.0],
        i18n.t("blocking.blender.save_path"),
        SURFACE_ALT,
        color_from_argb(TEXT_PRIMARY),
        Action::SaveBlenderBinPath,
    );
    y += 32.0;

    if y + 26.0 <= bottom - 8.0 {
        controls.button(
            fs,
            swash,
            buf,
            width,
            height,
            [ix, y, ix + iw, y + 26.0],
            i18n.t("blocking.blender.render"),
            ACCENT_PURPLE,
            color_from_argb(TEXT_PRIMARY),
            Action::RenderBlenderPasses,
        );
        y += 30.0;
    }
    let half_w = (iw - 6.0) * 0.5;
    if y + 24.0 <= bottom - 8.0 {
        controls.button(
            fs,
            swash,
            buf,
            width,
            height,
            [ix, y, ix + half_w, y + 24.0],
            i18n.t("blocking.blender.open"),
            ACCENT_BLUE,
            color_from_argb(TEXT_PRIMARY),
            Action::OpenInBlender,
        );
        controls.button(
            fs,
            swash,
            buf,
            width,
            height,
            [ix + half_w + 6.0, y, ix + iw, y + 24.0],
            i18n.t("blocking.blender.reimport"),
            0xFF23_2E42,
            color_from_argb(TEXT_PRIMARY),
            Action::ReimportBlenderPasses,
        );
        y += 30.0;
    }

    let passes = state
        .current_shot()
        .and_then(|s| s.blocking.as_ref())
        .map(|b| &b.passes);
    let col_w = ((iw - 12.0) / 3.0).max(58.0);
    let pass_items: [(&str, bool); 3] = [
        (
            i18n.t("blocking.blender.viewport"),
            passes.and_then(|p| p.viewport_png.as_ref()).is_some(),
        ),
        (
            i18n.t("blocking.blender.depth"),
            passes.and_then(|p| p.depth_png.as_ref()).is_some(),
        ),
        (
            i18n.t("blocking.blender.pose"),
            passes.and_then(|p| p.pose_png.as_ref()).is_some(),
        ),
    ];
    for (idx, (lbl, ready)) in pass_items.into_iter().enumerate() {
        let px = ix + (idx as f32) * (col_w + 6.0);
        let box_h = 38.0;
        if y + box_h > bottom - 8.0 {
            break;
        }
        rect(
            buf,
            width,
            height,
            px as i32,
            y as i32,
            col_w as i32,
            box_h as i32,
            if ready { 0xFF15_2A22 } else { 0xFF12_1722 },
        );
        rect_border(
            buf,
            width,
            height,
            px as i32,
            y as i32,
            col_w as i32,
            box_h as i32,
            1,
            if ready { STATUS_PASS } else { BORDER },
        );
        controls.text_styled(
            fs,
            swash,
            buf,
            width,
            height,
            px + 6.0,
            y + 4.0,
            (px + col_w - 4.0) as i32,
            lbl,
            true,
            74,
            color_from_argb(TEXT_PRIMARY),
        );
        let st_lbl = if ready {
            i18n.t("blocking.blender.pass_ready")
        } else {
            i18n.t("blocking.blender.pass_missing")
        };
        controls.text_styled(
            fs,
            swash,
            buf,
            width,
            height,
            px + 6.0,
            y + 20.0,
            (px + col_w - 4.0) as i32,
            st_lbl,
            false,
            72,
            color_from_argb(if ready { STATUS_PASS } else { TEXT_MUTED }),
        );
    }
    if passes.and_then(|p| p.blend_file.as_ref()).is_some() && y + 54.0 <= bottom - 6.0 {
        controls.text_styled(
            fs,
            swash,
            buf,
            width,
            height,
            ix,
            y + 42.0,
            (ix + iw) as i32,
            i18n.t("blocking.blender.blend_ready"),
            true,
            74,
            color_from_argb(STATUS_PASS),
        );
    }
}
