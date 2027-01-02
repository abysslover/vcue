//! Pure software renderer dispatcher, compact English-first/localized 5-tab header bar
//! with Language pack pill (`EN` / `한국어`), welcoming Start Screen dispatch, honest load-error
//! banner, bottom status bar, and Diagnostics drawer dispatch.

use crate::click_hints::sync_and_paint_click_hints;
use crate::paint_blocking::paint_blocking_tab;
use crate::paint_blocking_refs::paint_blocking_set_ref_lightbox_overlay;
use crate::paint_chapter::paint_chapter_tab;
use crate::paint_diag::paint_diagnostics_overlay;
use crate::paint_export::paint_export_tab;
use crate::paint_objects::paint_objects_tab;
use crate::paint_objects_panels::paint_object_lightbox_overlay;
use crate::paint_remarks::{
    paint_lico_session_picker_overlay, paint_remarks_bar, paint_remarks_drawer_overlay,
    REMARKS_BAR_HEIGHT,
};
use crate::paint_sheets::{paint_sheet_lightbox_overlay, paint_sheets_tab};
use crate::paint_shortcut_help::paint_shortcut_help_overlay;
use crate::paint_sound::paint_sound_tab;
use crate::paint_v0_main::paint_v0_main_tab;
use crate::paint_video::paint_video_tab;
use crate::paint_video_anchors::{paint_anchor_picker_overlay, paint_file_picker_overlay};
use crate::paint_video_expand::paint_expanded_video_mode;
use crate::paint_welcome::paint_welcome_screen;
use crate::state::{WorkbenchState, WorkbenchTab};
use cosmic_text::{FontSystem, SwashCache};
use vcue_gui_primitives::{
    controls::{Action, Controls, Rect},
    pixels::{color_from_argb, hline, rect, rect_border},
    theme, ACCENT_AMBER, ACCENT_BLUE, BORDER, STATUS_FAIL, SURFACE, SURFACE_ALT, TEXT_MUTED,
    TEXT_PRIMARY,
};

pub fn render_to_buffer(
    state: &WorkbenchState,
    controls: &mut Controls,
    fs: &mut FontSystem,
    swash: &mut SwashCache,
    buf: &mut [u32],
    width: usize,
    height: usize,
) {
    let resolved_mode = theme::resolve(state.theme_choice, Some(true));
    let _scope = theme::scoped(resolved_mode);

    buf.fill(theme::tone(BACKGROUND_COLOR));
    controls.begin(1.0, 14.0);
    state.v0.last_video_viewport_rect.set(None);
    state.v0.review_jump_visible.set(Some(false));
    state.v0.expanded_notice_rendered.set(false);

    if state.is_video_expanded() {
        paint_expanded_video_mode(state, controls, fs, swash, buf, width, height);
        if state.ux_keys.show_shortcut_help {
            paint_shortcut_help_overlay(state, controls, fs, swash, buf, width, height);
        }
        if state.ux_keys.hints.active {
            sync_and_paint_click_hints(state, controls, fs, swash, buf, width, height);
        }
        return;
    }

    let header_h = 52;
    let footer_h = 34;
    paint_header(state, controls, fs, swash, buf, width, height, header_h);

    let show_remarks_bar = state.project_loaded && !state.missing_project;
    let remarks_bar_y0 = (height.saturating_sub(footer_h)) as f32 - REMARKS_BAR_HEIGHT - 4.0;
    let mut content_top = (header_h + 12) as f32;
    let content_bottom = if show_remarks_bar {
        remarks_bar_y0 - 6.0
    } else {
        (height.saturating_sub(footer_h + 10)) as f32
    };
    let content_left = 14.0;
    let content_right = (width.saturating_sub(14)) as f32;

    if !state.load_errors.is_empty() {
        let banner_h = paint_load_errors_banner(
            state,
            controls,
            fs,
            swash,
            buf,
            width,
            height,
            [
                content_left,
                content_top,
                content_right,
                (content_bottom - 120.0).max(content_top + 52.0),
            ],
        );
        content_top += banner_h + 10.0;
    }

    if let Some(save_err) = state.disk_save_error().filter(|_| !state.is_demo) {
        let banner_h = paint_save_error_banner(
            state,
            save_err,
            controls,
            fs,
            swash,
            buf,
            width,
            height,
            [
                content_left,
                content_top,
                content_right,
                (content_bottom - 120.0).max(content_top + 64.0),
            ],
        );
        content_top += banner_h + 10.0;
    }

    let content_rect: Rect = [content_left, content_top, content_right, content_bottom];

    if state.v0.startup_loading && !state.project_loaded {
        crate::paint_welcome::paint_loading_screen(
            state,
            controls,
            fs,
            swash,
            buf,
            width,
            height,
            content_rect,
        );
    } else if state.missing_project && !state.is_demo && state.load_errors.is_empty() {
        paint_welcome_screen(state, controls, fs, swash, buf, width, height, content_rect);
    } else {
        match state.active_tab {
            WorkbenchTab::Main => {
                paint_v0_main_tab(state, controls, fs, swash, buf, width, height, content_rect)
            }
            WorkbenchTab::Chapter => {
                paint_chapter_tab(state, controls, fs, swash, buf, width, height, content_rect)
            }
            WorkbenchTab::Characters => {
                paint_sheets_tab(state, controls, fs, swash, buf, width, height, content_rect)
            }
            WorkbenchTab::Objects => {
                paint_objects_tab(state, controls, fs, swash, buf, width, height, content_rect)
            }
            WorkbenchTab::Blocking => {
                paint_blocking_tab(state, controls, fs, swash, buf, width, height, content_rect)
            }
            WorkbenchTab::Sound => {
                paint_sound_tab(state, controls, fs, swash, buf, width, height, content_rect)
            }
            WorkbenchTab::Video => {
                paint_video_tab(state, controls, fs, swash, buf, width, height, content_rect)
            }
            WorkbenchTab::Export => {
                paint_export_tab(state, controls, fs, swash, buf, width, height, content_rect)
            }
        }
    }

    if show_remarks_bar {
        paint_remarks_bar(
            state,
            controls,
            fs,
            swash,
            buf,
            width,
            height,
            [
                content_left,
                remarks_bar_y0,
                content_right,
                remarks_bar_y0 + REMARKS_BAR_HEIGHT,
            ],
        );
        if state.remarks.show_drawer {
            paint_remarks_drawer_overlay(
                state,
                controls,
                fs,
                swash,
                buf,
                width,
                height,
                remarks_bar_y0,
            );
        }
        if state.remarks.show_lico_picker {
            paint_lico_session_picker_overlay(
                state,
                controls,
                fs,
                swash,
                buf,
                width,
                height,
                remarks_bar_y0,
            );
        }
    }

    if state.show_anchor_picker && state.active_tab == WorkbenchTab::Video {
        paint_anchor_picker_overlay(state, controls, fs, swash, buf, width, height);
    }

    if state.file_picker.is_some() {
        paint_file_picker_overlay(state, controls, fs, swash, buf, width, height);
    }

    if state.v0.sheet_lightbox.is_some() {
        paint_sheet_lightbox_overlay(state, controls, fs, swash, buf, width, height);
    }

    if state.objects_ui.lightbox.is_some() {
        paint_object_lightbox_overlay(state, controls, fs, swash, buf, width, height);
    }

    if state.blocking_ui.set_ref_lightbox.is_some() {
        paint_blocking_set_ref_lightbox_overlay(state, controls, fs, swash, buf, width, height);
    }

    if state.show_diagnostics {
        paint_diagnostics_overlay(state, controls, fs, swash, buf, width, height);
    }

    paint_footer(state, controls, fs, swash, buf, width, height, footer_h);

    if state.ux_keys.show_shortcut_help {
        paint_shortcut_help_overlay(state, controls, fs, swash, buf, width, height);
    }
    if state.ux_keys.hints.active {
        sync_and_paint_click_hints(state, controls, fs, swash, buf, width, height);
    }
}

const BACKGROUND_COLOR: u32 = vcue_gui_primitives::BACKGROUND;

#[allow(clippy::too_many_arguments)]
pub(crate) fn paint_load_errors_banner(
    state: &WorkbenchState,
    controls: &mut Controls,
    fs: &mut FontSystem,
    swash: &mut SwashCache,
    buf: &mut [u32],
    width: usize,
    height: usize,
    bounds: Rect,
) -> f32 {
    let i18n = &state.i18n;
    let inner_w = (bounds[2] - bounds[0] - 28.0).max(120.0);
    let count_s = state.load_errors.len().to_string();
    let details = state.load_errors.join(" | ");
    let summary = i18n.tf(
        "header.load_warning",
        &[("count", &count_s), ("details", &details)],
    );
    let hint = i18n.t("header.load_warning_hint");
    let (_, h1) = controls.measure_wrapped(fs, &summary, true, 88, inner_w);
    let (_, h2) = controls.measure_wrapped(fs, hint, false, 84, inner_w);
    let max_h = (bounds[3] - bounds[1]).max(52.0);
    let total_h = (h1 + h2 + 18.0).min(max_h);
    let r: Rect = [bounds[0], bounds[1], bounds[2], bounds[1] + total_h];

    rect(
        buf,
        width,
        height,
        r[0] as i32,
        r[1] as i32,
        (r[2] - r[0]) as i32,
        (r[3] - r[1]) as i32,
        0xFF2B_1D12,
    );
    rect_border(
        buf,
        width,
        height,
        r[0] as i32,
        r[1] as i32,
        (r[2] - r[0]) as i32,
        (r[3] - r[1]) as i32,
        1,
        ACCENT_AMBER,
    );
    rect(
        buf,
        width,
        height,
        r[0] as i32,
        r[1] as i32,
        5,
        (r[3] - r[1]) as i32,
        ACCENT_AMBER,
    );

    let drawn_h1 = controls.text_wrapped(
        fs,
        swash,
        buf,
        width,
        height,
        r[0] + 14.0,
        r[1] + 6.0,
        inner_w,
        r[3] - 4.0,
        &summary,
        true,
        88,
        color_from_argb(ACCENT_AMBER),
    );
    controls.text_wrapped(
        fs,
        swash,
        buf,
        width,
        height,
        r[0] + 14.0,
        r[1] + 10.0 + drawn_h1,
        inner_w,
        r[3] - 4.0,
        hint,
        false,
        84,
        color_from_argb(TEXT_PRIMARY),
    );
    total_h
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn paint_save_error_banner(
    state: &WorkbenchState,
    reason: &str,
    controls: &mut Controls,
    fs: &mut FontSystem,
    swash: &mut SwashCache,
    buf: &mut [u32],
    width: usize,
    height: usize,
    bounds: Rect,
) -> f32 {
    let i18n = &state.i18n;
    let btn_w = 104.0;
    let inner_w = (bounds[2] - bounds[0] - btn_w - 42.0).max(120.0);
    let title = i18n.t("header.save_error_title");
    let reason_line = i18n.tf("header.save_error_reason", &[("reason", reason)]);
    let hint = i18n.t("header.save_error_hint");
    let (_, h1) = controls.measure_wrapped(fs, title, true, 90, inner_w);
    let (_, h2) = controls.measure_wrapped(fs, &reason_line, false, 84, inner_w);
    let (_, h3) = controls.measure_wrapped(fs, hint, false, 80, inner_w);
    let max_h = (bounds[3] - bounds[1]).max(64.0);
    let total_h = (h1 + h2 + h3 + 22.0).min(max_h);
    let r: Rect = [bounds[0], bounds[1], bounds[2], bounds[1] + total_h];

    rect(
        buf,
        width,
        height,
        r[0] as i32,
        r[1] as i32,
        (r[2] - r[0]) as i32,
        (r[3] - r[1]) as i32,
        0xFF34_161A,
    );
    rect_border(
        buf,
        width,
        height,
        r[0] as i32,
        r[1] as i32,
        (r[2] - r[0]) as i32,
        (r[3] - r[1]) as i32,
        1,
        STATUS_FAIL,
    );
    rect(
        buf,
        width,
        height,
        r[0] as i32,
        r[1] as i32,
        5,
        (r[3] - r[1]) as i32,
        STATUS_FAIL,
    );

    let drawn_h1 = controls.text_wrapped(
        fs,
        swash,
        buf,
        width,
        height,
        r[0] + 14.0,
        r[1] + 6.0,
        inner_w,
        r[3] - 4.0,
        title,
        true,
        90,
        color_from_argb(STATUS_FAIL),
    );
    let drawn_h2 = controls.text_wrapped(
        fs,
        swash,
        buf,
        width,
        height,
        r[0] + 14.0,
        r[1] + 9.0 + drawn_h1,
        inner_w,
        r[3] - 4.0,
        &reason_line,
        false,
        84,
        color_from_argb(TEXT_PRIMARY),
    );
    controls.text_wrapped(
        fs,
        swash,
        buf,
        width,
        height,
        r[0] + 14.0,
        r[1] + 12.0 + drawn_h1 + drawn_h2,
        inner_w,
        r[3] - 4.0,
        hint,
        false,
        80,
        color_from_argb(TEXT_MUTED),
    );

    let btn_y = r[1] + ((total_h - 30.0) * 0.5).max(8.0);
    let btn_rect: Rect = [r[2] - btn_w - 12.0, btn_y, r[2] - 12.0, btn_y + 30.0];
    controls.button(
        fs,
        swash,
        buf,
        width,
        height,
        btn_rect,
        i18n.t("header.retry_save"),
        STATUS_FAIL,
        color_from_argb(TEXT_PRIMARY),
        Action::SaveTimeline,
    );
    total_h
}

#[allow(clippy::too_many_arguments)]
fn paint_header(
    state: &WorkbenchState,
    controls: &mut Controls,
    fs: &mut FontSystem,
    swash: &mut SwashCache,
    buf: &mut [u32],
    width: usize,
    height: usize,
    header_h: usize,
) {
    let i18n = &state.i18n;
    rect(buf, width, height, 0, 0, width as i32, header_h as i32, SURFACE);
    hline(buf, width, height, 0, header_h as i32 - 1, width as i32, BORDER);

    let compact = width < 1380;
    let demo_tag = if i18n.t("app.title_demo").contains("데모") {
        "[데모]"
    } else {
        "[Demo]"
    };
    let title_owned = if compact {
        let dirty_mark = if vcue_core::build_ident::is_dirty() { "*" } else { "" };
        if state.is_demo {
            format!("VCUE v{}{dirty_mark} {demo_tag}", vcue_core::build_ident::VERSION)
        } else {
            format!("VCUE v{}{dirty_mark}", vcue_core::build_ident::VERSION)
        }
    } else {
        vcue_core::build_ident::top_bar_badge(state.is_demo, demo_tag)
    };
    let title = title_owned.as_str();
    let title_color = if state.is_demo || vcue_core::build_ident::is_dirty() {
        ACCENT_AMBER
    } else {
        TEXT_PRIMARY
    };
    let badge_scale: u16 = if width < 1160 {
        96
    } else if compact {
        100
    } else if state.is_demo {
        136
    } else {
        132
    };
    let title_w = (controls.width(fs, title) * (badge_scale as f32 / 100.0))
        .ceil()
        .max(88.0);
    let max_title_ratio = if compact { 0.16 } else { 0.25 };
    let title_clip = (12.0 + title_w + 6.0).min(width as f32 * max_title_ratio) as i32;
    controls.text_styled(
        fs,
        swash,
        buf,
        width,
        height,
        12.0,
        16.0,
        title_clip,
        title,
        true,
        badge_scale,
        color_from_argb(title_color),
    );

    // Right header buttons: Plan [i], Open [o], Lang [l], Diag [d], Theme [t], Hints [/], [?]
    let help_lbl = i18n.t("header.shortcuts_btn");
    let hints_lbl = i18n.t("header.hints");
    let theme_lbl = i18n.t("header.theme");
    let diag_lbl = i18n.t("header.diag_short");
    let lang_lbl = format!("{} [l]", i18n.active_label());
    let open_lbl = i18n.t("header.open");
    let imp_lbl = i18n.t("header.import_md");

    let rpad = if compact { 8.5 } else { 10.0 };
    let help_w = (controls.width(fs, help_lbl) + rpad).ceil().max(26.0);
    let hints_w = (controls.width(fs, hints_lbl) + rpad).ceil().max(46.0);
    let theme_w = (controls.width(fs, theme_lbl) + rpad).ceil().max(46.0);
    let diag_w = (controls.width(fs, diag_lbl) + rpad).ceil().max(44.0);
    let lang_w = (controls.width(fs, &lang_lbl) + rpad).ceil().max(42.0);
    let open_w = (controls.width(fs, open_lbl) + rpad).ceil().max(42.0);
    let imp_w = (controls.width(fs, imp_lbl) + rpad).ceil().max(48.0);

    let btn_gap = if compact { 2.0 } else { 3.0 };
    let help_x = width as f32 - help_w - 6.0;
    let hints_x = help_x - hints_w - btn_gap;
    let theme_x = hints_x - theme_w - btn_gap;
    let diag_x = theme_x - diag_w - btn_gap;
    let lang_x = diag_x - lang_w - btn_gap;
    let open_x = lang_x - open_w - btn_gap;
    let imp_x = open_x - imp_w - btn_gap;

    let title_tw = controls.width(fs, title) * (badge_scale as f32 / 100.0);
    let mut tx = (12.0 + title_tw + 8.0).min(title_clip as f32 + 2.0).max(if state.is_demo { 108.0 } else { 96.0 });
    let tab_gap = 2.0;
    let max_tabs_right = (imp_x - 5.0).max(tx + 280.0);
    let avail_tabs_w = (max_tabs_right - tx - tab_gap * ((WorkbenchTab::ALL.len() - 1) as f32)).max(240.0);
    let mut raw_widths: Vec<f32> = WorkbenchTab::ALL
        .iter()
        .map(|tab| {
            let lbl = i18n.t(tab.label_key());
            (controls.width(fs, lbl) + 9.0).ceil().max(44.0)
        })
        .collect();
    let total_raw: f32 = raw_widths.iter().sum();
    if total_raw > avail_tabs_w && total_raw > 1.0 {
        let scale = avail_tabs_w / total_raw;
        for w in &mut raw_widths {
            *w = (*w * scale).floor().max(42.0);
        }
    }

    for (tab, tab_w) in WorkbenchTab::ALL.into_iter().zip(raw_widths) {
        let lbl = i18n.t(tab.label_key());
        controls.tab_button(
            fs,
            swash,
            buf,
            width,
            height,
            [tx, 9.0, tx + tab_w, (header_h - 8) as f32],
            lbl,
            state.active_tab == tab && !state.missing_project,
            SURFACE_ALT,
            SURFACE,
            ACCENT_BLUE,
            color_from_argb(if state.active_tab == tab && !state.missing_project {
                TEXT_PRIMARY
            } else {
                TEXT_MUTED
            }),
            Action::SelectTab(tab as usize),
        );
        tx += tab_w + tab_gap;
    }

    if let Some(_bg_lbl) = state.active_bg_job_label() {
        let cancel_w = 100.0;
        let cancel_x = (imp_x - cancel_w - 6.0).max(tx + 4.0);
        if cancel_x + cancel_w <= imp_x - 2.0 {
            controls.button(
                fs,
                swash,
                buf,
                width,
                height,
                [cancel_x, 10.0, cancel_x + cancel_w, 42.0],
                i18n.t("header.cancel_job"),
                ACCENT_AMBER,
                color_from_argb(0xFF0A_0D12),
                Action::CancelActive,
            );
        }
    }

    if imp_x > tx + 4.0 {
        controls.button(
            fs,
            swash,
            buf,
            width,
            height,
            [imp_x, 10.0, imp_x + imp_w, 42.0],
            i18n.t("header.import_md"),
            ACCENT_BLUE,
            color_from_argb(TEXT_PRIMARY),
            Action::ImportMarkdownPlan,
        );
    }
    if open_x > tx + 4.0 {
        controls.button(
            fs,
            swash,
            buf,
            width,
            height,
            [open_x, 10.0, open_x + open_w, 42.0],
            i18n.t("header.open"),
            SURFACE_ALT,
            color_from_argb(TEXT_PRIMARY),
            Action::OpenProjectFolder,
        );
    }

    let btns: [(f32, f32, &str, u32, u32, Action); 5] = [
        (lang_x, lang_w, &lang_lbl, 0xFF1C_2B42, TEXT_PRIMARY, Action::CycleLanguage),
        (
            diag_x,
            diag_w,
            diag_lbl,
            if state.show_diagnostics { ACCENT_BLUE } else { SURFACE_ALT },
            TEXT_PRIMARY,
            Action::ToggleDiagnostics,
        ),
        (theme_x, theme_w, theme_lbl, SURFACE_ALT, TEXT_MUTED, Action::ToggleTheme),
        (
            hints_x,
            hints_w,
            hints_lbl,
            if state.ux_keys.hints.active { ACCENT_AMBER } else { SURFACE_ALT },
            if state.ux_keys.hints.active { 0xFF0A_0D12 } else { TEXT_PRIMARY },
            Action::ToggleClickHints,
        ),
        (
            help_x,
            help_w,
            help_lbl,
            if state.ux_keys.show_shortcut_help { ACCENT_BLUE } else { SURFACE_ALT },
            TEXT_PRIMARY,
            Action::ToggleShortcutHelp,
        ),
    ];
    for (bx, bw, lbl, bg, fg, act) in btns {
        controls.button(fs, swash, buf, width, height, [bx, 10.0, bx + bw, 42.0], lbl, bg, color_from_argb(fg), act);
    }
}

#[allow(clippy::too_many_arguments)]
fn paint_footer(
    state: &WorkbenchState,
    controls: &mut Controls,
    fs: &mut FontSystem,
    swash: &mut SwashCache,
    buf: &mut [u32],
    width: usize,
    height: usize,
    footer_h: usize,
) {
    let i18n = &state.i18n;
    let y0 = height.saturating_sub(footer_h) as i32;
    rect(buf, width, height, 0, y0, width as i32, footer_h as i32, SURFACE);
    hline(buf, width, height, 0, y0, width as i32, BORDER);

    let (running, review_needed) = state.human_summary_counts();
    let undo_s = state.undo_depth().to_string();
    let undo_lbl = i18n.tf("footer.undo_count", &[("count", &undo_s)]);
    let has_save_err = state.disk_save_error().is_some() && !state.is_demo;
    let save_note = if has_save_err {
        i18n.t("status.save_failed_note")
    } else if !state.is_demo
        && state.project_loaded
        && !state.dirty
        && !state.has_pending_workspace_save()
        && state.is_fsync_busy()
    {
        i18n.t("status.saving")
    } else {
        state.auto_saved_note.as_str()
    };
    let left_text = format!(
        "{} | {} | {}",
        state.status_line, save_note, undo_lbl
    );
    let run_s = running.to_string();
    let rev_s = review_needed.to_string();
    let summary_lbl = i18n.tf("footer.summary", &[("running", &run_s), ("review", &rev_s)]);
    let right_text = format!("{} | {}", summary_lbl, i18n.t("footer.shortcuts"));

    let right_w = (controls.width(fs, &right_text) * 0.78 + 18.0)
        .ceil()
        .clamp(420.0, (width as f32 * 0.68).max(420.0));
    let right_x = (width as f32 - right_w - 12.0).max(260.0);
    let left_clip = (right_x as i32 - 14).max(160);

    let left_color = if has_save_err {
        STATUS_FAIL
    } else if state.is_demo {
        ACCENT_AMBER
    } else {
        TEXT_PRIMARY
    };

    controls.text_styled(
        fs,
        swash,
        buf,
        width,
        height,
        14.0,
        (y0 + 8) as f32,
        left_clip,
        &left_text,
        has_save_err,
        82,
        color_from_argb(left_color),
    );
    controls.text_styled(
        fs,
        swash,
        buf,
        width,
        height,
        right_x,
        (y0 + 8) as f32,
        width as i32 - 12,
        &right_text,
        false,
        78,
        color_from_argb(TEXT_MUTED),
    );
}

pub(crate) fn paint_panel(buf: &mut [u32], width: usize, height: usize, r: Rect) {
    rect(
        buf,
        width,
        height,
        r[0] as i32,
        r[1] as i32,
        (r[2] - r[0]) as i32,
        (r[3] - r[1]) as i32,
        SURFACE,
    );
    rect_border(
        buf,
        width,
        height,
        r[0] as i32,
        r[1] as i32,
        (r[2] - r[0]) as i32,
        (r[3] - r[1]) as i32,
        1,
        BORDER,
    );
}
