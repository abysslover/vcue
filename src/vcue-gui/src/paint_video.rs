//! Tab 4 (`4. Video` - Core 1-Shot Repair UX):
//! - Top-Left: Real 672x384 proxy video preview canvas (`blit_rgb_scaled`) with Take/frame/loop pills
//! - Transport Bar: Play/Pause, -1f/+1f, Mark Defect, Undo/Redo, Save, Next: Export ->
//! - Timeline Bar: clickable scrub bar with defect span (amber) + active branch replacement span
//!   + draggable start/end handles
//! - Right Panel: Guided 4-Step Repair Drawer (`paint_video_drawer`)

use crate::paint::paint_panel;
use crate::paint_video_drawer::paint_repair_drawer;
use crate::paint_video_first_frame::{paint_first_frame_strip, FIRST_FRAME_STRIP_H};
use crate::state::{SeamLoopMode, WorkbenchState};
use cosmic_text::{FontSystem, SwashCache};
use vcue_gui_primitives::{
    controls::{Action, Controls, FilePickerKind, Rect},
    pixels::{blit_rgb_scaled, color_from_argb, rect, rect_border, vline},
    timeline_paint::format_frame_tc,
    wide, ACCENT_AMBER, ACCENT_BLUE, ACCENT_PURPLE, BORDER, STATUS_FAIL, STATUS_LOCKED,
    STATUS_LOOK, STATUS_PASS, SURFACE_ALT, TEXT_MUTED, TEXT_PRIMARY,
};
use vcue_model::ShotTierStatus;

fn truncate_ellipsis(text: &str, max_cols: usize) -> String {
    let mut cols = 0usize;
    let mut out = String::new();
    for ch in text.chars() {
        let w = if wide(ch) { 2 } else { 1 };
        if cols + w + 3 > max_cols {
            out.push_str("...");
            return out;
        }
        out.push(ch);
        cols += w;
    }
    out
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn paint_video_tab(
    state: &WorkbenchState,
    controls: &mut Controls,
    fs: &mut FontSystem,
    swash: &mut SwashCache,
    buf: &mut [u32],
    width: usize,
    height: usize,
    bounds: Rect,
) {
    let gap = 12.0;
    let total_w = bounds[2] - bounds[0];
    let right_w = (total_w * 0.36).clamp(390.0, 490.0);
    let left: Rect = [bounds[0], bounds[1], bounds[2] - right_w - gap, bounds[3]];
    let right: Rect = [left[2] + gap, bounds[1], bounds[2], bounds[3]];

    paint_panel(buf, width, height, left);
    paint_panel(buf, width, height, right);

    paint_preview_and_timeline(state, controls, fs, swash, buf, width, height, left);
    paint_repair_drawer(state, controls, fs, swash, buf, width, height, right);
}

#[allow(clippy::too_many_arguments)]
fn paint_preview_and_timeline(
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
    let lx = bounds[0] + 12.0;
    let lw = (bounds[2] - bounds[0] - 24.0).max(200.0);
    let mut y = bounds[1] + 10.0;

    let next_w = 124.0;
    let imp_w = 104.0;
    let shots = state.ordered_shots();
    let base_right_limit = bounds[2] - next_w - imp_w - 22.0;
    let bw = 110.0;
    let tab_step = bw + 4.0;
    let fit_without_scroll = (((base_right_limit - lx) / tab_step).floor() as usize).max(1);
    let need_scroll = shots.len() > fit_without_scroll;

    let mut sx = lx;
    let mut tabs_right_limit = base_right_limit;
    if need_scroll {
        controls.button(
            fs,
            swash,
            buf,
            width,
            height,
            [sx, y, sx + 26.0, y + 26.0],
            "<",
            SURFACE_ALT,
            color_from_argb(TEXT_PRIMARY),
            Action::ScrollShotList(-1),
        );
        sx += 30.0;
        tabs_right_limit = base_right_limit - 30.0;
    }

    let max_visible = (((tabs_right_limit - sx) / tab_step).floor() as usize).max(1);
    let start_idx = if need_scroll {
        let sc = state.shot_scroll.min(shots.len().saturating_sub(1));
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

    for (idx, shot) in shots.iter().enumerate().skip(start_idx) {
        let active = idx == state.selected_shot;
        if sx + bw > tabs_right_limit {
            break;
        }
        let short_title = truncate_ellipsis(&format!("#{} {}", idx + 1, shot.title), 13);
        controls.button(
            fs,
            swash,
            buf,
            width,
            height,
            [sx, y, sx + bw, y + 26.0],
            &short_title,
            if active { ACCENT_BLUE } else { SURFACE_ALT },
            color_from_argb(TEXT_PRIMARY),
            Action::SelectShot(idx),
        );
        sx += tab_step;
    }
    if need_scroll {
        controls.button(
            fs,
            swash,
            buf,
            width,
            height,
            [tabs_right_limit + 2.0, y, tabs_right_limit + 28.0, y + 26.0],
            ">",
            SURFACE_ALT,
            color_from_argb(TEXT_PRIMARY),
            Action::ScrollShotList(1),
        );
    }
    controls.button(
        fs,
        swash,
        buf,
        width,
        height,
        [bounds[2] - next_w - imp_w - 18.0, y, bounds[2] - next_w - 18.0, y + 26.0],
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
        [bounds[2] - next_w - 12.0, y, bounds[2] - 12.0, y + 26.0],
        i18n.t("stepper.next_export"),
        STATUS_PASS,
        color_from_argb(0xFF0A_0D12),
        Action::NextWorkflowStep,
    );
    y += 30.0;

    if let Some(shot) = state.current_shot() {
        let appr = if shot.is_selected_approved() {
            i18n.t("plan.badge.approved")
        } else {
            i18n.t("plan.badge.unapproved")
        };
        let fr_s = shot.duration_frames.to_string();
        let header_title = i18n.tf(
            "video.selected_shot",
            &[("title", &shot.title), ("frames", &fr_s), ("approval", appr)],
        );
        controls.text_styled(
            fs,
            swash,
            buf,
            width,
            height,
            lx,
            y,
            (bounds[2] - 12.0) as i32,
            &header_title,
            true,
            88,
            color_from_argb(if shot.is_selected_approved() {
                STATUS_PASS
            } else {
                TEXT_PRIMARY
            }),
        );
        y += 22.0;
    }

    // 3-tier status badge + mock generation bar
    let (tier_badge, tier_bg, tier_ink) = if let Some(shot) = state.current_shot() {
        let status = state
            .tier_summary
            .per_shot
            .iter()
            .find(|a| a.shot_id == shot.id)
            .map(|a| a.status)
            .unwrap_or(ShotTierStatus::MissingTake);
        let badge = state.shot_tier_badge(status);
        match status {
            ShotTierStatus::MeetsTarget { current, target }
            | ShotTierStatus::ExceedsTarget { current, target } => (
                i18n.tf(
                    "video.tier_status",
                    &[
                        ("target", state.tier_label(target)),
                        ("current", state.tier_label(current)),
                        ("badge", badge),
                    ],
                ),
                STATUS_PASS,
                0xFF0A_0D12,
            ),
            ShotTierStatus::MockOnly { current, target } => (
                i18n.tf(
                    "video.tier_status",
                    &[
                        ("target", state.tier_label(target)),
                        ("current", state.tier_label(current)),
                        ("badge", badge),
                    ],
                ),
                ACCENT_AMBER,
                0xFF0A_0D12,
            ),
            ShotTierStatus::SeamFailed { current, target } => (
                i18n.tf(
                    "video.tier_status",
                    &[
                        ("target", state.tier_label(target)),
                        ("current", state.tier_label(current)),
                        ("badge", badge),
                    ],
                ),
                STATUS_FAIL,
                TEXT_PRIMARY,
            ),
            ShotTierStatus::BelowTarget { current, target } => (
                i18n.tf(
                    "video.tier_status",
                    &[
                        ("target", state.tier_label(target)),
                        ("current", state.tier_label(current)),
                        ("badge", badge),
                    ],
                ),
                STATUS_LOOK,
                0xFF0A_0D12,
            ),
            ShotTierStatus::MissingTake => (
                i18n.tf(
                    "video.tier_status",
                    &[
                        ("target", state.tier_label(shot.quality_tier)),
                        ("current", i18n.t("video.tier_none")),
                        ("badge", badge),
                    ],
                ),
                STATUS_FAIL,
                TEXT_PRIMARY,
            ),
        }
    } else {
        (i18n.t("video.no_shot").to_string(), SURFACE_ALT, TEXT_MUTED)
    };
    let pill_w = controls.pill(
        fs,
        swash,
        buf,
        width,
        height,
        lx,
        y + 3.0,
        &tier_badge,
        tier_bg,
        color_from_argb(tier_ink),
    );

    let can_promote = state.current_shot().is_some_and(|shot| {
        let active_tier = shot
            .selected_take_id
            .as_deref()
            .and_then(|tid| state.project.take(tid))
            .and_then(|t| t.quality_tier);
        match active_tier {
            Some(cur) if !cur.meets(shot.quality_tier) => true,
            Some(cur) => cur.promote_up().is_some(),
            None => true,
        }
    });
    let promote_lbl = if can_promote {
        i18n.t("video.promote_mock")
    } else {
        i18n.t("video.max_tier")
    };
    let spk_lbl = i18n.tf("audio.speaker_btn", &[("state", state.audio_output_status())]);
    let gen_btns: [(&str, f32, u32, Option<Action>); 4] = [
        (i18n.t("video.keyframe_mock_short"), 136.0, SURFACE_ALT, Some(Action::GenerateKeyframeMock)),
        (i18n.t("video.shot_mock_short"), 152.0, ACCENT_BLUE, Some(Action::GenerateShotVideoMock)),
        (
            promote_lbl,
            152.0,
            if can_promote { ACCENT_PURPLE } else { STATUS_LOCKED },
            if can_promote { Some(Action::PromoteShotVideo) } else { None },
        ),
        (
            &spk_lbl,
            144.0,
            if state.audio_muted { STATUS_LOOK } else { SURFACE_ALT },
            Some(Action::ToggleAudioOutput),
        ),
    ];
    let total_btns_w: f32 = gen_btns.iter().map(|(_, bw, _, _)| *bw + 5.0).sum();
    let mut gx = if lx + pill_w + 8.0 + total_btns_w <= bounds[2] - 8.0 {
        lx + pill_w + 8.0
    } else {
        y += 28.0;
        lx
    };
    for (lbl, bw, fill_col, maybe_act) in gen_btns {
        if gx + bw > bounds[2] - 8.0 {
            break;
        }
        let ink = if fill_col == STATUS_LOOK {
            color_from_argb(0xFF0A_0D12)
        } else if maybe_act.is_none() {
            color_from_argb(TEXT_MUTED)
        } else {
            color_from_argb(TEXT_PRIMARY)
        };
        if let Some(act) = maybe_act {
            controls.button(
                fs,
                swash,
                buf,
                width,
                height,
                [gx, y, gx + bw, y + 26.0],
                lbl,
                fill_col,
                ink,
                act,
            );
        } else {
            rect(buf, width, height, gx as i32, y as i32, bw as i32, 26, fill_col);
            rect_border(buf, width, height, gx as i32, y as i32, bw as i32, 26, 1, BORDER);
            controls.text_styled(
                fs,
                swash,
                buf,
                width,
                height,
                gx + 8.0,
                y + 4.0,
                (gx + bw - 4.0) as i32,
                lbl,
                false,
                84,
                ink,
            );
        }
        gx += bw + 5.0;
    }
    y += 32.0;

    // V2 Shot First-Frame visual picker & approval strip
    let ff_rect: Rect = [lx, y, lx + lw, y + FIRST_FRAME_STRIP_H];
    paint_first_frame_strip(state, controls, fs, swash, buf, width, height, ff_rect);
    y += FIRST_FRAME_STRIP_H + 6.0;

    // Preview canvas area
    let bottom_controls_h = 186.0;
    let preview_bottom = (bounds[3] - bottom_controls_h).max(y + 140.0);
    let preview_rect: Rect = [lx, y, lx + lw, preview_bottom];
    rect(
        buf,
        width,
        height,
        preview_rect[0] as i32,
        preview_rect[1] as i32,
        (preview_rect[2] - preview_rect[0]) as i32,
        (preview_rect[3] - preview_rect[1]) as i32,
        0xFF0A_0D12,
    );

    if let Some(frame) = state.current_proxy_frame() {
        blit_rgb_scaled(
            buf,
            width,
            height,
            preview_rect,
            &frame.pixels,
            frame.width,
            frame.height,
        );
    } else {
        let take_hint = state
            .active_preview_take()
            .map(|t| i18n.tf("video.proxy_wait", &[("path", &t.video.path)]))
            .unwrap_or_else(|| i18n.t("video.no_take").to_string());
        controls.text_wrapped(
            fs,
            swash,
            buf,
            width,
            height,
            preview_rect[0] + 18.0,
            preview_rect[1] + 48.0,
            lw - 36.0,
            preview_rect[3] - 16.0,
            &take_hint,
            false,
            92,
            color_from_argb(TEXT_MUTED),
        );
    }
    rect_border(
        buf,
        width,
        height,
        preview_rect[0] as i32,
        preview_rect[1] as i32,
        (preview_rect[2] - preview_rect[0]) as i32,
        (preview_rect[3] - preview_rect[1]) as i32,
        1,
        BORDER,
    );

    // Overlay badges inside preview bottom edge
    let take_ids = state.compare_take_ids();
    let cur_tid = state.compare_take_id.as_deref().unwrap_or("");
    let take_tag = match take_ids.iter().position(|id| id == cur_tid) {
        Some(0) => i18n.tf("video.take_base", &[("id", cur_tid)]),
        Some(n) => {
            let ns = n.to_string();
            i18n.tf("video.take_cand", &[("n", &ns), ("id", cur_tid)])
        }
        None => i18n.t("plan.badge.missing_take").to_string(),
    };
    let mut ox = preview_rect[0] + 10.0;
    let oy = preview_rect[3] - 28.0;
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
    ) + 8.0;

    let fps = state.project.chapter.fps.max(1);
    let total = state.current_shot_frames();
    let tc = format!(
        "#{:03} / {} ({})",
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
    ) + 8.0;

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
                if state.seam_loop_revolutions >= 1 { STATUS_PASS } else { ACCENT_BLUE },
                color_from_argb(if state.seam_loop_revolutions >= 1 { 0xFF0A_0D12 } else { TEXT_PRIMARY }),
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
                if state.seam_loop_revolutions >= 1 { STATUS_PASS } else { ACCENT_AMBER },
                color_from_argb(0xFF0A_0D12),
            );
        }
        SeamLoopMode::None => {}
    }

    // Transport bar
    y = preview_bottom + 10.0;
    let play_lbl = if state.playing {
        i18n.t("video.pause")
    } else {
        i18n.t("video.play")
    };
    let btns: [(&str, f32, u32, Action); 7] = [
        (play_lbl, 114.0, ACCENT_BLUE, Action::TogglePlay),
        (i18n.t("video.step_back"), 44.0, SURFACE_ALT, Action::StepFrame(-1)),
        (i18n.t("video.step_fwd"), 44.0, SURFACE_ALT, Action::StepFrame(1)),
        (i18n.t("video.mark_defect"), 118.0, ACCENT_AMBER, Action::MarkHere),
        (i18n.t("video.undo"), 84.0, SURFACE_ALT, Action::Undo),
        (i18n.t("video.redo"), 68.0, SURFACE_ALT, Action::Redo),
        (i18n.t("video.save"), 72.0, SURFACE_ALT, Action::SaveTimeline),
    ];
    let mut bx = lx;
    for (lbl, bw, fill_col, act) in btns {
        if bx + bw > bounds[2] - 8.0 {
            break;
        }
        let ink = if fill_col == ACCENT_AMBER {
            color_from_argb(0xFF0A_0D12)
        } else {
            color_from_argb(TEXT_PRIMARY)
        };
        controls.button(
            fs,
            swash,
            buf,
            width,
            height,
            [bx, y, bx + bw, y + 30.0],
            lbl,
            fill_col,
            ink,
            act,
        );
        bx += bw + 5.0;
    }

    // Interactive timeline bar with defect span + branch replacement preview
    y += 40.0;
    let tl_h = 68.0;
    let tl_rect: Rect = [lx, y, lx + lw, y + tl_h];
    rect(buf, width, height, tl_rect[0] as i32, tl_rect[1] as i32, lw as i32, tl_h as i32, 0xFF12_161E);
    rect_border(buf, width, height, tl_rect[0] as i32, tl_rect[1] as i32, lw as i32, tl_h as i32, 1, BORDER);

    let inner_x0 = tl_rect[0] + 6.0;
    let inner_x1 = tl_rect[2] - 6.0;
    let inner_w = (inner_x1 - inner_x0).max(1.0);
    let total_f = total.max(1) as f32;
    controls.scrub_zone(tl_rect, inner_x0, inner_x1, total.max(1));

    let x_of = |f: u32| inner_x0 + (f.min(total) as f32 / total_f) * inner_w;

    let rep_start_x = x_of(state.before_anchor_frame);
    let rep_end_frame = if state.keep_after {
        state.after_anchor_frame.min(total)
    } else {
        total
    };
    let rep_end_x = x_of(rep_end_frame);
    let (branch_fill, branch_border, branch_tag) = if state.keep_after {
        (0x443B_82F6, ACCENT_BLUE, i18n.t("video.span_keep_after"))
    } else {
        (0x448B_5CF6, ACCENT_PURPLE, i18n.t("video.span_regen_cut"))
    };
    let rw_px = ((rep_end_x - rep_start_x).round() as i32).max(4);
    rect(buf, width, height, rep_start_x as i32, (tl_rect[1] + 6.0) as i32, rw_px, (tl_h - 12.0) as i32, branch_fill);
    rect_border(buf, width, height, rep_start_x as i32, (tl_rect[1] + 6.0) as i32, rw_px, (tl_h - 12.0) as i32, 1, branch_border);

    let def_x0 = x_of(state.defect_start);
    let def_x1 = x_of(state.defect_end);
    let def_w = ((def_x1 - def_x0).round() as i32).max(4);
    rect(buf, width, height, def_x0 as i32, (tl_rect[1] + 22.0) as i32, def_w, 24, 0x77F5_9E0B);
    rect_border(buf, width, height, def_x0 as i32, (tl_rect[1] + 22.0) as i32, def_w, 24, 1, ACCENT_AMBER);

    let handle_y0 = tl_rect[1] + 18.0;
    let handle_y1 = tl_rect[1] + 50.0;
    rect(buf, width, height, (def_x0 - 4.0) as i32, handle_y0 as i32, 8, 32, ACCENT_AMBER);
    rect(buf, width, height, (def_x1 - 4.0) as i32, handle_y0 as i32, 8, 32, ACCENT_AMBER);
    controls.target([def_x0 - 8.0, handle_y0, def_x0 + 8.0, handle_y1], Action::DragDefectStart(state.defect_start));
    controls.target([def_x1 - 8.0, handle_y0, def_x1 + 8.0, handle_y1], Action::DragDefectEnd(state.defect_end));

    let ph_x = x_of(state.playhead_frame) as i32;
    rect(buf, width, height, ph_x - 1, tl_rect[1] as i32, 2, tl_h as i32, STATUS_FAIL);
    rect(buf, width, height, ph_x - 4, tl_rect[1] as i32, 8, 6, STATUS_FAIL);
    vline(buf, width, height, rep_start_x as i32, tl_rect[1] as i32, tl_h as i32, branch_border);

    let ds_s = state.defect_start.to_string();
    let de_s = state.defect_end.to_string();
    let bs_s = state.before_anchor_frame.to_string();
    let be_s = rep_end_frame.to_string();
    let span_caption = i18n.tf(
        "video.span_caption",
        &[("ds", &ds_s), ("de", &de_s), ("branch", branch_tag), ("bs", &bs_s), ("be", &be_s)],
    );
    controls.text_styled(
        fs, swash, buf, width, height, tl_rect[0] + 10.0, tl_rect[1] + 4.0,
        (tl_rect[2] - 8.0) as i32, &span_caption, true, 80, color_from_argb(TEXT_PRIMARY),
    );

    y += tl_h + 10.0;
    let handles: [(&str, Action); 4] = [
        (i18n.t("video.start_minus"), Action::NudgeDefectStart(-2)),
        (i18n.t("video.start_plus"), Action::NudgeDefectStart(2)),
        (i18n.t("video.end_minus"), Action::NudgeDefectEnd(-2)),
        (i18n.t("video.end_plus"), Action::NudgeDefectEnd(2)),
    ];
    let mut hx = lx;
    for (lbl, act) in handles {
        controls.button(
            fs, swash, buf, width, height,
            [hx, y, hx + 76.0, y + 28.0], lbl, SURFACE_ALT, color_from_argb(TEXT_PRIMARY), act,
        );
        hx += 82.0;
    }
    controls.text_styled(
        fs, swash, buf, width, height, hx + 6.0, y + 6.0,
        (bounds[2] - 10.0) as i32, i18n.t("video.scrub_hint"),
        false, 80, color_from_argb(TEXT_MUTED),
    );
}
