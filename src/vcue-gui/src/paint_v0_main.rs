//! V0 Unified Main Screen (`0. Watch / 보기`) — default first screen when a project is open.
//!
//! Clean 4-panel studio layout (Panel 4 = always-visible V8 Remarks dock bar below):
//! 1. TOP-LEFT (~58%): 16:9 letterboxed chapter viewport (4-tier fallback + top-left badge +
//!    live bottom subtitle overlay + click-to-play), shot visual look text, V7 compact controls.
//! 2. TOP-RIGHT (~42%): Scrollable whole-chapter Bible script (`paint_v0_script.rs`).
//! 3. BOTTOM (84px + 18px legend): Full-chapter audio waveform (`paint_v0_wave.rs`).

use crate::paint::paint_panel;
use crate::paint_remarks::paint_v0_shot_prior_pill;
use crate::paint_v0_chars::paint_v0_shot_chars_strip;
use crate::paint_v0_script::paint_v0_script_panel;
use crate::paint_v0_wave::{paint_v0_waveform_panel, V0_WAVE_TOTAL_H};
use crate::paint_video_expand::{active_video_aspect, letterbox_aspect};
use crate::speaker_palette::active_shot_speaker_color;
use crate::state::WorkbenchState;
use crate::v4_bgm_actions::format_mm_ss;
use cosmic_text::{FontSystem, SwashCache};
use vcue_core::{clean_user_facing_direction, ChapterTimeline, PlaybackSpeed};
use vcue_model::effective_shot_part_label;
use vcue_gui_primitives::{
    controls::{Action, Controls, Rect, TextFieldPaint, TextInputTarget},
    pixels::{blit_rgb_scaled, color_from_argb, rect, rect_border},
    ACCENT_AMBER, ACCENT_BLUE, ACCENT_PURPLE, BORDER, STATUS_PASS, SURFACE_ALT, TEXT_MUTED,
    TEXT_PRIMARY,
};

/// Paint the V0 Unified Main Screen inside `bounds` (V8 Remarks bar renders directly below).
#[allow(clippy::too_many_arguments)]
pub(crate) fn paint_v0_main_tab(
    state: &WorkbenchState,
    controls: &mut Controls,
    fs: &mut FontSystem,
    swash: &mut SwashCache,
    buf: &mut [u32],
    width: usize,
    height: usize,
    bounds: Rect,
) {
    let tl = state.chapter_timeline();
    let total_w = (bounds[2] - bounds[0]).max(320.0);
    let total_h = (bounds[3] - bounds[1]).max(240.0);

    let wave_h = V0_WAVE_TOTAL_H
        .min((total_h * 0.36).max(114.0))
        .min((total_h - 168.0).max(108.0));
    let wave_y0 = (bounds[3] - wave_h).max(bounds[1] + 168.0);
    let top_y1 = (wave_y0 - 8.0).max(bounds[1] + 150.0);

    let gap_x = 10.0;
    let max_left_w = (total_w - 260.0).max(160.0);
    let min_left_w = 300.0f32.min(max_left_w);
    let left_w = ((total_w - gap_x) * 0.58)
        .round()
        .clamp(min_left_w, max_left_w);
    let left_rect: Rect = [bounds[0], bounds[1], bounds[0] + left_w, top_y1];
    let right_rect: Rect = [left_rect[2] + gap_x, bounds[1], bounds[2], top_y1];
    let wave_rect: Rect = [bounds[0], wave_y0, bounds[2], bounds[3]];

    paint_v0_left_player(
        state, &tl, controls, fs, swash, buf, width, height, left_rect,
    );
    paint_v0_script_panel(
        state, &tl, controls, fs, swash, buf, width, height, right_rect,
    );
    paint_v0_waveform_panel(
        state, &tl, controls, fs, swash, buf, width, height, wave_rect,
    );
}

#[allow(clippy::too_many_arguments)]
fn paint_v0_left_player(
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
    paint_panel(buf, width, height, bounds);

    let pad = 8.0;
    let x0 = bounds[0] + pad;
    let x1 = bounds[2] - pad;
    let inner_w = (x1 - x0).max(120.0);
    let look_h = 34.0;
    let controls_h = 58.0;
    let vp_y0 = bounds[1] + pad;
    let vp_y1 = (bounds[3] - pad - look_h - controls_h - 10.0).max(vp_y0 + 120.0);
    let vp_outer: Rect = [x0, vp_y0, x1, vp_y1];

    if state.v0.show_shot_chars && inner_w >= 340.0 {
        let strip_w = (inner_w * 0.34).clamp(160.0, 260.0);
        let vp_left: Rect = [x0, vp_y0, x1 - strip_w - 6.0, vp_y1];
        let chars_right: Rect = [vp_left[2] + 6.0, vp_y0, x1, vp_y1];
        paint_v0_viewport(state, tl, controls, fs, swash, buf, width, height, vp_left);
        paint_v0_shot_chars_strip(state, controls, fs, swash, buf, width, height, chars_right);
    } else {
        paint_v0_viewport(state, tl, controls, fs, swash, buf, width, height, vp_outer);
    }

    let look_y0 = vp_y1 + 4.0;
    let look_y1 = look_y0 + look_h;
    let prior_w = paint_v0_shot_prior_pill(
        state, controls, fs, swash, buf, width, height, x1, look_y0,
    );
    let look_txt = state
        .current_shot()
        .map(|s| {
            let cleaned = clean_user_facing_direction(&s.direction);
            if !cleaned.is_empty() {
                cleaned
            } else {
                s.title.clone()
            }
        })
        .unwrap_or_else(|| state.i18n.t("video.review.no_direction").to_string());
    controls.text_wrapped(
        fs,
        swash,
        buf,
        width,
        height,
        x0 + 2.0,
        look_y0,
        (inner_w - 4.0 - prior_w).max(80.0),
        look_y1,
        &look_txt,
        false,
        82,
        color_from_argb(0xFFA9_AFBB),
    );

    let ctrl_y0 = look_y1 + 4.0;
    paint_v0_controls_rows(
        state, tl, controls, fs, swash, buf, width, height, x0, ctrl_y0, x1, bounds[3],
    );
}

/// Format `<part> | <act>` without duplicating `<part>` when `act` already starts with `<part> `.
pub(crate) fn format_part_act_badge(part: Option<&str>, act: Option<&str>) -> Option<String> {
    let p = part.map(str::trim).filter(|s| !s.is_empty());
    let a = act.map(str::trim).filter(|s| !s.is_empty());
    match (p, a) {
        (Some(part_s), Some(act_s)) => {
            if act_s.len() >= part_s.len()
                && act_s.is_char_boundary(part_s.len())
                && act_s[..part_s.len()].eq_ignore_ascii_case(part_s)
            {
                let rest = act_s[part_s.len()..]
                    .trim_start_matches(|c: char| c.is_whitespace() || matches!(c, ':' | '-' | '|'))
                    .trim();
                if rest.is_empty() {
                    Some(part_s.to_string())
                } else {
                    Some(format!("{part_s} | {rest}"))
                }
            } else {
                Some(format!("{part_s} | {act_s}"))
            }
        }
        (Some(part_s), None) => Some(part_s.to_string()),
        (None, Some(act_s)) => Some(act_s.to_string()),
        (None, None) => None,
    }
}

fn letterbox_for_state(state: &WorkbenchState, outer: Rect) -> Rect {
    letterbox_aspect(outer, active_video_aspect(state))
}

#[allow(clippy::too_many_arguments)]
fn paint_v0_viewport(
    state: &WorkbenchState,
    tl: &ChapterTimeline,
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

    let vp = letterbox_for_state(state, outer);
    state.v0.last_video_viewport_rect.set(Some(vp));
    let subtitle = state.current_shot_subtitle_text();

    // Strict 4-tier visual fallback chain:
    // 1. Final / Selected Video Take -> 2. First-Frame Still PNG -> 3. V5b Blocking PNG -> 4. Slate
    if let Some(frame) = state.current_proxy_frame().or_else(|| state.playback_hold_proxy_frame()) {
        blit_rgb_scaled(
            buf,
            width,
            height,
            vp,
            &frame.pixels,
            frame.width,
            frame.height,
        );
    } else if state.is_proxy_loading() {
        controls.pill(fs, swash, buf, width, height, vp[0] + 10.0, vp[1] + 8.0, i18n.t("video.loading_preview"), ACCENT_BLUE, color_from_argb(0xFFFF_FFFF));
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
        paint_v0_slate_card(state, shot, &subtitle, controls, fs, swash, buf, width, height, vp);
    }

    // Top-left overlay badge: <part> | <act> | <shot_id> | <local>/<dur> (g<G>)
    if let Some(shot) = state.current_shot() {
        let cur_g = state.current_global_frame();
        let dur = shot.duration_frames.max(1);
        let part_lbl = effective_shot_part_label(shot);
        let badge_txt = if let Some(prefix) =
            format_part_act_badge(part_lbl.as_deref(), shot.act_label.as_deref())
        {
            format!(
                "{prefix} | {} | {}/{dur} (g{cur_g})",
                shot.id, state.playhead_frame
            )
        } else {
            format!("{} | {}/{dur} (g{cur_g})", shot.id, state.playhead_frame)
        };
        let max_badge_w = (outer[2] - outer[0] - 24.0).max(100.0);
        let bw = (controls.width(fs, &badge_txt) + 16.0).min(max_badge_w);
        let br: Rect = [outer[0] + 8.0, outer[1] + 7.0, outer[0] + 8.0 + bw, outer[1] + 29.0];
        rect(
            buf,
            width,
            height,
            br[0] as i32,
            br[1] as i32,
            (br[2] - br[0]) as i32,
            22,
            0xFF10_1620,
        );
        rect_border(
            buf,
            width,
            height,
            br[0] as i32,
            br[1] as i32,
            (br[2] - br[0]) as i32,
            22,
            1,
            BORDER,
        );
        controls.text_styled(
            fs,
            swash,
            buf,
            width,
            height,
            br[0] + 7.0,
            br[1] + 3.0,
            (br[2] - 4.0) as i32,
            &badge_txt,
            true,
            82,
            color_from_argb(TEXT_PRIMARY),
        );
    }

    // Live bottom subtitle overlay inside viewport (with active speaker accent stripe)
    if !subtitle.is_empty() {
        let active_spk_col = state.current_shot().and_then(|shot| {
            active_shot_speaker_color(&state.project, shot, state.playhead_frame, i18n.active_code())
        });
        if state.prefs.cinema_subtitle {
            let pct = ((vp[3] - vp[1]) * 0.34).clamp(124.0, 138.0) as u16;
            controls.draw_cinema_subtitle(fs, swash, buf, width, height, vp, &subtitle, pct, 10.0, active_spk_col);
        } else {
            let sub_max_w = (outer[2] - outer[0] - 32.0).max(120.0);
            let (_, sub_h) = controls.measure_wrapped(fs, &subtitle, true, 96, sub_max_w);
            let box_h = (sub_h + 10.0).min((outer[3] - outer[1]) * 0.34).max(26.0);
            let sub_box: Rect = [outer[0] + 10.0, outer[3] - box_h - 6.0, outer[2] - 10.0, outer[3] - 6.0];
            let (sx, sy, sw, sh) = (sub_box[0] as i32, sub_box[1] as i32, (sub_box[2] - sub_box[0]) as i32, (sub_box[3] - sub_box[1]) as i32);
            rect(buf, width, height, sx, sy, sw, sh, 0xFF0A_0D13);
            rect_border(buf, width, height, sx, sy, sw, sh, 1, 0xFF28_3446);
            if let Some(spk_col) = active_spk_col { rect(buf, width, height, sx, sy, 4, sh, spk_col); }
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
    let _ = tl;
    controls.target(outer, Action::TogglePlay);
}

#[allow(clippy::too_many_arguments)]
fn paint_v0_slate_card(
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
        vp[0] + 8.0,
        vp[1] + 34.0,
        vp[2] - 8.0,
        (vp[3] - if subtitle.is_empty() { 10.0 } else { 44.0 }).max(vp[1] + 80.0),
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
    let sx = card[0] + 12.0;
    let max_w = (card[2] - sx - 12.0).max(80.0);
    let mut sy = card[1] + 10.0;

    let part_lbl = effective_shot_part_label(shot);
    let header_line = if let Some(prefix) =
        format_part_act_badge(part_lbl.as_deref(), shot.act_label.as_deref())
    {
        format!("{prefix}  |  {}", shot.id)
    } else {
        shot.id.clone()
    };
    controls.text_styled(
        fs,
        swash,
        buf,
        width,
        height,
        sx,
        sy,
        (card[2] - 10.0) as i32,
        &header_line,
        true,
        92,
        color_from_argb(ACCENT_AMBER),
    );
    sy += 22.0;

    controls.text_styled(
        fs,
        swash,
        buf,
        width,
        height,
        sx,
        sy,
        (card[2] - 10.0) as i32,
        &shot.title,
        true,
        104,
        color_from_argb(TEXT_PRIMARY),
    );
    sy += 24.0;

    let cleaned_dir = clean_user_facing_direction(&shot.direction);
    let dir_txt = if cleaned_dir.is_empty() {
        state.i18n.t("video.review.no_direction")
    } else {
        cleaned_dir.as_str()
    };
    let used = controls.text_wrapped(
        fs,
        swash,
        buf,
        width,
        height,
        sx,
        sy,
        max_w,
        (card[3] - 24.0).max(sy + 18.0),
        dir_txt,
        false,
        86,
        color_from_argb(TEXT_MUTED),
    );
    sy += used + 8.0;
    if !subtitle.is_empty() && sy + 18.0 < card[3] {
        controls.text_wrapped(
            fs,
            swash,
            buf,
            width,
            height,
            sx,
            sy,
            max_w,
            card[3] - 6.0,
            subtitle,
            false,
            88,
            color_from_argb(0xFFFF_E2A3),
        );
    }
}

#[allow(clippy::too_many_arguments)]
fn paint_v0_controls_rows(
    state: &WorkbenchState,
    tl: &ChapterTimeline,
    controls: &mut Controls,
    fs: &mut FontSystem,
    swash: &mut SwashCache,
    buf: &mut [u32],
    width: usize,
    height: usize,
    lx: f32,
    y0: f32,
    right_edge: f32,
    bottom_edge: f32,
) {
    let i18n = &state.i18n;
    let row_h = 26.0;
    let mut bx = lx;

    // Row 1: Play/Pause, -1f, +1f, Full/Shot/Range, [, ], 1x/1/2/1/4/1/8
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
        [bx, y0, bx + play_w, y0 + row_h],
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
        controls.button(
            fs,
            swash,
            buf,
            width,
            height,
            [bx, y0, bx + bw, y0 + row_h],
            lbl,
            SURFACE_ALT,
            color_from_argb(TEXT_PRIMARY),
            act,
        );
        bx += bw + 3.0;
    }
    bx += 3.0;

    let loop_code = state.review.review_loop_mode.code();
    for (raw_lbl, code) in [
        (i18n.t("video.review.badge_full"), 0u8),
        (i18n.t("video.review.badge_shot"), 1u8),
        (i18n.t("video.review.badge_range"), 2u8),
    ] {
        let active = loop_code == code;
        let lbl = if active { format!("{raw_lbl} [r]") } else { raw_lbl.to_string() };
        let bw = (controls.width(fs, &lbl) + 12.0).ceil().max(40.0);
        if bx + bw > right_edge {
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
            [bx, y0, bx + bw, y0 + row_h],
            &lbl,
            bg,
            color_from_argb(ink),
            Action::SetReviewLoopMode(code),
        );
        bx += bw + 2.0;
    }
    bx += 3.0;

    for (lbl, act) in [("[", Action::SetReviewRangeIn), ("]", Action::SetReviewRangeOut)] {
        let bw = 24.0;
        if bx + bw > right_edge {
            break;
        }
        controls.button(
            fs,
            swash,
            buf,
            width,
            height,
            [bx, y0, bx + bw, y0 + row_h],
            lbl,
            SURFACE_ALT,
            color_from_argb(TEXT_PRIMARY),
            act,
        );
        bx += bw + 2.0;
    }
    bx += 4.0;

    let spd_code = state.review.review_speed.code();
    for spd in PlaybackSpeed::ALL {
        let active = spd.code() == spd_code;
        let lbl = if active { format!("{} [v]", spd.label()) } else { spd.label().to_string() };
        let bw = (controls.width(fs, &lbl) + 10.0).ceil().max(28.0);
        if bx + bw > right_edge {
            break;
        }
        let bg = if active {
            ACCENT_PURPLE
        } else {
            SURFACE_ALT
        };
        controls.button(fs, swash, buf, width, height, [bx, y0, bx + bw, y0 + row_h], &lbl, bg, color_from_argb(TEXT_PRIMARY), Action::SetReviewSpeed(spd.code()));
        bx += bw + 2.0;
    }
    let tog_lbl = i18n.t("v0.subtitle.cinema_toggle");
    let tog_need = controls.width(fs, tog_lbl) * 0.84 + 48.0;
    let tog_on_row1 = bx + 4.0 + tog_need <= right_edge;
    if tog_on_row1 {
        controls.slide_toggle(fs, swash, buf, width, height, bx + 4.0, y0, row_h, tog_lbl, state.prefs.cinema_subtitle, Action::ToggleCinemaSubtitle);
    }

    // Row 2: Shot Characters toggle, Copy Ref, Jump input + Go, clock, active BGM (+ Cinema toggle fallback)
    let y1 = y0 + row_h + 5.0;
    if y1 + row_h > bottom_edge {
        return;
    }
    bx = lx;
    if !tog_on_row1 {
        let tw = controls.slide_toggle(fs, swash, buf, width, height, bx, y1, row_h, tog_lbl, state.prefs.cinema_subtitle, Action::ToggleCinemaSubtitle);
        bx += tw + 6.0;
    }
    let char_cnt = state
        .current_shot()
        .map(|s| s.sheet_ids.len())
        .unwrap_or(0);
    let chars_lbl = if char_cnt > 0 {
        let cs = char_cnt.to_string();
        i18n.tf("v0.shot_chars.btn_count", &[("count", &cs)])
    } else {
        i18n.t("v0.shot_chars.btn").to_string()
    };
    let chars_w = (controls.width(fs, &chars_lbl) + 14.0).ceil().max(86.0);
    controls.button(
        fs,
        swash,
        buf,
        width,
        height,
        [bx, y1, bx + chars_w, y1 + row_h],
        &chars_lbl,
        if state.v0.show_shot_chars {
            ACCENT_AMBER
        } else {
            SURFACE_ALT
        },
        color_from_argb(if state.v0.show_shot_chars {
            0xFF0A_0D12
        } else {
            TEXT_PRIMARY
        }),
        Action::ToggleV0ShotChars,
    );
    bx += chars_w + 4.0;

    let copy_lbl = i18n.t("video.review.copy_ref");
    let copy_w = (controls.width(fs, copy_lbl) + 12.0).ceil().max(76.0);
    controls.button(
        fs,
        swash,
        buf,
        width,
        height,
        [bx, y1, bx + copy_w, y1 + row_h],
        copy_lbl,
        STATUS_PASS,
        color_from_argb(0xFF0A_0D12),
        Action::CopyReviewRef,
    );
    bx += copy_w + 4.0;

    let expand_lbl = i18n.t("video.expand.open_btn");
    let expand_w = (controls.width(fs, expand_lbl) + 12.0).ceil().max(62.0);
    if bx + expand_w <= right_edge {
        controls.button(
            fs,
            swash,
            buf,
            width,
            height,
            [bx, y1, bx + expand_w, y1 + row_h],
            expand_lbl,
            SURFACE_ALT,
            color_from_argb(TEXT_PRIMARY),
            Action::ToggleVideoExpand,
        );
        bx += expand_w + 4.0;
    }

    let go_lbl = i18n.t("video.review.jump_btn");
    let go_w = (controls.width(fs, go_lbl) + 12.0).ceil().max(52.0);
    let avail_jump_w = right_edge - bx - go_w - 3.0;
    if avail_jump_w >= 68.0 {
        let jump_w = avail_jump_w.min(112.0);
        let focused = state.focused_text_input == Some(TextInputTarget::ReviewJumpInput);
        let jump_rect: Rect = [bx, y1, bx + jump_w, y1 + row_h];
        rect(
            buf,
            width,
            height,
            jump_rect[0] as i32,
            jump_rect[1] as i32,
            jump_w as i32,
            row_h as i32,
            if focused { 0xFF18_2234 } else { 0xFF0F_141E },
        );
        rect_border(
            buf,
            width,
            height,
            jump_rect[0] as i32,
            jump_rect[1] as i32,
            jump_w as i32,
            row_h as i32,
            if focused { 2 } else { 1 },
            if focused { ACCENT_BLUE } else { BORDER },
        );
        let (jump_cur, jump_sel) =
            state.text_cursor_for_paint(TextInputTarget::ReviewJumpInput, &state.review.review_jump_input);
        controls.paint_editable_text(
            fs, swash, buf, width, height,
            TextFieldPaint {
                target: TextInputTarget::ReviewJumpInput, box_rect: jump_rect, pad_x: 6.0, pad_y: 5.0,
                raw_text: &state.review.review_jump_input, unfocused_override: None,
                placeholder: i18n.t("video.review.jump_placeholder"), focused_prefix: None, focused,
                cursor_byte: jump_cur, affinity_before: state.text_cursor.affinity_before, selection: jump_sel, ime_preedit: state.ime_preedit.as_deref(),
                bold: false, size_pct: 78, multiline: false, text_ink: color_from_argb(TEXT_PRIMARY),
                placeholder_ink: color_from_argb(TEXT_MUTED), caret_color: ACCENT_BLUE,
                selection_bg: 0xFF26_4F78, register_hit: true,
            },
        );
        state.v0.review_jump_visible.set(Some(true));
        bx += jump_w + 3.0;

        controls.button(
            fs,
            swash,
            buf,
            width,
            height,
            [bx, y1, bx + go_w, y1 + row_h],
            go_lbl,
            ACCENT_BLUE,
            color_from_argb(TEXT_PRIMARY),
            Action::ApplyReviewJump,
        );
        bx += go_w + 8.0;
    }

    let fps_f = state.project.chapter.fps.max(1) as f64;
    let cur_sec = (state.current_global_frame() as f64) / fps_f;
    let tot_sec = (tl.total_frames() as f64) / fps_f;
    let clock_txt = format!("{} / {}", format_mm_ss(cur_sec), format_mm_ss(tot_sec));
    let clock_w = controls.text_styled(
        fs,
        swash,
        buf,
        width,
        height,
        bx,
        y1 + 5.0,
        (right_edge - 4.0) as i32,
        &clock_txt,
        true,
        82,
        color_from_argb(TEXT_PRIMARY),
    );
    bx += clock_w + 10.0;

    if bx + 48.0 < right_edge {
        let (_, bgm_lbl_opt, _) = state.active_v0_bgm_context();
        let bgm_txt = match bgm_lbl_opt {
            Some(lbl) => i18n.tf("v0.wave.music_prefix", &[("label", &lbl)]),
            None => i18n.t("v0.wave.no_music").to_string(),
        };
        controls.text_styled(
            fs,
            swash,
            buf,
            width,
            height,
            bx,
            y1 + 5.0,
            (right_edge - 4.0) as i32,
            &bgm_txt,
            false,
            80,
            color_from_argb(0xFFA9_AFBB),
        );
    }
}
