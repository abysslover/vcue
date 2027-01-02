//! In-window expanded video pane (`F` toggle on video-bearing tabs: `0. Watch` and `5. Video`).
//!
//! Expands ONLY the video pane to fill the existing window interior without resizing or
//! maximizing the OS window, hides side panels / lists / waveform, preserves the video's
//! aspect ratio, displays a small shot+frame HUD overlay, and keeps Space / frame step /
//! range loop / remark submission (with shot+frame context) directly usable.

use crate::paint::{paint_load_errors_banner, paint_save_error_banner};
use crate::paint_diag::paint_diagnostics_overlay;
use crate::paint_remarks::{
    paint_lico_session_picker_overlay, paint_remarks_bar, paint_remarks_drawer_overlay,
    REMARKS_BAR_HEIGHT,
};
use crate::paint_video_anchors::paint_file_picker_overlay;
use crate::speaker_palette::active_shot_speaker_color;
use crate::state::WorkbenchState;
use crate::v4_bgm_actions::format_mm_ss;
use cosmic_text::{FontSystem, SwashCache};
use vcue_core::{clean_user_facing_direction, ChapterTimeline, PlaybackSpeed};
use vcue_gui_primitives::{
    controls::{Action, Controls, Rect},
    pixels::{blit_rgb_scaled, color_from_argb, rect, rect_border},
    ACCENT_AMBER, ACCENT_BLUE, ACCENT_PURPLE, BORDER, STATUS_FAIL, SURFACE, SURFACE_ALT,
    TEXT_MUTED, TEXT_PRIMARY,
};

/// Compute the largest aspect-ratio-preserving rect centered inside `outer`.
pub(crate) fn letterbox_aspect(outer: Rect, aspect: f32) -> Rect {
    let ow = (outer[2] - outer[0]).max(16.0);
    let oh = (outer[3] - outer[1]).max(16.0);
    let target = if aspect.is_finite() && aspect > 0.05 {
        aspect
    } else {
        16.0 / 9.0
    };
    let cur = ow / oh;
    let (w, h) = if cur > target {
        (oh * target, oh)
    } else {
        (ow, ow / target)
    };
    let dx = (ow - w) * 0.5;
    let dy = (oh - h) * 0.5;
    [outer[0] + dx, outer[1] + dy, outer[0] + dx + w, outer[1] + dy + h]
}

/// Active visual frame aspect ratio for the current shot (falling back to 16:9).
pub(crate) fn active_video_aspect(state: &WorkbenchState) -> f32 {
    if let Some(frame) = state
        .current_proxy_frame()
        .or_else(|| state.playback_hold_proxy_frame())
    {
        if frame.width > 0 && frame.height > 0 {
            return frame.width as f32 / frame.height as f32;
        }
    }
    if let Some(ff) = state.current_review_fallback_first_frame() {
        if ff.width > 0 && ff.height > 0 {
            return ff.width as f32 / ff.height as f32;
        }
    }
    if let Some(blk) = state.current_v0_fallback_blocking_frame() {
        if blk.width > 0 && blk.height > 0 {
            return blk.width as f32 / blk.height as f32;
        }
    }
    16.0 / 9.0
}

/// Render the full-window expanded video pane, compact bottom transport/range strip, and
/// always-visible Remarks dock bar (without modifying OS window size or maximize state).
#[allow(clippy::too_many_arguments)]
pub(crate) fn paint_expanded_video_mode(
    state: &WorkbenchState,
    controls: &mut Controls,
    fs: &mut FontSystem,
    swash: &mut SwashCache,
    buf: &mut [u32],
    width: usize,
    height: usize,
) {
    let tl = state.chapter_timeline();
    let pad = 8.0;
    let remarks_y1 = (height as f32 - 6.0).max(REMARKS_BAR_HEIGHT + 56.0);
    let remarks_y0 = remarks_y1 - REMARKS_BAR_HEIGHT;
    let bar_h = 30.0;
    let bar_y1 = remarks_y0 - 4.0;
    let bar_y0 = bar_y1 - bar_h;
    let right_x = (width as f32 - pad).max(pad + 160.0);

    // P2-1: Only render error / quit-confirmation banners when actually present so normal
    // playback stays completely unobstructed while urgent warnings are never hidden.
    let mut top_y = pad;
    let max_banner_bottom = (bar_y0 - 120.0).max(top_y + 52.0);
    if !state.load_errors.is_empty() {
        let bh = paint_load_errors_banner(
            state,
            controls,
            fs,
            swash,
            buf,
            width,
            height,
            [pad, top_y, right_x, max_banner_bottom.max(top_y + 52.0)],
        );
        top_y += bh + 6.0;
        state.v0.expanded_notice_rendered.set(true);
    }
    if let Some(save_err) = state.disk_save_error().filter(|_| !state.is_demo) {
        let bh = paint_save_error_banner(
            state,
            save_err,
            controls,
            fs,
            swash,
            buf,
            width,
            height,
            [pad, top_y, right_x, max_banner_bottom.max(top_y + 64.0)],
        );
        top_y += bh + 6.0;
        state.v0.expanded_notice_rendered.set(true);
    }
    if let Some((notice_text, is_fail)) = state.expanded_urgent_notice() {
        let nh = paint_expanded_urgent_notice(
            notice_text,
            is_fail,
            controls,
            fs,
            swash,
            buf,
            width,
            height,
            [pad, top_y, right_x, (bar_y0 - 80.0).max(top_y + 30.0)],
        );
        top_y += nh + 6.0;
        state.v0.expanded_notice_rendered.set(true);
    }

    let outer: Rect = [pad, top_y, right_x, (bar_y0 - 6.0).max(top_y + 100.0)];

    paint_expanded_viewport(state, controls, fs, swash, buf, width, height, outer);
    paint_expanded_control_bar(
        state,
        &tl,
        controls,
        fs,
        swash,
        buf,
        width,
        height,
        [pad, bar_y0, right_x, bar_y1],
    );
    paint_remarks_bar(
        state,
        controls,
        fs,
        swash,
        buf,
        width,
        height,
        [pad, remarks_y0, right_x, remarks_y1],
    );

    if state.remarks.show_drawer {
        paint_remarks_drawer_overlay(state, controls, fs, swash, buf, width, height, remarks_y0);
    }
    if state.remarks.show_lico_picker {
        paint_lico_session_picker_overlay(state, controls, fs, swash, buf, width, height, remarks_y0);
    }
    if state.file_picker.is_some() {
        paint_file_picker_overlay(state, controls, fs, swash, buf, width, height);
    }
    if state.show_diagnostics {
        paint_diagnostics_overlay(state, controls, fs, swash, buf, width, height);
    }
}

#[allow(clippy::too_many_arguments)]
fn paint_expanded_urgent_notice(
    text: &str,
    is_fail: bool,
    controls: &mut Controls,
    fs: &mut FontSystem,
    swash: &mut SwashCache,
    buf: &mut [u32],
    width: usize,
    height: usize,
    bounds: Rect,
) -> f32 {
    let inner_w = (bounds[2] - bounds[0] - 28.0).max(120.0);
    let (_, th) = controls.measure_wrapped(fs, text, true, 86, inner_w);
    let max_h = (bounds[3] - bounds[1]).max(30.0);
    let total_h = (th + 14.0).clamp(30.0, max_h);
    let r: Rect = [bounds[0], bounds[1], bounds[2], bounds[1] + total_h];
    let (bg, stripe) = if is_fail {
        (0xFF34_161A, STATUS_FAIL)
    } else {
        (0xFF2B_1D12, ACCENT_AMBER)
    };
    rect(
        buf,
        width,
        height,
        r[0] as i32,
        r[1] as i32,
        (r[2] - r[0]) as i32,
        (r[3] - r[1]) as i32,
        bg,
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
        stripe,
    );
    rect(
        buf,
        width,
        height,
        r[0] as i32,
        r[1] as i32,
        5,
        (r[3] - r[1]) as i32,
        stripe,
    );
    controls.text_wrapped(
        fs,
        swash,
        buf,
        width,
        height,
        r[0] + 14.0,
        r[1] + 6.0,
        inner_w,
        r[3] - 4.0,
        text,
        true,
        86,
        color_from_argb(TEXT_PRIMARY),
    );
    total_h
}

#[allow(clippy::too_many_arguments)]
fn paint_expanded_viewport(
    state: &WorkbenchState,
    controls: &mut Controls,
    fs: &mut FontSystem,
    swash: &mut SwashCache,
    buf: &mut [u32],
    width: usize,
    height: usize,
    outer: Rect,
) {
    let i18n = &state.i18n;
    rect(
        buf,
        width,
        height,
        outer[0] as i32,
        outer[1] as i32,
        (outer[2] - outer[0]) as i32,
        (outer[3] - outer[1]) as i32,
        0xFF06_080C,
    );

    let vp = letterbox_aspect(outer, active_video_aspect(state));
    state.v0.last_video_viewport_rect.set(Some(vp));
    let subtitle = state.current_shot_subtitle_text();

    if let Some(frame) = state
        .current_proxy_frame()
        .or_else(|| state.playback_hold_proxy_frame())
    {
        blit_rgb_scaled(buf, width, height, vp, &frame.pixels, frame.width, frame.height);
    } else if state.is_proxy_loading() {
        controls.pill(
            fs,
            swash,
            buf,
            width,
            height,
            vp[0] + 10.0,
            vp[1] + 34.0,
            i18n.t("video.loading_preview"),
            ACCENT_BLUE,
            color_from_argb(0xFFFF_FFFF),
        );
    } else if let Some(ff) = state.current_review_fallback_first_frame() {
        blit_rgb_scaled(buf, width, height, vp, &ff.pixels, ff.width, ff.height);
        let badge = i18n.t("video.review.first_frame_badge");
        let bw = (controls.width(fs, badge) + 18.0).min(180.0);
        controls.pill(
            fs,
            swash,
            buf,
            width,
            height,
            (vp[2] - bw - 8.0).max(vp[0] + 8.0),
            vp[1] + 8.0,
            badge,
            ACCENT_AMBER,
            color_from_argb(0xFF0A_0D12),
        );
    } else if let Some(blk) = state.current_v0_fallback_blocking_frame() {
        blit_rgb_scaled(buf, width, height, vp, &blk.pixels, blk.width, blk.height);
        let badge = i18n.t("v0.viewport.blocking_badge");
        let bw = (controls.width(fs, badge) + 18.0).min(180.0);
        controls.pill(
            fs,
            swash,
            buf,
            width,
            height,
            (vp[2] - bw - 8.0).max(vp[0] + 8.0),
            vp[1] + 8.0,
            badge,
            0xFF2D_4768,
            color_from_argb(TEXT_PRIMARY),
        );
    } else if let Some(shot) = state.current_shot() {
        paint_expanded_slate(state, shot, &subtitle, controls, fs, swash, buf, width, height, vp);
    }

    // Small, unobtrusive shot name + frame number overlay at top-left.
    if let Some(shot) = state.current_shot() {
        let cur_g = state.current_global_frame();
        let dur = shot.duration_frames.max(1);
        let title_short: String = shot.title.chars().take(28).collect();
        let range_suffix = match state.active_review_range() {
            Some((rs, re)) => format!(" | [g{rs}..g{re}]"),
            None => String::new(),
        };
        let hud = if title_short.trim().is_empty() || title_short.trim() == shot.id {
            format!("{} | {}/{dur} (g{cur_g}){range_suffix}", shot.id, state.playhead_frame)
        } else {
            format!(
                "{} {title_short} | {}/{dur} (g{cur_g}){range_suffix}",
                shot.id, state.playhead_frame
            )
        };
        let max_w = (outer[2] - outer[0] - 24.0).max(120.0);
        let bw = (controls.width(fs, &hud) * 0.84 + 16.0).min(max_w);
        let br: Rect = [outer[0] + 8.0, outer[1] + 7.0, outer[0] + 8.0 + bw, outer[1] + 29.0];
        rect(buf, width, height, br[0] as i32, br[1] as i32, (br[2] - br[0]) as i32, 22, 0xFF10_1620);
        rect_border(buf, width, height, br[0] as i32, br[1] as i32, (br[2] - br[0]) as i32, 22, 1, BORDER);
        controls.text_styled(
            fs,
            swash,
            buf,
            width,
            height,
            br[0] + 7.0,
            br[1] + 3.0,
            (br[2] - 4.0) as i32,
            &hud,
            true,
            80,
            color_from_argb(TEXT_PRIMARY),
        );
    }

    // Live subtitle overlay near bottom of viewport.
    if !subtitle.is_empty() {
        let active_spk_col = state.current_shot().and_then(|shot| {
            active_shot_speaker_color(&state.project, shot, state.playhead_frame, i18n.active_code())
        });
        if state.prefs.cinema_subtitle {
            let pct = ((vp[3] - vp[1]) * 0.28).clamp(146.0, 166.0) as u16;
            controls.draw_cinema_subtitle(fs, swash, buf, width, height, vp, &subtitle, pct, 16.0, active_spk_col);
        } else {
            let sub_max_w = (vp[2] - vp[0] - 32.0).max(120.0);
            let (_, sub_h) = controls.measure_wrapped(fs, &subtitle, true, 96, sub_max_w);
            let box_h = (sub_h + 10.0).min((vp[3] - vp[1]) * 0.28).max(26.0);
            let sy0 = vp[3] - box_h - 6.0;
            let sub_box: Rect = [vp[0] + 10.0, sy0, vp[2] - 10.0, vp[3] - 6.0];
            rect(buf, width, height, sub_box[0] as i32, sub_box[1] as i32, (sub_box[2] - sub_box[0]) as i32, (sub_box[3] - sub_box[1]) as i32, 0xFF0A_0D13);
            rect_border(buf, width, height, sub_box[0] as i32, sub_box[1] as i32, (sub_box[2] - sub_box[0]) as i32, (sub_box[3] - sub_box[1]) as i32, 1, 0xFF28_3446);
            controls.text_wrapped(fs, swash, buf, width, height, sub_box[0] + 10.0, sub_box[1] + 4.0, sub_max_w - 8.0, sub_box[3] - 2.0, &subtitle, true, 96, color_from_argb(0xFFFF_FFFF));
        }
    }

    rect_border(
        buf,
        width,
        height,
        outer[0] as i32,
        outer[1] as i32,
        (outer[2] - outer[0]) as i32,
        (outer[3] - outer[1]) as i32,
        1,
        BORDER,
    );
    controls.target(outer, Action::TogglePlay);
}

#[allow(clippy::too_many_arguments)]
fn paint_expanded_slate(
    state: &WorkbenchState,
    shot: &vcue_model::Shot,
    subtitle: &str,
    controls: &mut Controls,
    fs: &mut FontSystem,
    swash: &mut SwashCache,
    buf: &mut [u32],
    width: usize,
    height: usize,
    vp: Rect,
) {
    let card: Rect = [
        vp[0] + 16.0,
        vp[1] + 42.0,
        vp[2] - 16.0,
        (vp[3] - if subtitle.is_empty() { 16.0 } else { 52.0 }).max(vp[1] + 96.0),
    ];
    rect(
        buf,
        width,
        height,
        card[0] as i32,
        card[1] as i32,
        (card[2] - card[0]).max(20.0) as i32,
        (card[3] - card[1]).max(20.0) as i32,
        0xFF14_1A24,
    );
    rect_border(
        buf,
        width,
        height,
        card[0] as i32,
        card[1] as i32,
        (card[2] - card[0]).max(20.0) as i32,
        (card[3] - card[1]).max(20.0) as i32,
        1,
        BORDER,
    );
    let sx = card[0] + 16.0;
    let max_w = (card[2] - sx - 16.0).max(100.0);
    let mut sy = card[1] + 14.0;
    controls.text_styled(
        fs,
        swash,
        buf,
        width,
        height,
        sx,
        sy,
        (card[2] - 12.0) as i32,
        &format!("{}  |  {}", shot.id, shot.title),
        true,
        104,
        color_from_argb(TEXT_PRIMARY),
    );
    sy += 26.0;
    let cleaned = clean_user_facing_direction(&shot.direction);
    let dir_txt = if cleaned.is_empty() {
        state.i18n.t("video.review.no_direction")
    } else {
        cleaned.as_str()
    };
    controls.text_wrapped(
        fs,
        swash,
        buf,
        width,
        height,
        sx,
        sy,
        max_w,
        (card[3] - 12.0).max(sy + 20.0),
        dir_txt,
        false,
        88,
        color_from_argb(TEXT_MUTED),
    );
}

#[allow(clippy::too_many_arguments)]
fn paint_expanded_control_bar(
    state: &WorkbenchState,
    tl: &ChapterTimeline,
    controls: &mut Controls,
    fs: &mut FontSystem,
    swash: &mut SwashCache,
    buf: &mut [u32],
    width: usize,
    height: usize,
    bounds: Rect,
) {
    let i18n = &state.i18n;
    rect(
        buf,
        width,
        height,
        bounds[0] as i32,
        bounds[1] as i32,
        (bounds[2] - bounds[0]) as i32,
        (bounds[3] - bounds[1]) as i32,
        SURFACE,
    );
    rect_border(
        buf,
        width,
        height,
        bounds[0] as i32,
        bounds[1] as i32,
        (bounds[2] - bounds[0]) as i32,
        (bounds[3] - bounds[1]) as i32,
        1,
        BORDER,
    );

    let exit_lbl = i18n.t("video.expand.exit_btn");
    let exit_w = (controls.width(fs, exit_lbl) + 14.0).ceil().max(96.0);
    let exit_x0 = bounds[2] - exit_w - 4.0;
    let y0 = bounds[1] + 3.0;
    let y1 = bounds[3] - 3.0;
    controls.button(
        fs,
        swash,
        buf,
        width,
        height,
        [exit_x0, y0, bounds[2] - 4.0, y1],
        exit_lbl,
        SURFACE_ALT,
        color_from_argb(TEXT_PRIMARY),
        Action::ToggleVideoExpand,
    );

    let right_limit = exit_x0 - 8.0;
    let mut bx = bounds[0] + 5.0;

    let play_lbl = if state.playing {
        i18n.t("video.pause")
    } else {
        i18n.t("video.play")
    };
    let play_w = (controls.width(fs, play_lbl) + 12.0).ceil().max(84.0);
    controls.button(
        fs,
        swash,
        buf,
        width,
        height,
        [bx, y0, bx + play_w, y1],
        play_lbl,
        ACCENT_BLUE,
        color_from_argb(TEXT_PRIMARY),
        Action::TogglePlay,
    );
    bx += play_w + 3.0;

    for (lbl, act) in [
        (i18n.t("video.step_back"), Action::StepFrame(-1)),
        (i18n.t("video.step_fwd"), Action::StepFrame(1)),
    ] {
        let bw = (controls.width(fs, lbl) + 12.0).ceil().max(54.0);
        if bx + bw > right_limit {
            break;
        }
        controls.button(
            fs,
            swash,
            buf,
            width,
            height,
            [bx, y0, bx + bw, y1],
            lbl,
            SURFACE_ALT,
            color_from_argb(TEXT_PRIMARY),
            act,
        );
        bx += bw + 3.0;
    }
    bx += 4.0;

    let loop_code = state.review.review_loop_mode.code();
    for (raw_lbl, code) in [
        (i18n.t("video.review.badge_full"), 0u8),
        (i18n.t("video.review.badge_shot"), 1u8),
        (i18n.t("video.review.badge_range"), 2u8),
    ] {
        let active = loop_code == code;
        let lbl = if active { format!("{raw_lbl} [r]") } else { raw_lbl.to_string() };
        let bw = (controls.width(fs, &lbl) + 12.0).ceil().max(40.0);
        if bx + bw > right_limit {
            break;
        }
        let bg = if active {
            if code == 2 { ACCENT_AMBER } else { ACCENT_BLUE }
        } else {
            SURFACE_ALT
        };
        let ink = if active && code == 2 { 0xFF0A_0D12 } else { TEXT_PRIMARY };
        controls.button(
            fs,
            swash,
            buf,
            width,
            height,
            [bx, y0, bx + bw, y1],
            &lbl,
            bg,
            color_from_argb(ink),
            Action::SetReviewLoopMode(code),
        );
        bx += bw + 2.0;
    }
    bx += 4.0;

    let clear_lbl = i18n.t("video.review.clear_range");
    let clear_w = (controls.width(fs, clear_lbl) + 12.0).ceil().max(42.0);
    for (lbl, bw, act) in [
        ("[", 24.0, Action::SetReviewRangeIn),
        ("]", 24.0, Action::SetReviewRangeOut),
        (clear_lbl, clear_w, Action::ClearReviewRange),
    ] {
        if bx + bw > right_limit {
            break;
        }
        controls.button(
            fs,
            swash,
            buf,
            width,
            height,
            [bx, y0, bx + bw, y1],
            lbl,
            SURFACE_ALT,
            color_from_argb(TEXT_PRIMARY),
            act,
        );
        bx += bw + 2.0;
    }
    bx += 5.0;

    let spd_code = state.review.review_speed.code();
    for spd in PlaybackSpeed::ALL {
        let active = spd.code() == spd_code;
        let lbl = if active { format!("{} [v]", spd.label()) } else { spd.label().to_string() };
        let bw = (controls.width(fs, &lbl) + 10.0).ceil().max(28.0);
        if bx + bw > right_limit {
            break;
        }
        let bg = if active {
            ACCENT_PURPLE
        } else {
            SURFACE_ALT
        };
        controls.button(
            fs,
            swash,
            buf,
            width,
            height,
            [bx, y0, bx + bw, y1],
            &lbl,
            bg,
            color_from_argb(TEXT_PRIMARY),
            Action::SetReviewSpeed(spd.code()),
        );
        bx += bw + 2.0;
    }
    bx += 8.0;

    if bx + 80.0 < right_limit {
        let fps_f = state.project.chapter.fps.max(1) as f64;
        let cur_sec = (state.current_global_frame() as f64) / fps_f;
        let tot_sec = (tl.total_frames() as f64) / fps_f;
        let clock_txt = format!("{} / {}", format_mm_ss(cur_sec), format_mm_ss(tot_sec));
        let clock_w = controls.text_styled(
            fs, swash, buf, width, height, bx, y0 + 4.0, right_limit as i32,
            &clock_txt, true, 80, color_from_argb(TEXT_PRIMARY),
        );
        bx += clock_w + 10.0;
    }
    let tog_lbl = i18n.t("v0.subtitle.cinema_toggle");
    let tog_need = controls.width(fs, tog_lbl) * 0.84 + 48.0;
    if bx + tog_need <= right_limit {
        controls.slide_toggle(
            fs, swash, buf, width, height, bx, y0, (y1 - y0).max(20.0),
            tog_lbl, state.prefs.cinema_subtitle, Action::ToggleCinemaSubtitle,
        );
    }
}
