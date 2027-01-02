//! V8/V10 Always-Visible Remarks Dock Bar (36px directly above footer on every tab) with
//! compact `Lico:` target session input; re-exports the V14 Bulletin Board Drawer Overlay
//! from `paint_remarks_board.rs`.

pub(crate) use crate::paint_lico_picker::paint_lico_session_picker_overlay;
pub(crate) use crate::paint_remarks_board::paint_remarks_drawer_overlay;
use crate::state::WorkbenchState;
use cosmic_text::{FontSystem, SwashCache};
use vcue_gui_primitives::{
    controls::{Action, Controls, Rect, TextFieldPaint, TextInputTarget},
    pixels::{color_from_argb, rect, rect_border},
    ACCENT_AMBER, ACCENT_BLUE, ACCENT_PURPLE, BORDER, STATUS_PASS, SURFACE, SURFACE_ALT,
    TEXT_MUTED, TEXT_PRIMARY,
};
use vcue_model::{
    count_remark_board_statuses_for_project, remark_is_current, remark_version_state, RemarkAbout,
};

pub(crate) const REMARKS_BAR_HEIGHT: f32 = 36.0;

/// Paint the compact 36px always-visible Remarks dock bar directly above the bottom footer.
#[allow(clippy::too_many_arguments)]
pub(crate) fn paint_remarks_bar(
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
    let (x0, y0, w, h) = (
        bounds[0] as i32,
        bounds[1] as i32,
        (bounds[2] - bounds[0]) as i32,
        (bounds[3] - bounds[1]) as i32,
    );
    rect(buf, width, height, x0, y0, w, h, SURFACE);
    rect_border(buf, width, height, x0, y0, w, h, 1, BORDER);

    let ctx_tag = state.format_current_remark_context_tag();
    let tag_w = (controls.width(fs, &ctx_tag) + 18.0).clamp(110.0, 220.0);
    let tag_rect: Rect = [
        bounds[0] + 6.0,
        bounds[1] + 6.0,
        bounds[0] + 6.0 + tag_w,
        bounds[3] - 6.0,
    ];
    rect(
        buf,
        width,
        height,
        tag_rect[0] as i32,
        tag_rect[1] as i32,
        (tag_rect[2] - tag_rect[0]) as i32,
        (tag_rect[3] - tag_rect[1]) as i32,
        0xFF1A_2638,
    );
    rect_border(
        buf,
        width,
        height,
        tag_rect[0] as i32,
        tag_rect[1] as i32,
        (tag_rect[2] - tag_rect[0]) as i32,
        (tag_rect[3] - tag_rect[1]) as i32,
        1,
        ACCENT_BLUE,
    );
    controls.text_styled(
        fs,
        swash,
        buf,
        width,
        height,
        tag_rect[0] + 7.0,
        tag_rect[1] + 4.0,
        (tag_rect[2] - 4.0) as i32,
        &ctx_tag,
        true,
        78,
        color_from_argb(ACCENT_BLUE),
    );

    let counts = count_remark_board_statuses_for_project(&state.project, &state.remarks.items);
    let total_count = counts.all;
    let replied_count = state
        .remarks
        .items
        .iter()
        .filter(|r| remark_is_current(&state.project, r) && r.reply.is_some())
        .count();
    let cnt_s = total_count.to_string();
    let rep_s = replied_count.to_string();
    let drawer_lbl = if replied_count > 0 {
        i18n.tf(
            "remarks.drawer_btn_replied",
            &[("count", &cnt_s), ("replied", &rep_s)],
        )
    } else {
        i18n.tf("remarks.drawer_btn", &[("count", &cnt_s)])
    };
    let about_lbl = i18n.t(state.remarks.selected_about.i18n_key());
    let about_w = (controls.width(fs, about_lbl) + 16.0).ceil().max(58.0);
    let about_rect: Rect = [
        tag_rect[2] + 6.0,
        bounds[1] + 6.0,
        tag_rect[2] + 6.0 + about_w,
        bounds[3] - 6.0,
    ];
    let about_bg = match state.remarks.selected_about {
        RemarkAbout::Video => 0xFF1F_2C42,
        RemarkAbout::Voice => 0xFF3A_2D12,
        RemarkAbout::Music => 0xFF2B_1F42,
    };
    let about_fg = match state.remarks.selected_about {
        RemarkAbout::Video => ACCENT_BLUE,
        RemarkAbout::Voice => ACCENT_AMBER,
        RemarkAbout::Music => ACCENT_PURPLE,
    };
    controls.button(
        fs,
        swash,
        buf,
        width,
        height,
        about_rect,
        about_lbl,
        about_bg,
        color_from_argb(about_fg),
        Action::CycleRemarkAbout,
    );
    let send_lbl = i18n.t("remarks.send");
    let drawer_w = (controls.width(fs, &drawer_lbl) + 18.0).ceil().max(114.0);
    let send_w = (controls.width(fs, send_lbl) + 18.0).ceil().max(96.0);
    let drawer_x = bounds[2] - drawer_w - 6.0;
    let send_x = drawer_x - send_w - 6.0;

    let lico_focused = state.focused_text_input == Some(TextInputTarget::LicoSessionInput);
    let allow_manual = state.lico_manual_input_allowed();
    let aux_w = if lico_focused || allow_manual { 22.0 } else { 0.0 };
    let aux_gap = if aux_w > 0.0 { 2.0 } else { 0.0 };
    let lico_box_w = if bounds[2] - bounds[0] >= 1000.0 {
        176.0
    } else {
        118.0
    };
    let lico_cluster_x1 = send_x - 6.0;
    let lico_box_x1 = lico_cluster_x1 - aux_w - aux_gap;
    let lico_box_x0 = (lico_box_x1 - lico_box_w).max(tag_rect[2] + 90.0);
    let lico_rect: Rect = [lico_box_x0, bounds[1] + 5.0, lico_box_x1, bounds[3] - 5.0];

    if lico_focused {
        rect(
            buf,
            width,
            height,
            lico_rect[0] as i32,
            lico_rect[1] as i32,
            (lico_rect[2] - lico_rect[0]) as i32,
            (lico_rect[3] - lico_rect[1]) as i32,
            0xFF13_2034,
        );
        rect_border(
            buf,
            width,
            height,
            lico_rect[0] as i32,
            lico_rect[1] as i32,
            (lico_rect[2] - lico_rect[0]) as i32,
            (lico_rect[3] - lico_rect[1]) as i32,
            1,
            ACCENT_AMBER,
        );
        let (lico_cur, lico_sel) = state.text_cursor_for_paint(
            TextInputTarget::LicoSessionInput,
            &state.remarks.lico_session_input,
        );
        controls.paint_editable_text(
            fs,
            swash,
            buf,
            width,
            height,
            TextFieldPaint {
                target: TextInputTarget::LicoSessionInput,
                box_rect: lico_rect,
                pad_x: 6.0,
                pad_y: 5.0,
                raw_text: &state.remarks.lico_session_input,
                unfocused_override: None,
                placeholder: i18n.t("remarks.lico_session_placeholder"),
                focused_prefix: None,
                focused: true,
                cursor_byte: lico_cur,
                affinity_before: state.text_cursor.affinity_before,
                selection: lico_sel,
                ime_preedit: state.ime_preedit.as_deref(),
                bold: true,
                size_pct: 76,
                multiline: false,
                text_ink: color_from_argb(ACCENT_AMBER),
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
            [lico_box_x1 + aux_gap, bounds[1] + 5.0, lico_cluster_x1, bounds[3] - 5.0],
            if state.remarks.show_lico_picker { "^" } else { "v" },
            SURFACE_ALT,
            color_from_argb(TEXT_PRIMARY),
            Action::ToggleLicoSessionPicker,
        );
    } else {
        let picker_open = state.remarks.show_lico_picker;
        let chevron = if picker_open { "^" } else { "v" };
        let chip_label = match state.remarks.lico_session.as_deref() {
            Some(sess) if !sess.trim().is_empty() => {
                let friendly = state
                    .remarks
                    .lico_sessions_catalog
                    .as_ref()
                    .and_then(|cat| cat.entries.iter().find(|e| e.id == sess))
                    .map(|e| e.display_label(true));
                match friendly {
                    Some(lbl) => format!("Lico: {lbl} [u] {chevron}"),
                    None => format!("Lico: {sess} [u] {chevron}"),
                }
            }
            _ => format!("{} {chevron}", i18n.t("remarks.lico_picker.select_btn")),
        };
        rect(
            buf,
            width,
            height,
            lico_rect[0] as i32,
            lico_rect[1] as i32,
            (lico_rect[2] - lico_rect[0]) as i32,
            (lico_rect[3] - lico_rect[1]) as i32,
            if picker_open { 0xFF1A_2638 } else { 0xFF10_151E },
        );
        rect_border(
            buf,
            width,
            height,
            lico_rect[0] as i32,
            lico_rect[1] as i32,
            (lico_rect[2] - lico_rect[0]) as i32,
            (lico_rect[3] - lico_rect[1]) as i32,
            1,
            if picker_open {
                ACCENT_AMBER
            } else if state.remarks.lico_session_error {
                0xFFEF_4444
            } else if state.remarks.lico_session.is_some() {
                STATUS_PASS
            } else {
                BORDER
            },
        );
        controls.text_styled(
            fs,
            swash,
            buf,
            width,
            height,
            lico_rect[0] + 6.0,
            lico_rect[1] + 5.0,
            (lico_rect[2] - 4.0) as i32,
            &chip_label,
            picker_open || state.remarks.lico_session.is_some(),
            76,
            color_from_argb(if picker_open {
                ACCENT_AMBER
            } else if state.remarks.lico_session.is_some() {
                STATUS_PASS
            } else {
                TEXT_MUTED
            }),
        );
        controls.target(lico_rect, Action::ToggleLicoSessionPicker);
        if allow_manual {
            controls.button(
                fs,
                swash,
                buf,
                width,
                height,
                [lico_box_x1 + aux_gap, bounds[1] + 5.0, lico_cluster_x1, bounds[3] - 5.0],
                "@",
                SURFACE_ALT,
                color_from_argb(TEXT_MUTED),
                Action::FocusTextInput(TextInputTarget::LicoSessionInput),
            );
        }
    }

    let input_x0 = about_rect[2] + 6.0;
    let input_x1 = (lico_box_x0 - 8.0).max(input_x0 + 80.0);
    let input_rect: Rect = [input_x0, bounds[1] + 5.0, input_x1, bounds[3] - 5.0];
    let focused = state.focused_text_input == Some(TextInputTarget::RemarkInput);
    rect(
        buf,
        width,
        height,
        input_rect[0] as i32,
        input_rect[1] as i32,
        (input_rect[2] - input_rect[0]) as i32,
        (input_rect[3] - input_rect[1]) as i32,
        if focused { 0xFF13_2034 } else { 0xFF10_151E },
    );
    rect_border(
        buf,
        width,
        height,
        input_rect[0] as i32,
        input_rect[1] as i32,
        (input_rect[2] - input_rect[0]) as i32,
        (input_rect[3] - input_rect[1]) as i32,
        1,
        if focused { ACCENT_AMBER } else { BORDER },
    );
    let tab_badge = i18n.t("remarks.tab_hint");
    let tab_badge_w = if !focused {
        (controls.width(fs, tab_badge) * 0.74 + 10.0).ceil().max(38.0)
    } else {
        0.0
    };
    let text_box_rect: Rect = if !focused && input_rect[2] - input_rect[0] > tab_badge_w + 90.0 {
        [input_rect[0], input_rect[1], input_rect[2] - tab_badge_w - 6.0, input_rect[3]]
    } else {
        input_rect
    };
    let (rem_cur, rem_sel) =
        state.text_cursor_for_paint(TextInputTarget::RemarkInput, &state.remarks.input_text);
    let has_newline = state.remarks.input_text.contains('\n');
    let avail_text_w = (text_box_rect[2] - text_box_rect[0] - 16.0).max(40.0);
    let flat_preview = has_newline.then(|| state.remarks.input_text.replace('\n', " / "));
    if has_newline && focused {
        controls.text_styled(
            fs,
            swash,
            buf,
            width,
            height,
            text_box_rect[0] + 8.0,
            text_box_rect[1] + 5.0,
            (text_box_rect[2] - 6.0) as i32,
            flat_preview.as_deref().unwrap_or(""),
            true,
            82,
            color_from_argb(ACCENT_AMBER),
        );
        controls.target(input_rect, Action::FocusTextInput(TextInputTarget::RemarkInput));
    } else {
        controls.paint_editable_text(
            fs,
            swash,
            buf,
            width,
            height,
            TextFieldPaint {
                target: TextInputTarget::RemarkInput,
                box_rect: text_box_rect,
                pad_x: 8.0,
                pad_y: 5.0,
                raw_text: &state.remarks.input_text,
                unfocused_override: flat_preview.as_deref(),
                placeholder: i18n.t("remarks.placeholder"),
                focused_prefix: None,
                focused,
                cursor_byte: rem_cur,
                affinity_before: state.text_cursor.affinity_before,
                selection: rem_sel,
                ime_preedit: state.ime_preedit.as_deref(),
                bold: focused,
                size_pct: 82,
                multiline: false,
                text_ink: color_from_argb(if focused { ACCENT_AMBER } else { TEXT_PRIMARY }),
                placeholder_ink: color_from_argb(TEXT_MUTED),
                caret_color: ACCENT_AMBER,
                selection_bg: 0xFF26_4F78,
                register_hit: true,
            },
        );
    }
    if !focused && input_rect[2] - input_rect[0] > tab_badge_w + 90.0 {
        let bx0 = input_rect[2] - tab_badge_w - 4.0;
        let by0 = input_rect[1] + 4.0;
        let bh = (input_rect[3] - input_rect[1] - 8.0).max(16.0);
        rect(buf, width, height, bx0 as i32, by0 as i32, tab_badge_w as i32, bh as i32, 0xFF2D_2212);
        rect_border(buf, width, height, bx0 as i32, by0 as i32, tab_badge_w as i32, bh as i32, 1, ACCENT_AMBER);
        controls.text_styled(
            fs,
            swash,
            buf,
            width,
            height,
            bx0 + 5.0,
            by0 + 2.0,
            (bx0 + tab_badge_w - 2.0) as i32,
            tab_badge,
            true,
            72,
            color_from_argb(ACCENT_AMBER),
        );
        controls.target(input_rect, Action::FocusTextInput(TextInputTarget::RemarkInput));
    }
    if focused
        && !state.remarks.show_drawer
        && (has_newline || controls.width(fs, &state.remarks.input_text) > avail_text_w)
    {
        let pop_h = 84.0_f32.min((bounds[1] - 64.0).max(48.0));
        let pop_rect: Rect = [
            input_rect[0],
            (bounds[1] - pop_h - 4.0).max(56.0),
            input_rect[2],
            bounds[1] - 4.0,
        ];
        rect(
            buf,
            width,
            height,
            pop_rect[0] as i32,
            pop_rect[1] as i32,
            (pop_rect[2] - pop_rect[0]) as i32,
            (pop_rect[3] - pop_rect[1]) as i32,
            0xFF13_2034,
        );
        rect_border(
            buf,
            width,
            height,
            pop_rect[0] as i32,
            pop_rect[1] as i32,
            (pop_rect[2] - pop_rect[0]) as i32,
            (pop_rect[3] - pop_rect[1]) as i32,
            1,
            ACCENT_AMBER,
        );
        let pop_w = (pop_rect[2] - pop_rect[0] - 16.0).max(16.0);
        state.text_cursor.last_multiline_metrics.set(Some(
            crate::state_types::TextMultilineMetrics {
                target: TextInputTarget::RemarkInput,
                max_w: pop_w,
                bold: false,
                size_pct: 82,
                scale: controls.scale,
                font_px: controls.font_px,
            },
        ));
        controls.paint_editable_text(
            fs,
            swash,
            buf,
            width,
            height,
            TextFieldPaint {
                target: TextInputTarget::RemarkInput,
                box_rect: pop_rect,
                pad_x: 8.0,
                pad_y: 6.0,
                raw_text: &state.remarks.input_text,
                unfocused_override: None,
                placeholder: i18n.t("remarks.placeholder"),
                focused_prefix: None,
                focused: true,
                cursor_byte: rem_cur,
                affinity_before: state.text_cursor.affinity_before,
                selection: rem_sel,
                ime_preedit: state.ime_preedit.as_deref(),
                bold: false,
                size_pct: 82,
                multiline: true,
                text_ink: color_from_argb(ACCENT_AMBER),
                placeholder_ink: color_from_argb(TEXT_MUTED),
                caret_color: ACCENT_AMBER,
                selection_bg: 0xFF26_4F78,
                register_hit: true,
            },
        );
    } else if focused {
        state.text_cursor.last_multiline_metrics.set(None);
    }

    controls.button(
        fs,
        swash,
        buf,
        width,
        height,
        [send_x, bounds[1] + 5.0, send_x + send_w, bounds[3] - 5.0],
        send_lbl,
        ACCENT_BLUE,
        color_from_argb(TEXT_PRIMARY),
        Action::SubmitRemark,
    );
    controls.button(
        fs,
        swash,
        buf,
        width,
        height,
        [drawer_x, bounds[1] + 5.0, drawer_x + drawer_w, bounds[3] - 5.0],
        &drawer_lbl,
        if state.remarks.show_drawer {
            ACCENT_BLUE
        } else if replied_count > 0 {
            0xFF17_382A
        } else {
            SURFACE_ALT
        },
        color_from_argb(if replied_count > 0 && !state.remarks.show_drawer {
            STATUS_PASS
        } else {
            TEXT_PRIMARY
        }),
        Action::ToggleRemarksDrawer,
    );
}

/// Paint a compact collapsed one-line badge (`이전 버전 의견 N개`) for the active shot in
/// `0. Watch` when prior-version remarks exist on that shot (V16 #2).
#[allow(clippy::too_many_arguments)]
pub(crate) fn paint_v0_shot_prior_pill(
    state: &WorkbenchState,
    controls: &mut Controls,
    fs: &mut FontSystem,
    swash: &mut SwashCache,
    buf: &mut [u32],
    width: usize,
    height: usize,
    right_edge: f32,
    y0: f32,
) -> f32 {
    let Some(sid) = state.current_shot().map(|s| s.id.as_str()) else {
        return 0.0;
    };
    let prior_cnt = state
        .remarks
        .items
        .iter()
        .filter(|r| {
            r.context.shot_id.as_deref() == Some(sid)
                && remark_version_state(&state.project, r).is_prior()
        })
        .count();
    if prior_cnt == 0 {
        return 0.0;
    }
    let cnt_s = prior_cnt.to_string();
    let lbl = state
        .i18n
        .tf("remarks.prior.shot_collapsed", &[("count", &cnt_s)]);
    let bw = (controls.width(fs, &lbl) + 18.0).clamp(112.0, 210.0);
    let rx0 = (right_edge - bw).max(8.0);
    controls.button(
        fs,
        swash,
        buf,
        width,
        height,
        [rx0, y0, right_edge, y0 + 22.0],
        &lbl,
        0xFF2B_2314,
        color_from_argb(ACCENT_AMBER),
        Action::OpenShotPriorRemarks,
    );
    bw + 8.0
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn paint_board_pagination(
    state: &WorkbenchState,
    page: usize,
    total_pages: usize,
    total_filtered: usize,
    controls: &mut Controls,
    fs: &mut FontSystem,
    swash: &mut SwashCache,
    buf: &mut [u32],
    width: usize,
    height: usize,
    x: f32,
    footer_y: f32,
    w: f32,
) {
    let i18n = &state.i18n;
    let mut px = x;
    controls.button(
        fs,
        swash,
        buf,
        width,
        height,
        [px, footer_y, px + 76.0, footer_y + 22.0],
        i18n.t("remarks.prev"),
        SURFACE_ALT,
        color_from_argb(if page > 0 { TEXT_PRIMARY } else { TEXT_MUTED }),
        Action::SetRemarksBoardPage(page.saturating_sub(1)),
    );
    px += 82.0;

    let max_btns = total_pages.min(10);
    let win_start = page.saturating_sub(4).min(total_pages.saturating_sub(max_btns));
    for p in win_start..(win_start + max_btns) {
        let lbl = (p + 1).to_string();
        let active = p == page;
        controls.button(
            fs,
            swash,
            buf,
            width,
            height,
            [px, footer_y, px + 28.0, footer_y + 22.0],
            &lbl,
            if active { ACCENT_BLUE } else { SURFACE_ALT },
            color_from_argb(TEXT_PRIMARY),
            Action::SetRemarksBoardPage(p),
        );
        px += 32.0;
    }

    controls.button(
        fs,
        swash,
        buf,
        width,
        height,
        [px + 4.0, footer_y, px + 80.0, footer_y + 22.0],
        i18n.t("remarks.next"),
        SURFACE_ALT,
        color_from_argb(if page + 1 < total_pages {
            TEXT_PRIMARY
        } else {
            TEXT_MUTED
        }),
        Action::SetRemarksBoardPage((page + 1).min(total_pages - 1)),
    );
    px += 90.0;

    let p_s = (page + 1).to_string();
    let t_s = total_pages.to_string();
    let page_txt = format!(
        "{} ({total_filtered})",
        i18n.tf("remarks.board.page_fmt", &[("page", &p_s), ("total", &t_s)])
    );
    controls.text_styled(
        fs,
        swash,
        buf,
        width,
        height,
        px,
        footer_y + 3.0,
        (x + w) as i32,
        &page_txt,
        false,
        78,
        color_from_argb(TEXT_MUTED),
    );
}

fn parse_rfc3339_utc_unix(iso: &str) -> Option<i64> {
    let b = iso.trim().as_bytes();
    if b.len() < 19 || b[4] != b'-' || b[7] != b'-' || b[10] != b'T' || b[13] != b':' || b[16] != b':' {
        return None;
    }
    let s = iso.trim();
    let y: i64 = s[0..4].parse().ok()?;
    let m: i64 = s[5..7].parse().ok()?;
    let d: i64 = s[8..10].parse().ok()?;
    let hh: i64 = s[11..13].parse().ok()?;
    let mm: i64 = s[14..16].parse().ok()?;
    let ss: i64 = s[17..19].parse().ok()?;
    let y_adj = y - if m <= 2 { 1 } else { 0 };
    let era = if y_adj >= 0 { y_adj } else { y_adj - 399 } / 400;
    let yoe = y_adj - era * 400;
    let mp = if m > 2 { m - 3 } else { m + 9 };
    let doy = (153 * mp + 2) / 5 + d - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    let days = era * 146_097 + doe - 719_468;
    Some(days * 86_400 + hh * 3600 + mm * 60 + ss)
}

#[cfg(unix)]
pub(crate) fn unix_to_local_ymdhm(unix_secs: i64) -> Option<(i32, u32, u32, u32, u32)> {
    #[repr(C)]
    struct Tm {
        tm_sec: i32,
        tm_min: i32,
        tm_hour: i32,
        tm_mday: i32,
        tm_mon: i32,
        tm_year: i32,
        tm_wday: i32,
        tm_yday: i32,
        tm_isdst: i32,
        tm_gmtoff: isize,
        tm_zone: *const i8,
    }
    extern "C" {
        fn localtime_r(timep: *const i64, result: *mut Tm) -> *mut Tm;
    }
    let mut out = Tm {
        tm_sec: 0,
        tm_min: 0,
        tm_hour: 0,
        tm_mday: 0,
        tm_mon: 0,
        tm_year: 0,
        tm_wday: 0,
        tm_yday: 0,
        tm_isdst: 0,
        tm_gmtoff: 0,
        tm_zone: std::ptr::null(),
    };
    let ptr = unsafe { localtime_r(&unix_secs, &mut out) };
    if ptr.is_null() {
        None
    } else {
        Some((
            out.tm_year + 1900,
            (out.tm_mon + 1).max(1) as u32,
            out.tm_mday.max(1) as u32,
            out.tm_hour.max(0) as u32,
            out.tm_min.max(0) as u32,
        ))
    }
}

#[cfg(not(unix))]
pub(crate) fn unix_to_local_ymdhm(_unix_secs: i64) -> Option<(i32, u32, u32, u32, u32)> {
    None
}

fn unix_to_local_mdhm(unix_secs: i64) -> Option<(u32, u32, u32, u32)> {
    unix_to_local_ymdhm(unix_secs).map(|(_, mo, da, hh, mm)| (mo, da, hh, mm))
}

/// Format an RFC3339 UTC timestamp in the user's local timezone as `MM-DD HH:MM` (V17 #7).
pub(crate) fn format_short_time(iso: &str) -> String {
    let trimmed = iso.trim();
    if trimmed.ends_with('Z') || trimmed.ends_with('z') {
        if let Some(secs) = parse_rfc3339_utc_unix(trimmed) {
            if let Some((mo, da, hh, mm)) = unix_to_local_mdhm(secs) {
                return format!("{mo:02}-{da:02} {hh:02}:{mm:02}");
            }
        }
    }
    if trimmed.len() >= 16 && trimmed.as_bytes().get(10) == Some(&b'T') {
        format!("{} {}", &trimmed[5..10], &trimmed[11..16])
    } else {
        trimmed.chars().take(16).collect()
    }
}
