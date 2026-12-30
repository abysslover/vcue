//! Popup overlay for selecting a configured video-related Lico session directly above the
//! bottom Remarks dock bar, with explicit manual-input fallback.

use crate::state::WorkbenchState;
use cosmic_text::{FontSystem, SwashCache};
use vcue_core::LicoSessionOption;
use vcue_gui_primitives::{
    controls::{Action, Controls, Rect},
    pixels::{color_from_argb, rect, rect_border},
    ACCENT_AMBER, ACCENT_BLUE, BORDER, STATUS_PASS, SURFACE, SURFACE_ALT, TEXT_MUTED,
    TEXT_PRIMARY,
};

fn localized_source_badge<'a>(state: &'a WorkbenchState, source_label: &str) -> &'a str {
    let i18n = &state.i18n;
    match source_label {
        "project" => i18n.t("remarks.lico_picker.source_project"),
        "global" => i18n.t("remarks.lico_picker.source_global"),
        "project+global" => i18n.t("remarks.lico_picker.source_merged"),
        _ => i18n.t("remarks.lico_picker.source_none"),
    }
}

fn session_state_badge<'a>(
    state: &'a WorkbenchState,
    opt: &'a LicoSessionOption,
) -> (&'a str, u32, u32) {
    let i18n = &state.i18n;
    let raw = opt
        .state
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty());
    if opt.busy || raw.is_some_and(|s| s.eq_ignore_ascii_case("busy")) {
        return (
            i18n.t("remarks.lico_picker.state_busy"),
            0xFF3F_2D12,
            ACCENT_AMBER,
        );
    }
    if let Some(s) = raw {
        let low = s.to_ascii_lowercase();
        if matches!(low.as_str(), "disconnected" | "stopped" | "closed" | "dead") {
            return (
                i18n.t("remarks.lico_picker.state_disconnected"),
                0xFF3D_1B22,
                0xFFF8_7171,
            );
        }
        if matches!(low.as_str(), "idle" | "running" | "active") {
            return (
                i18n.t("remarks.lico_picker.state_idle"),
                0xFF15_3428,
                STATUS_PASS,
            );
        }
        return (s, SURFACE_ALT, TEXT_MUTED);
    }
    (
        i18n.t("remarks.lico_picker.state_idle"),
        0xFF15_3428,
        STATUS_PASS,
    )
}

fn is_duplicate_name(entries: &[LicoSessionOption], opt: &LicoSessionOption) -> bool {
    let name = opt.name.trim();
    if name.is_empty() {
        return false;
    }
    entries
        .iter()
        .filter(|other| other.name.trim().eq_ignore_ascii_case(name))
        .count()
        > 1
}

/// Render the bounded Lico video-session selector popup cleanly above `remarks_bar_y0` so it
/// never clips off-screen at `1280x720` or `700x460`.
#[allow(clippy::too_many_arguments)]
pub(crate) fn paint_lico_session_picker_overlay(
    state: &WorkbenchState,
    controls: &mut Controls,
    fs: &mut FontSystem,
    swash: &mut SwashCache,
    buf: &mut [u32],
    width: usize,
    height: usize,
    remarks_bar_y0: f32,
) {
    let i18n = &state.i18n;
    let wf = width as f32;
    let pop_w = 376.0_f32.min(wf - 24.0).max(260.0);
    let max_x1 = (wf - 12.0).max(12.0 + pop_w);
    let x1 = (wf - 110.0).clamp(12.0 + pop_w, max_x1);
    let x0 = (x1 - pop_w).max(12.0);

    let y1 = (remarks_bar_y0 - 6.0).max(180.0);
    let top_min = 56.0_f32.min((y1 - 160.0).max(8.0));
    let avail_h = (y1 - top_min).max(160.0);
    let pop_h = 310.0_f32.min(avail_h);
    let y0 = (y1 - pop_h).max(top_min);

    let panel: Rect = [x0, y0, x1, y1];
    rect(
        buf,
        width,
        height,
        panel[0] as i32,
        panel[1] as i32,
        (panel[2] - panel[0]) as i32,
        (panel[3] - panel[1]) as i32,
        SURFACE,
    );
    rect_border(
        buf,
        width,
        height,
        panel[0] as i32,
        panel[1] as i32,
        (panel[2] - panel[0]) as i32,
        (panel[3] - panel[1]) as i32,
        1,
        ACCENT_BLUE,
    );

    // Header row: title + Refresh + Close
    let pad = 8.0;
    let hdr_y = y0 + 7.0;
    let close_lbl = i18n.t("remarks.lico_picker.close");
    let refresh_lbl = i18n.t("remarks.lico_picker.refresh");
    let close_w = (controls.width(fs, close_lbl) + 14.0).clamp(48.0, 74.0);
    let refresh_w = (controls.width(fs, refresh_lbl) + 14.0).clamp(62.0, 88.0);
    let close_x0 = x1 - pad - close_w;
    let refresh_x0 = close_x0 - 4.0 - refresh_w;

    controls.text_styled(
        fs,
        swash,
        buf,
        width,
        height,
        x0 + pad,
        hdr_y + 3.0,
        (refresh_x0 - 6.0) as i32,
        i18n.t("remarks.lico_picker.title"),
        true,
        88,
        color_from_argb(TEXT_PRIMARY),
    );
    controls.button(
        fs,
        swash,
        buf,
        width,
        height,
        [refresh_x0, hdr_y, refresh_x0 + refresh_w, hdr_y + 22.0],
        refresh_lbl,
        SURFACE_ALT,
        color_from_argb(TEXT_PRIMARY),
        Action::RefreshLicoSessions,
    );
    controls.button(
        fs,
        swash,
        buf,
        width,
        height,
        [close_x0, hdr_y, close_x0 + close_w, hdr_y + 22.0],
        close_lbl,
        SURFACE_ALT,
        color_from_argb(TEXT_MUTED),
        Action::CloseLicoSessionPicker,
    );

    // Source badge + optional warning/hint line
    let mut cur_y = hdr_y + 27.0;
    let catalog = state.remarks.lico_sessions_catalog.as_ref();
    let src_tag = catalog.map(|c| c.source_label.as_str()).unwrap_or("none");
    let src_lbl = localized_source_badge(state, src_tag);
    let badge_bg = if src_tag == "none" {
        0xFF2B_2314
    } else {
        0xFF1A_2638
    };
    let badge_fg = if src_tag == "none" {
        ACCENT_AMBER
    } else {
        ACCENT_BLUE
    };
    controls.pill(
        fs,
        swash,
        buf,
        width,
        height,
        x0 + pad,
        cur_y,
        src_lbl,
        badge_bg,
        color_from_argb(badge_fg),
    );
    cur_y += 24.0;

    let warn_text: Option<String> = catalog.and_then(|c| {
        if c.source_label == "none"
            && c.warning
                .as_deref()
                .is_some_and(|w| w.starts_with("No config file"))
        {
            Some(i18n.t("remarks.lico_picker.no_config_hint").to_string())
        } else {
            c.warning.clone()
        }
    });
    if let Some(ref warn) = warn_text {
        let short_warn: String = warn.chars().take(72).collect();
        controls.text_styled(
            fs,
            swash,
            buf,
            width,
            height,
            x0 + pad,
            cur_y,
            (x1 - pad) as i32,
            &short_warn,
            false,
            72,
            color_from_argb(ACCENT_AMBER),
        );
        cur_y += 17.0;
    }

    // Footer bar (Manual Input + optional scroll buttons)
    let footer_h = 26.0;
    let footer_y0 = y1 - pad - footer_h;
    let list_y0 = cur_y + 2.0;
    let list_y1 = (footer_y0 - 6.0).max(list_y0 + 34.0);

    let entries: &[LicoSessionOption] = catalog.map(|c| c.entries.as_slice()).unwrap_or(&[]);
    let row_h = 30.0;
    let row_gap = 4.0;
    let row_stride = row_h + row_gap;
    let visible_rows = (((list_y1 - list_y0) + row_gap) / row_stride)
        .floor()
        .max(1.0) as usize;
    let max_scroll = entries.len().saturating_sub(visible_rows);
    let scroll = state.remarks.lico_picker_scroll.min(max_scroll);

    if state.remarks.lico_sessions_loading && catalog.is_none() {
        controls.text_styled(
            fs,
            swash,
            buf,
            width,
            height,
            x0 + pad + 4.0,
            list_y0 + 10.0,
            (x1 - pad) as i32,
            i18n.t("remarks.lico_picker.loading"),
            false,
            82,
            color_from_argb(TEXT_MUTED),
        );
    } else if entries.is_empty() {
        controls.text_styled(
            fs,
            swash,
            buf,
            width,
            height,
            x0 + pad + 4.0,
            list_y0 + 10.0,
            (x1 - pad) as i32,
            i18n.t("remarks.lico_picker.empty"),
            false,
            82,
            color_from_argb(TEXT_MUTED),
        );
    } else {
        let active_sess = state.remarks.lico_session.as_deref();
        for (slot, opt) in entries.iter().skip(scroll).take(visible_rows).enumerate() {
            let ry0 = list_y0 + (slot as f32) * row_stride;
            let ry1 = ry0 + row_h;
            if ry1 > list_y1 + 1.0 {
                break;
            }
            let row_rect: Rect = [x0 + pad, ry0, x1 - pad, ry1];
            let dup = opt.ambiguous_name || is_duplicate_name(entries, opt);
            let select_val = if dup {
                opt.id.clone()
            } else {
                opt.preferred_select_value().to_string()
            };
            let is_active = active_sess.is_some_and(|a| {
                a == opt.id || (!dup && a.eq_ignore_ascii_case(opt.select_target()))
            });
            rect(
                buf,
                width,
                height,
                row_rect[0] as i32,
                row_rect[1] as i32,
                (row_rect[2] - row_rect[0]) as i32,
                (row_rect[3] - row_rect[1]) as i32,
                if is_active { 0xFF16_3328 } else { SURFACE_ALT },
            );
            rect_border(
                buf,
                width,
                height,
                row_rect[0] as i32,
                row_rect[1] as i32,
                (row_rect[2] - row_rect[0]) as i32,
                (row_rect[3] - row_rect[1]) as i32,
                1,
                if is_active { STATUS_PASS } else { BORDER },
            );

            // Right-side state badge + optional folder basename
            let (st_lbl, st_bg, st_fg) = session_state_badge(state, opt);
            let st_w = (controls.width(fs, st_lbl) * 0.85 + 14.0).clamp(44.0, 74.0);
            let st_x0 = row_rect[2] - 6.0 - st_w;
            rect(
                buf,
                width,
                height,
                st_x0 as i32,
                (ry0 + 5.0) as i32,
                st_w as i32,
                20,
                st_bg,
            );
            controls.text_styled(
                fs,
                swash,
                buf,
                width,
                height,
                st_x0 + 6.0,
                ry0 + 7.0,
                (row_rect[2] - 6.0) as i32,
                st_lbl,
                true,
                76,
                color_from_argb(st_fg),
            );

            let mut name_clip_x = st_x0 - 6.0;
            if let Some(base) = opt.folder_basename() {
                let short_dir: String = base.chars().take(18).collect();
                let dir_w = (controls.width(fs, &short_dir) * 0.78 + 8.0).clamp(36.0, 108.0);
                let dir_x0 = (st_x0 - 6.0 - dir_w).max(row_rect[0] + 120.0);
                if dir_x0 + 28.0 < st_x0 {
                    controls.text_styled(
                        fs,
                        swash,
                        buf,
                        width,
                        height,
                        dir_x0,
                        ry0 + 8.0,
                        (st_x0 - 6.0) as i32,
                        &short_dir,
                        false,
                        74,
                        color_from_argb(TEXT_MUTED),
                    );
                    name_clip_x = dir_x0 - 6.0;
                }
            }

            let disp_name = opt.display_label(dup);
            controls.text_styled(
                fs,
                swash,
                buf,
                width,
                height,
                row_rect[0] + 8.0,
                ry0 + 6.0,
                name_clip_x as i32,
                &disp_name,
                true,
                84,
                color_from_argb(if is_active { STATUS_PASS } else { TEXT_PRIMARY }),
            );

            controls.target(row_rect, Action::SelectLicoSessionOption(select_val));
        }
    }

    // Footer: Manual Input fallback button (left) + scroll buttons when overflowed (right)
    if state.lico_manual_input_allowed() {
        let manual_lbl = i18n.t("remarks.lico_picker.manual_input");
        let manual_w = (controls.width(fs, manual_lbl) + 18.0).clamp(84.0, 136.0);
        controls.button(
            fs,
            swash,
            buf,
            width,
            height,
            [x0 + pad, footer_y0, x0 + pad + manual_w, footer_y0 + footer_h],
            manual_lbl,
            0xFF1C_2B42,
            color_from_argb(TEXT_PRIMARY),
            Action::FocusLicoManualInput,
        );
    }

    if entries.len() > visible_rows {
        let down_lbl = i18n.t("remarks.lico_picker.scroll_down");
        let up_lbl = i18n.t("remarks.lico_picker.scroll_up");
        let btn_w = 50.0;
        let down_x0 = x1 - pad - btn_w;
        let up_x0 = down_x0 - 4.0 - btn_w;
        controls.button(
            fs,
            swash,
            buf,
            width,
            height,
            [up_x0, footer_y0, up_x0 + btn_w, footer_y0 + footer_h],
            up_lbl,
            SURFACE_ALT,
            color_from_argb(if scroll > 0 { TEXT_PRIMARY } else { TEXT_MUTED }),
            Action::ScrollLicoSessions(-1),
        );
        controls.button(
            fs,
            swash,
            buf,
            width,
            height,
            [down_x0, footer_y0, down_x0 + btn_w, footer_y0 + footer_h],
            down_lbl,
            SURFACE_ALT,
            color_from_argb(if scroll < max_scroll {
                TEXT_PRIMARY
            } else {
                TEXT_MUTED
            }),
            Action::ScrollLicoSessions(1),
        );
    }
}
