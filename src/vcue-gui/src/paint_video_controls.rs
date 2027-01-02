//! V7 Continuous Chapter Review Player scrub bar & control bar rows (split cleanly
//! from `paint_video_review.rs` so every Rust file stays well under 800 lines).

use crate::state::WorkbenchState;
use cosmic_text::{FontSystem, SwashCache};
use vcue_core::{ChapterTimeline, PlaybackSpeed};
use vcue_gui_primitives::{
    controls::{Action, Controls, Rect, TextFieldPaint, TextInputTarget},
    pixels::{color_from_argb, rect, rect_border, vline},
    ACCENT_AMBER, ACCENT_BLUE, ACCENT_PURPLE, BORDER, STATUS_FAIL, STATUS_PASS, SURFACE_ALT,
    TEXT_MUTED, TEXT_PRIMARY,
};

/// Paint proportional full-chapter scrub bar showing all shots, active cross-shot range highlight,
/// and global playhead cursor.
#[allow(clippy::too_many_arguments)]
pub(crate) fn paint_chapter_scrub_bar(
    state: &WorkbenchState,
    tl: &ChapterTimeline,
    controls: &mut Controls,
    fs: &mut FontSystem,
    swash: &mut SwashCache,
    buf: &mut [u32],
    width: usize,
    height: usize,
    bounds: Rect,
) -> f32 {
    let i18n = &state.i18n;
    let bar_h = 34.0;
    let r: Rect = [bounds[0], bounds[1], bounds[2], bounds[1] + bar_h];
    let bw = (r[2] - r[0]).max(100.0);

    rect(buf, width, height, r[0] as i32, r[1] as i32, bw as i32, bar_h as i32, 0xFF10_151F);
    rect_border(buf, width, height, r[0] as i32, r[1] as i32, bw as i32, bar_h as i32, 1, BORDER);

    let inner_x0 = r[0] + 6.0;
    let inner_x1 = r[2] - 6.0;
    let inner_w = (inner_x1 - inner_x0).max(1.0);
    let total = tl.total_frames().max(1);
    let total_f = total as f32;
    controls.global_scrub_zone(r, inner_x0, inner_x1, total);

    let x_of = |g: u32| inner_x0 + (g.min(total) as f32 / total_f) * inner_w;
    let track_y = (r[1] + 18.0) as i32;
    let track_h = 11;

    for span in &tl.spans {
        let sx0 = x_of(span.global_start);
        let sx1 = x_of(span.global_end_excl);
        let sw = ((sx1 - sx0).round() as i32).max(1);
        let active = span.shot_index == state.selected_shot;
        let col = if active {
            0xFF25_63EB
        } else if span.approved {
            0xFF15_803D
        } else if span.has_video {
            0xFF1E_3A8A
        } else if span.has_first_frame {
            0xFF92_400E
        } else {
            0xFF26_2F3F
        };
        rect(buf, width, height, sx0 as i32, track_y, sw, track_h, col);
        if span.shot_index > 0 {
            vline(buf, width, height, sx0 as i32, track_y, track_h, 0xFF0A_0D12);
        }
    }

    if let Some((rs, re)) = state.active_review_range() {
        let rx0 = x_of(rs);
        let rx1 = x_of(re.saturating_add(1).min(total));
        let rw = ((rx1 - rx0).round() as i32).max(4);
        rect(buf, width, height, rx0 as i32, track_y - 2, rw, track_h + 4, 0x88F5_9E0B);
        rect_border(buf, width, height, rx0 as i32, track_y - 2, rw, track_h + 4, 1, ACCENT_AMBER);
    }

    let cur_g = state.current_global_frame();
    let ph_x = x_of(cur_g) as i32;
    rect(buf, width, height, ph_x - 1, (r[1] + 14.0) as i32, 2, 18, STATUS_FAIL);
    rect(buf, width, height, ph_x - 3, (r[1] + 14.0) as i32, 6, 4, STATUS_FAIL);

    let shots_s = tl.len().to_string();
    let g_s = cur_g.to_string();
    let t_s = tl.total_frames().to_string();
    let range_s = match state.active_review_range() {
        Some((s, e)) => {
            let ss = s.to_string();
            let es = e.to_string();
            i18n.tf("video.review.range_fmt", &[("s", &ss), ("e", &es)])
        }
        None => i18n.t("video.review.range_none").to_string(),
    };
    let caption = i18n.tf(
        "video.review.chapter_bar_hint",
        &[("shots", &shots_s), ("g", &g_s), ("total", &t_s), ("range", &range_s)],
    );
    controls.text_styled(
        fs, swash, buf, width, height, r[0] + 8.0, r[1] + 2.0, (r[2] - 8.0) as i32,
        &caption, false, 78, color_from_argb(TEXT_MUTED),
    );

    r[3] + 5.0
}

/// Paint Review Control Bar Rows 1 & 2:
/// - Row 1: Play/Pause, -1f, +1f, Full/Shot/Range, 1x/1/2/1/4/1/8, Mark Defect
/// - Row 2: In [, Out ], Clear, Jump text input + Go, Copy Ref, Undo/Redo/Save
#[allow(clippy::too_many_arguments)]
pub(crate) fn paint_review_control_bars(
    state: &WorkbenchState,
    controls: &mut Controls,
    fs: &mut FontSystem,
    swash: &mut SwashCache,
    buf: &mut [u32],
    width: usize,
    height: usize,
    lx: f32,
    mut y: f32,
    right_edge: f32,
) -> f32 {
    let i18n = &state.i18n;
    let play_lbl = if state.playing {
        i18n.t("video.pause")
    } else {
        i18n.t("video.play")
    };
    let mut bx = lx;
    let row_h = 28.0;
    let play_w = (controls.width(fs, play_lbl) + 10.0).ceil().max(76.0);
    let back_lbl = i18n.t("video.step_back");
    let fwd_lbl = i18n.t("video.step_fwd");
    let back_w = (controls.width(fs, back_lbl) + 9.0).ceil().max(38.0);
    let fwd_w = (controls.width(fs, fwd_lbl) + 9.0).ceil().max(38.0);
    let transport: [(&str, f32, u32, u32, Action); 3] = [
        (play_lbl, play_w, ACCENT_BLUE, TEXT_PRIMARY, Action::TogglePlay),
        (back_lbl, back_w, SURFACE_ALT, TEXT_PRIMARY, Action::StepFrame(-1)),
        (fwd_lbl, fwd_w, SURFACE_ALT, TEXT_PRIMARY, Action::StepFrame(1)),
    ];
    for (lbl, bw, bg, ink, act) in transport {
        controls.button(
            fs, swash, buf, width, height, [bx, y, bx + bw, y + row_h], lbl, bg,
            color_from_argb(ink), act,
        );
        bx += bw + 4.0;
    }
    bx += 4.0;

    let use_compact_loop = (right_edge - lx) < 980.0;
    let loop_code = state.review.review_loop_mode.code();
    let loop_btns: [(&str, u8); 3] = if use_compact_loop {
        [
            (i18n.t("video.review.badge_full"), 0),
            (i18n.t("video.review.badge_shot"), 1),
            (i18n.t("video.review.badge_range"), 2),
        ]
    } else {
        [
            (i18n.t("video.review.full_chapter"), 0),
            (i18n.t("video.review.loop_shot"), 1),
            (i18n.t("video.review.loop_range"), 2),
        ]
    };
    for (raw_lbl, code) in loop_btns {
        let active = loop_code == code;
        let lbl = if active { format!("{raw_lbl} [r]") } else { raw_lbl.to_string() };
        let bw = (controls.width(fs, &lbl) + 10.0).ceil().max(40.0);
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
            fs, swash, buf, width, height, [bx, y, bx + bw, y + row_h], &lbl, bg,
            color_from_argb(ink), Action::SetReviewLoopMode(code),
        );
        bx += bw + 2.0;
    }
    bx += 3.0;

    let spd_code = state.review.review_speed.code();
    for spd in PlaybackSpeed::ALL {
        let active = spd.code() == spd_code;
        let lbl = if active { format!("{} [v]", spd.label()) } else { spd.label().to_string() };
        let bw = (controls.width(fs, &lbl) + 9.0).ceil().max(30.0);
        if bx + bw > right_edge {
            break;
        }
        let bg = if active { ACCENT_PURPLE } else { SURFACE_ALT };
        controls.button(
            fs, swash, buf, width, height, [bx, y, bx + bw, y + row_h], &lbl, bg,
            color_from_argb(TEXT_PRIMARY), Action::SetReviewSpeed(spd.code()),
        );
        bx += bw + 2.0;
    }
    bx += 4.0;

    let mark_lbl = i18n.t("video.mark_defect");
    let mark_w = (controls.width(fs, mark_lbl) + 12.0).ceil();
    if bx + mark_w <= right_edge {
        controls.button(
            fs, swash, buf, width, height, [bx, y, bx + mark_w, y + row_h],
            mark_lbl, ACCENT_AMBER, color_from_argb(0xFF0A_0D12), Action::MarkHere,
        );
        bx += mark_w + 5.0;
    }
    let tog_lbl = i18n.t("v0.subtitle.cinema_toggle");
    let tog_need = controls.width(fs, tog_lbl) * 0.84 + 42.0;
    let tog_on_row1 = bx + tog_need <= right_edge;
    if tog_on_row1 {
        controls.slide_toggle(
            fs, swash, buf, width, height, bx, y, row_h,
            tog_lbl, state.prefs.cinema_subtitle, Action::ToggleCinemaSubtitle,
        );
    }

    // Row 2: Range In/Out/Clear, Jump input + Go, Copy Ref, Undo/Redo/Save (+ Cinema toggle fallback)
    y += row_h + 5.0;
    bx = lx;
    if !tog_on_row1 {
        let tw = controls.slide_toggle(
            fs, swash, buf, width, height, bx, y, row_h,
            tog_lbl, state.prefs.cinema_subtitle, Action::ToggleCinemaSubtitle,
        );
        bx += tw + 5.0;
    }
    let range_btns: [(&str, Action); 3] = [
        (i18n.t("video.review.set_in"), Action::SetReviewRangeIn),
        (i18n.t("video.review.set_out"), Action::SetReviewRangeOut),
        (i18n.t("video.review.clear_range"), Action::ClearReviewRange),
    ];
    for (lbl, act) in range_btns {
        let bw = (controls.width(fs, lbl) + 9.0).ceil().max(32.0);
        controls.button(
            fs, swash, buf, width, height, [bx, y, bx + bw, y + row_h], lbl, SURFACE_ALT,
            color_from_argb(TEXT_PRIMARY), act,
        );
        bx += bw + 2.0;
    }
    bx += 2.0;

    let expand_lbl = i18n.t("video.expand.open_btn");
    let expand_w = (controls.width(fs, expand_lbl) + 9.0).ceil().max(52.0);
    if bx + expand_w <= right_edge {
        controls.button(
            fs, swash, buf, width, height, [bx, y, bx + expand_w, y + row_h],
            expand_lbl, SURFACE_ALT, color_from_argb(TEXT_PRIMARY),
            Action::ToggleVideoExpand,
        );
        bx += expand_w + 2.0;
    }

    let go_lbl = i18n.t("video.review.jump_btn");
    let go_w = (controls.width(fs, go_lbl) + 9.0).ceil().max(44.0);
    let avail_jump_w = right_edge - bx - go_w - 2.0;
    let copy_lbl = i18n.t("video.review.copy_ref");
    let copy_w = (controls.width(fs, copy_lbl) + 9.0).ceil().max(64.0);
    let edit_btns: [(&str, Action); 3] = [
        (i18n.t("video.undo"), Action::Undo),
        (i18n.t("video.redo"), Action::Redo),
        (i18n.t("video.save"), Action::SaveTimeline),
    ];
    let edit_need: f32 = edit_btns
        .iter()
        .map(|(l, _)| (controls.width(fs, l) + 9.0).ceil().max(50.0) + 2.0)
        .sum();
    let max_jump_w = (avail_jump_w - copy_w - edit_need - 8.0).clamp(68.0, 132.0);
    if avail_jump_w >= 68.0 {
        let jump_w = avail_jump_w.min(max_jump_w);
        let focused = state.focused_text_input == Some(TextInputTarget::ReviewJumpInput);
        let jump_rect: Rect = [bx, y, bx + jump_w, y + row_h];
        rect(
            buf, width, height, jump_rect[0] as i32, jump_rect[1] as i32, jump_w as i32,
            row_h as i32, if focused { 0xFF18_2234 } else { 0xFF0F_141E },
        );
        rect_border(
            buf, width, height, jump_rect[0] as i32, jump_rect[1] as i32, jump_w as i32,
            row_h as i32, if focused { 2 } else { 1 }, if focused { ACCENT_BLUE } else { BORDER },
        );
        let (jump_cur, jump_sel) = state.text_cursor_for_paint(
            TextInputTarget::ReviewJumpInput,
            &state.review.review_jump_input,
        );
        controls.paint_editable_text(
            fs, swash, buf, width, height,
            TextFieldPaint {
                target: TextInputTarget::ReviewJumpInput, box_rect: jump_rect, pad_x: 7.0, pad_y: 6.0,
                raw_text: &state.review.review_jump_input, unfocused_override: None,
                placeholder: i18n.t("video.review.jump_placeholder"), focused_prefix: None, focused,
                cursor_byte: jump_cur, affinity_before: state.text_cursor.affinity_before, selection: jump_sel, ime_preedit: state.ime_preedit.as_deref(),
                bold: false, size_pct: 82, multiline: false, text_ink: color_from_argb(TEXT_PRIMARY),
                placeholder_ink: color_from_argb(TEXT_MUTED), caret_color: ACCENT_BLUE,
                selection_bg: 0xFF26_4F78, register_hit: true,
            },
        );
        state.v0.review_jump_visible.set(Some(true));
        bx += jump_w + 3.0;

        controls.button(
            fs, swash, buf, width, height, [bx, y, bx + go_w, y + row_h],
            go_lbl, ACCENT_BLUE, color_from_argb(TEXT_PRIMARY),
            Action::ApplyReviewJump,
        );
        bx += go_w + 5.0;
    }

    if bx + copy_w <= right_edge {
        controls.button(
            fs, swash, buf, width, height, [bx, y, bx + copy_w, y + row_h],
            copy_lbl, STATUS_PASS, color_from_argb(0xFF0A_0D12),
            Action::CopyReviewRef,
        );
        bx += copy_w + 3.0;
    }

    for (lbl, act) in edit_btns {
        let bw = (controls.width(fs, lbl) + 9.0).ceil().max(50.0);
        if bx + bw > right_edge {
            break;
        }
        controls.button(
            fs, swash, buf, width, height, [bx, y, bx + bw, y + row_h], lbl, SURFACE_ALT,
            color_from_argb(TEXT_PRIMARY), act,
        );
        bx += bw + 2.0;
    }

    y + row_h + 6.0
}
