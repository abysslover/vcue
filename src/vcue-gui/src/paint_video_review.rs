//! V7 Continuous Chapter Review Player ("이어 보기 화면") UI components rendered inside
//! Tab `5. Video` (`paint_video.rs`):
//! 1. Full-chapter scrollable/clickable shot strip (color-coded readiness, handles 71+ shots)
//! 2. Prominent 0-based Frame HUD (`<shot_id> <local>/<dur> | Global <G>/<total>`)
//! 3. Continuous viewport with exact proxy frame -> first-frame PNG fallback -> dark slate card
//! 4. Proportional full-chapter scrub bar with cross-shot range highlight & global playhead
//! 5. Review transport bar (Play/Pause, -1f/+1f, Full/Shot/Range, 1x..1/8x, In/Out/Clear, Jump, Copy Ref)

use crate::paint_video_expand::{active_video_aspect, letterbox_aspect};
use crate::speaker_palette::active_shot_speaker_color;
use crate::state::{SeamLoopMode, WorkbenchState};
use cosmic_text::{FontSystem, SwashCache};
use vcue_core::{clean_user_facing_direction, ChapterTimeline, ReviewLoopMode};
use vcue_gui_primitives::{
    controls::{Action, Controls, FilePickerKind, Rect},
    pixels::{blit_rgb_scaled, color_from_argb, rect, rect_border},
    timeline_paint::format_frame_tc,
    wide, ACCENT_AMBER, ACCENT_BLUE, ACCENT_PURPLE, BORDER, STATUS_PASS, SURFACE_ALT, TEXT_MUTED,
    TEXT_PRIMARY,
};

fn truncate_ellipsis(text: &str, max_cols: usize) -> String {
    let mut cols = 0usize;
    let mut out = String::new();
    for ch in text.chars() {
        let w = if wide(ch) { 2 } else { 1 };
        if cols + w + 2 > max_cols {
            out.push_str("..");
            return out;
        }
        out.push(ch);
        cols += w;
    }
    out
}

/// Paint Row 1: Full-chapter scrollable shot strip with readiness color stripes + Import/Next buttons.
#[allow(clippy::too_many_arguments)]
pub(crate) fn paint_review_shot_strip(
    state: &WorkbenchState,
    tl: &ChapterTimeline,
    controls: &mut Controls,
    fs: &mut FontSystem,
    swash: &mut SwashCache,
    buf: &mut [u32],
    width: usize,
    height: usize,
    x0: f32,
    y: f32,
    right_edge: f32,
) -> f32 {
    let i18n = &state.i18n;
    let next_w = 118.0;
    let imp_w = 98.0;
    let count_lbl = format!(
        "{}/{}",
        if tl.is_empty() {
            0
        } else {
            state.selected_shot + 1
        },
        tl.len()
    );
    let count_w = (controls.width(fs, &count_lbl) + 14.0).clamp(44.0, 74.0);
    let right_reserved = next_w + imp_w + count_w + 18.0;
    let base_right_limit = (right_edge - right_reserved).max(x0 + 120.0);

    let chip_w = 96.0;
    let chip_step = chip_w + 4.0;
    let fit_without_scroll = (((base_right_limit - x0) / chip_step).floor() as usize).max(1);
    let need_scroll = tl.len() > fit_without_scroll;

    let mut sx = x0;
    let mut strip_right_limit = base_right_limit;
    if need_scroll {
        controls.button(
            fs,
            swash,
            buf,
            width,
            height,
            [sx, y, sx + 24.0, y + 26.0],
            "<",
            SURFACE_ALT,
            color_from_argb(TEXT_PRIMARY),
            Action::ScrollReviewStrip(-4),
        );
        sx += 28.0;
        strip_right_limit = (base_right_limit - 28.0).max(sx + chip_w);
    }

    let max_visible = (((strip_right_limit - sx) / chip_step).floor() as usize).max(1);
    let start_idx = if need_scroll {
        let sc = state.review.strip_scroll.min(tl.len().saturating_sub(1));
        if state.selected_shot < sc {
            state.selected_shot
        } else if state.selected_shot >= sc + max_visible {
            state.selected_shot.saturating_sub(max_visible - 1)
        } else {
            sc
        }
    } else {
        0
    };

    for span in tl.spans.iter().skip(start_idx).take(max_visible) {
        if sx + chip_w > strip_right_limit + 1.0 {
            break;
        }
        let active = span.shot_index == state.selected_shot;
        let readiness_col = if span.approved {
            STATUS_PASS
        } else if span.has_video {
            ACCENT_BLUE
        } else if span.has_first_frame {
            ACCENT_AMBER
        } else {
            0xFF47_5569
        };
        let fill_col = if active { 0xFF1D_4ED8 } else { SURFACE_ALT };
        let r: Rect = [sx, y, sx + chip_w, y + 26.0];
        rect(
            buf,
            width,
            height,
            r[0] as i32,
            r[1] as i32,
            chip_w as i32,
            26,
            fill_col,
        );
        rect(
            buf,
            width,
            height,
            r[0] as i32,
            r[1] as i32,
            4,
            26,
            readiness_col,
        );
        rect_border(
            buf,
            width,
            height,
            r[0] as i32,
            r[1] as i32,
            chip_w as i32,
            26,
            if active { 2 } else { 1 },
            if active { TEXT_PRIMARY } else { BORDER },
        );
        let dot_parts: Vec<&str> = span.shot_id.split('.').collect();
        let short_id = if dot_parts.len() >= 2 {
            format!("{}.{}", dot_parts[dot_parts.len() - 2], dot_parts[dot_parts.len() - 1])
        } else {
            span.shot_id.clone()
        };
        let label = truncate_ellipsis(&format!("#{} {short_id}", span.shot_index + 1), 12);
        controls.text_styled(
            fs,
            swash,
            buf,
            width,
            height,
            r[0] + 8.0,
            r[1] + 5.0,
            (r[2] - 3.0) as i32,
            &label,
            active,
            82,
            color_from_argb(TEXT_PRIMARY),
        );
        controls.target(r, Action::SelectShot(span.shot_index));
        sx += chip_step;
    }

    if need_scroll {
        controls.button(
            fs,
            swash,
            buf,
            width,
            height,
            [strip_right_limit + 2.0, y, strip_right_limit + 26.0, y + 26.0],
            ">",
            SURFACE_ALT,
            color_from_argb(TEXT_PRIMARY),
            Action::ScrollReviewStrip(4),
        );
    }

    let next_x = right_edge - next_w;
    let imp_x = next_x - imp_w - 6.0;
    let cnt_x = imp_x - count_w - 6.0;
    controls.pill(
        fs,
        swash,
        buf,
        width,
        height,
        cnt_x,
        y + 3.0,
        &count_lbl,
        0xFF15_1D2A,
        color_from_argb(TEXT_PRIMARY),
    );
    controls.button(
        fs,
        swash,
        buf,
        width,
        height,
        [imp_x, y, imp_x + imp_w, y + 26.0],
        i18n.t("video.import_video"),
        SURFACE_ALT,
        color_from_argb(TEXT_PRIMARY),
        Action::OpenFilePicker(FilePickerKind::VideoMp4),
    );
    controls.button(
        fs,
        swash,
        buf,
        width,
        height,
        [next_x, y, next_x + next_w, y + 26.0],
        i18n.t("stepper.next_export"),
        STATUS_PASS,
        color_from_argb(0xFF0A_0D12),
        Action::NextWorkflowStep,
    );

    y + 30.0
}

/// Paint Row 2: Prominent 0-based Frame HUD (`<shot_id> <local>/<dur> | Global <G>/<total>`)
/// plus active take ID, speed badge, and loop mode badge.
#[allow(clippy::too_many_arguments)]
pub(crate) fn paint_review_frame_hud(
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
    let h = 34.0;
    let x0 = bounds[0];
    let y0 = bounds[1];
    let w = (bounds[2] - bounds[0]).max(200.0);

    rect(buf, width, height, x0 as i32, y0 as i32, w as i32, h as i32, 0xFF0D_1420);
    rect(buf, width, height, x0 as i32, y0 as i32, 4, h as i32, ACCENT_BLUE);
    rect_border(buf, width, height, x0 as i32, y0 as i32, w as i32, h as i32, 1, BORDER);

    let cur_g = state.current_global_frame();
    let total_g = tl.total_frames();
    let fps = state.project.chapter.fps.max(1);
    let (shot_id, dur, take_lbl) = if let Some(shot) = state.current_shot() {
        let take = state
            .active_preview_take()
            .map(|t| t.id.as_str())
            .unwrap_or("none");
        (shot.id.as_str(), shot.duration_frames.max(1), take)
    } else {
        ("none", 0, "none")
    };

    let hud_main = format!(
        "{shot_id}  {}/{dur}  |  Global {cur_g}/{total_g}  ({})",
        state.playhead_frame,
        format_frame_tc(cur_g, fps)
    );

    let speed_lbl = state.review.review_speed.label();
    let (loop_lbl, loop_bg, loop_ink) = match state.review.review_loop_mode {
        ReviewLoopMode::Chapter => (i18n.t("video.review.badge_full"), ACCENT_BLUE, TEXT_PRIMARY),
        ReviewLoopMode::CurrentShot => {
            (i18n.t("video.review.badge_shot"), ACCENT_PURPLE, TEXT_PRIMARY)
        }
        ReviewLoopMode::Range { .. } => {
            (i18n.t("video.review.badge_range"), ACCENT_AMBER, 0xFF0A_0D12)
        }
    };
    let take_short = truncate_ellipsis(take_lbl, 16);
    let take_pill_lbl = format!("take: {take_short}");

    // Measure badges from right edge so HUD readout never overlaps badges.
    let loop_w = (controls.width(fs, loop_lbl) + 18.0).ceil();
    let spd_w = (controls.width(fs, speed_lbl) + 18.0).ceil();
    let take_w = (controls.width(fs, &take_pill_lbl) + 18.0).ceil();
    let badges_total = loop_w + spd_w + take_w + 22.0;
    let text_clip = (bounds[2] - badges_total - 6.0).max(x0 + 180.0) as i32;

    controls.text_styled(
        fs,
        swash,
        buf,
        width,
        height,
        x0 + 12.0,
        y0 + 7.0,
        text_clip,
        &hud_main,
        true,
        108,
        color_from_argb(TEXT_PRIMARY),
    );

    let mut rx = bounds[2] - 6.0;
    rx -= loop_w;
    controls.pill(
        fs,
        swash,
        buf,
        width,
        height,
        rx,
        y0 + 7.0,
        loop_lbl,
        loop_bg,
        color_from_argb(loop_ink),
    );
    rx -= spd_w + 5.0;
    controls.pill(
        fs,
        swash,
        buf,
        width,
        height,
        rx,
        y0 + 7.0,
        speed_lbl,
        if state.review.review_speed.is_realtime() {
            SURFACE_ALT
        } else {
            ACCENT_AMBER
        },
        color_from_argb(if state.review.review_speed.is_realtime() {
            TEXT_PRIMARY
        } else {
            0xFF0A_0D12
        }),
    );
    rx -= take_w + 5.0;
    if rx > x0 + 220.0 {
        controls.pill(
            fs,
            swash,
            buf,
            width,
            height,
            rx,
            y0 + 7.0,
            &take_pill_lbl,
            0xFF15_1D2A,
            color_from_argb(TEXT_PRIMARY),
        );
    }

    y0 + h + 6.0
}

/// Paint continuous viewport: exact proxy frame -> approved/selected first-frame PNG -> dark slate card.
#[allow(clippy::too_many_arguments)]
pub(crate) fn paint_review_viewport(
    state: &WorkbenchState,
    tl: &ChapterTimeline,
    controls: &mut Controls,
    fs: &mut FontSystem,
    swash: &mut SwashCache,
    buf: &mut [u32],
    width: usize,
    height: usize,
    preview_rect: Rect,
) {
    let i18n = &state.i18n;
    let pw = (preview_rect[2] - preview_rect[0]).max(40.0);
    let ph = (preview_rect[3] - preview_rect[1]).max(40.0);
    rect(
        buf,
        width,
        height,
        preview_rect[0] as i32,
        preview_rect[1] as i32,
        pw as i32,
        ph as i32,
        0xFF0A_0D12,
    );

    let vp = letterbox_aspect(preview_rect, active_video_aspect(state));
    state.v0.last_video_viewport_rect.set(Some(vp));

    if let Some(frame) = state
        .current_proxy_frame()
        .or_else(|| state.playback_hold_proxy_frame())
    {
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
        controls.pill(
            fs,
            swash,
            buf,
            width,
            height,
            vp[0] + 10.0,
            vp[1] + 8.0,
            i18n.t("video.loading_preview"),
            ACCENT_BLUE,
            color_from_argb(0xFFFF_FFFF),
        );
    } else if let Some(ff_frame) = state.current_review_fallback_first_frame() {
        blit_rgb_scaled(
            buf,
            width,
            height,
            vp,
            &ff_frame.pixels,
            ff_frame.width,
            ff_frame.height,
        );
        controls.pill(
            fs,
            swash,
            buf,
            width,
            height,
            vp[0] + 10.0,
            vp[1] + 8.0,
            i18n.t("video.review.first_frame_badge"),
            ACCENT_AMBER,
            color_from_argb(0xFF0A_0D12),
        );
    } else if let Some(blk_frame) = state.current_v0_fallback_blocking_frame() {
        blit_rgb_scaled(
            buf,
            width,
            height,
            vp,
            &blk_frame.pixels,
            blk_frame.width,
            blk_frame.height,
        );
        controls.pill(
            fs,
            swash,
            buf,
            width,
            height,
            vp[0] + 10.0,
            vp[1] + 8.0,
            i18n.t("v0.viewport.blocking_badge"),
            0xFF2D_4768,
            color_from_argb(TEXT_PRIMARY),
        );
    } else if let Some(shot) = state.current_shot() {
        // Crisp dark slate fallback card for shots with neither video take nor first-frame PNG
        let pad = 16.0;
        let card: Rect = [
            preview_rect[0] + pad,
            preview_rect[1] + pad,
            preview_rect[2] - pad,
            preview_rect[3] - 36.0,
        ];
        rect(
            buf,
            width,
            height,
            card[0] as i32,
            card[1] as i32,
            (card[2] - card[0]).max(20.0) as i32,
            (card[3] - card[1]).max(20.0) as i32,
            0xFF12_1926,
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
        let mut sy = card[1] + 10.0;
        let sx = card[0] + 14.0;
        let b1 = controls.pill(
            fs,
            swash,
            buf,
            width,
            height,
            sx,
            sy,
            i18n.t("video.review.slate_badge"),
            SURFACE_ALT,
            color_from_argb(TEXT_PRIMARY),
        );
        controls.pill(
            fs,
            swash,
            buf,
            width,
            height,
            sx + b1 + 8.0,
            sy,
            &shot.id,
            ACCENT_BLUE,
            color_from_argb(TEXT_PRIMARY),
        );
        sy += 28.0;
        controls.text_styled(
            fs,
            swash,
            buf,
            width,
            height,
            sx,
            sy,
            (card[2] - 14.0) as i32,
            &shot.title,
            true,
            115,
            color_from_argb(TEXT_PRIMARY),
        );
        sy += 26.0;
        let cleaned_dir = clean_user_facing_direction(&shot.direction);
        let dir_txt = if cleaned_dir.is_empty() {
            i18n.t("video.review.no_direction")
        } else {
            cleaned_dir.as_str()
        };
        let used_h = controls.text_wrapped(
            fs,
            swash,
            buf,
            width,
            height,
            sx,
            sy,
            (card[2] - sx - 14.0).max(80.0),
            (card[3] - 32.0).max(sy + 20.0),
            dir_txt,
            false,
            90,
            color_from_argb(TEXT_MUTED),
        );
        let counter_y = (sy + used_h + 10.0).min(card[3] - 28.0);
        let cur_g = state.current_global_frame();
        let ctr = format!(
            "Frame {} / {}f   |   Global {} / {}",
            state.playhead_frame,
            shot.duration_frames.max(1),
            cur_g,
            tl.total_frames()
        );
        controls.text_styled(
            fs,
            swash,
            buf,
            width,
            height,
            sx,
            counter_y,
            (card[2] - 14.0) as i32,
            &ctr,
            true,
            100,
            color_from_argb(ACCENT_AMBER),
        );
    }

    rect_border(
        buf,
        width,
        height,
        preview_rect[0] as i32,
        preview_rect[1] as i32,
        pw as i32,
        ph as i32,
        1,
        BORDER,
    );

    if state.prefs.cinema_subtitle {
        let subtitle = state.current_shot_subtitle_text();
        if !subtitle.is_empty() {
            let active_spk_col = state.current_shot().and_then(|shot| {
                active_shot_speaker_color(&state.project, shot, state.playhead_frame, i18n.active_code())
            });
            let pct = ((vp[3] - vp[1]) * 0.36).clamp(116.0, 128.0) as u16;
            controls.draw_cinema_subtitle(fs, swash, buf, width, height, vp, &subtitle, pct, 36.0, active_spk_col);
        }
    }

    // Bottom-left overlay pills inside viewport (Take tag + local 0-based frame + seam status)
    let cur_tid = state.compare_take_id.as_deref().unwrap_or("");
    let is_selected_take = state
        .current_shot()
        .and_then(|s| s.selected_take_id.as_deref())
        == Some(cur_tid);
    let cand_pos = state.active_repair_for_shot().and_then(|r| {
        r.candidate_take_ids
            .iter()
            .position(|id| id == cur_tid)
            .map(|p| p + 1)
    });
    let take_tag = if cur_tid.is_empty() || state.project.take(cur_tid).is_none() {
        i18n.t("plan.badge.missing_take").to_string()
    } else if is_selected_take {
        i18n.tf("video.take_base", &[("id", cur_tid)])
    } else if let Some(n) = cand_pos {
        let ns = n.to_string();
        i18n.tf("video.take_cand", &[("n", &ns), ("id", cur_tid)])
    } else {
        i18n.tf("video.take_preview", &[("id", cur_tid)])
    };
    let mut ox = preview_rect[0] + 10.0;
    let oy = preview_rect[3] - 26.0;
    ox += controls.pill(
        fs,
        swash,
        buf,
        width,
        height,
        ox,
        oy,
        &take_tag,
        0xFF15_1D2A,
        color_from_argb(TEXT_PRIMARY),
    ) + 6.0;

    let fps = state.project.chapter.fps.max(1);
    let total = state.current_shot_frames();
    let tc = format!(
        "{}f / {} ({})",
        state.playhead_frame,
        total,
        format_frame_tc(state.playhead_frame, fps)
    );
    ox += controls.pill(
        fs,
        swash,
        buf,
        width,
        height,
        ox,
        oy,
        &tc,
        0xFF15_1D2A,
        color_from_argb(TEXT_PRIMARY),
    ) + 6.0;

    match state.seam_loop {
        SeamLoopMode::Before { .. } => {
            let lbl = if state.seam_loop_revolutions >= 1 {
                i18n.t("video.loop_before_ok")
            } else {
                i18n.t("video.loop_before_ing")
            };
            controls.pill(
                fs,
                swash,
                buf,
                width,
                height,
                ox,
                oy,
                lbl,
                if state.seam_loop_revolutions >= 1 {
                    STATUS_PASS
                } else {
                    ACCENT_BLUE
                },
                color_from_argb(if state.seam_loop_revolutions >= 1 {
                    0xFF0A_0D12
                } else {
                    TEXT_PRIMARY
                }),
            );
        }
        SeamLoopMode::After { .. } => {
            let lbl = if state.seam_loop_revolutions >= 1 {
                i18n.t("video.loop_after_ok")
            } else {
                i18n.t("video.loop_after_ing")
            };
            controls.pill(
                fs,
                swash,
                buf,
                width,
                height,
                ox,
                oy,
                lbl,
                if state.seam_loop_revolutions >= 1 {
                    STATUS_PASS
                } else {
                    ACCENT_AMBER
                },
                color_from_argb(0xFF0A_0D12),
            );
        }
        SeamLoopMode::None => {}
    }
}
