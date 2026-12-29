//! Tab 5 (`5. Video` - V7 Continuous Chapter Review Player + Core 1-Shot Repair UX):
//! - Top-Left: Full-Chapter Shot Strip + Prominent 0-Based Frame HUD + Continuous Viewport
//!   (delegated to `paint_video_review`)
//! - Chapter Scrub Bar + Review Controls + Per-Shot Repair Defect Timeline
//! - Right Panel: Guided 4-Step Repair Drawer (`paint_video_drawer`)

use crate::paint::paint_panel;
use crate::paint_video_controls::{paint_chapter_scrub_bar, paint_review_control_bars};
use crate::paint_video_drawer::paint_repair_drawer;
use crate::paint_video_first_frame::{paint_first_frame_strip, FIRST_FRAME_STRIP_H};
use crate::paint_video_review::{
    paint_review_frame_hud, paint_review_shot_strip, paint_review_viewport,
};
use crate::paint_video_versions::paint_shot_versions_panel;
use crate::state::WorkbenchState;
use cosmic_text::{FontSystem, SwashCache};
use vcue_gui_primitives::{
    controls::{Action, Controls, Rect},
    pixels::{color_from_argb, rect, rect_border, vline},
    ACCENT_AMBER, ACCENT_BLUE, ACCENT_PURPLE, BORDER, STATUS_FAIL, STATUS_LOCKED, STATUS_LOOK,
    STATUS_PASS, SURFACE_ALT, TEXT_MUTED, TEXT_PRIMARY,
};
use vcue_model::ShotTierStatus;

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
    let right_w = if total_w < 1120.0 {
        (total_w * 0.31).clamp(296.0, 350.0)
    } else {
        (total_w * 0.34).clamp(370.0, 450.0)
    };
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
    let rx = bounds[2] - 12.0;
    let lw = (rx - lx).max(200.0);
    let tl = state.chapter_timeline();
    let mut y = bounds[1] + 8.0;

    // 1. Full-Chapter Shot Strip (71+ shots navigable with readiness stripes)
    y = paint_review_shot_strip(state, &tl, controls, fs, swash, buf, width, height, lx, y, rx);

    // 2. Prominent 0-Based Frame HUD
    y = paint_review_frame_hud(
        state,
        &tl,
        controls,
        fs,
        swash,
        buf,
        width,
        height,
        [lx, y, rx, y + 34.0],
    );

    // 3. 3-tier status badge + mock generation & speaker bar
    y = paint_tier_and_gen_bar(state, controls, fs, swash, buf, width, height, lx, y, rx);

    // 4. V2 Shot First-Frame visual picker & approval strip
    let ff_rect: Rect = [lx, y, lx + lw, y + FIRST_FRAME_STRIP_H];
    paint_first_frame_strip(state, controls, fs, swash, buf, width, height, ff_rect);
    y += FIRST_FRAME_STRIP_H + 5.0;

    // 5. Continuous Review Viewport + Always-Visible Per-Shot Version List (outside Repair drawer)
    let bottom_controls_h = 198.0;
    let preview_bottom = (bounds[3] - bottom_controls_h).max(y + 96.0);
    if lw >= 540.0 {
        let ver_gap = 8.0;
        let ver_w = (lw * 0.41).clamp(264.0, 400.0);
        let vp_right = (lx + lw - ver_w - ver_gap).max(lx + 220.0);
        let preview_rect: Rect = [lx, y, vp_right, preview_bottom];
        let versions_rect: Rect = [vp_right + ver_gap, y, lx + lw, preview_bottom];
        paint_review_viewport(state, &tl, controls, fs, swash, buf, width, height, preview_rect);
        paint_shot_versions_panel(state, controls, fs, swash, buf, width, height, versions_rect);
    } else {
        let avail_v = (preview_bottom - y).max(96.0);
        if avail_v >= 166.0 {
            let split_h = (avail_v * 0.45).max(72.0).min(avail_v - 94.0);
            let preview_rect: Rect = [lx, y, lx + lw, y + split_h];
            let versions_rect: Rect = [lx, y + split_h + 6.0, lx + lw, preview_bottom];
            paint_review_viewport(state, &tl, controls, fs, swash, buf, width, height, preview_rect);
            paint_shot_versions_panel(state, controls, fs, swash, buf, width, height, versions_rect);
        } else {
            let versions_rect: Rect = [lx, y, lx + lw, y + avail_v];
            paint_shot_versions_panel(state, controls, fs, swash, buf, width, height, versions_rect);
        }
    }

    // 6. Proportional Full-Chapter Scrub Bar (with cross-shot range highlight)
    y = preview_bottom + 6.0;
    y = paint_chapter_scrub_bar(
        state,
        &tl,
        controls,
        fs,
        swash,
        buf,
        width,
        height,
        [lx, y, lx + lw, y + 34.0],
    );

    // 7. V7 Review Control Bar Rows 1 & 2
    y = paint_review_control_bars(state, controls, fs, swash, buf, width, height, lx, y, rx);

    // 8. Per-Shot Interactive Repair Defect Timeline + Nudge Buttons
    let total = state.current_shot_frames();
    let tl_h = 52.0;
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
    rect(buf, width, height, rep_start_x as i32, (tl_rect[1] + 5.0) as i32, rw_px, (tl_h - 10.0) as i32, branch_fill);
    rect_border(buf, width, height, rep_start_x as i32, (tl_rect[1] + 5.0) as i32, rw_px, (tl_h - 10.0) as i32, 1, branch_border);

    let def_x0 = x_of(state.defect_start);
    let def_x1 = x_of(state.defect_end);
    let def_w = ((def_x1 - def_x0).round() as i32).max(4);
    rect(buf, width, height, def_x0 as i32, (tl_rect[1] + 20.0) as i32, def_w, 20, 0x77F5_9E0B);
    rect_border(buf, width, height, def_x0 as i32, (tl_rect[1] + 20.0) as i32, def_w, 20, 1, ACCENT_AMBER);

    let handle_y0 = tl_rect[1] + 16.0;
    let handle_y1 = tl_rect[1] + 44.0;
    rect(buf, width, height, (def_x0 - 4.0) as i32, handle_y0 as i32, 8, 28, ACCENT_AMBER);
    rect(buf, width, height, (def_x1 - 4.0) as i32, handle_y0 as i32, 8, 28, ACCENT_AMBER);
    controls.target([def_x0 - 8.0, handle_y0, def_x0 + 8.0, handle_y1], Action::DragDefectStart(state.defect_start));
    controls.target([def_x1 - 8.0, handle_y0, def_x1 + 8.0, handle_y1], Action::DragDefectEnd(state.defect_end));

    let ph_x = x_of(state.playhead_frame) as i32;
    rect(buf, width, height, ph_x - 1, tl_rect[1] as i32, 2, tl_h as i32, STATUS_FAIL);
    rect(buf, width, height, ph_x - 4, tl_rect[1] as i32, 8, 5, STATUS_FAIL);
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
        fs, swash, buf, width, height, tl_rect[0] + 10.0, tl_rect[1] + 3.0,
        (tl_rect[2] - 8.0) as i32, &span_caption, true, 78, color_from_argb(TEXT_PRIMARY),
    );

    y += tl_h + 6.0;
    if y + 24.0 <= bounds[3] - 4.0 {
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
                [hx, y, hx + 74.0, y + 24.0], lbl, SURFACE_ALT, color_from_argb(TEXT_PRIMARY), act,
            );
            hx += 78.0;
        }
        controls.text_styled(
            fs, swash, buf, width, height, hx + 6.0, y + 4.0,
            (bounds[2] - 10.0) as i32, i18n.t("video.scrub_hint"),
            false, 78, color_from_argb(TEXT_MUTED),
        );
    }
}

#[allow(clippy::too_many_arguments)]
fn paint_tier_and_gen_bar(
    state: &WorkbenchState,
    controls: &mut Controls,
    fs: &mut FontSystem,
    swash: &mut SwashCache,
    buf: &mut [u32],
    width: usize,
    height: usize,
    lx: f32,
    mut y: f32,
    rx: f32,
) -> f32 {
    let i18n = &state.i18n;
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
        fs, swash, buf, width, height, lx, y + 2.0, &tier_badge, tier_bg,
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
    let gen_raw: [(&str, u32, Option<Action>); 4] = [
        (i18n.t("video.keyframe_mock_short"), SURFACE_ALT, Some(Action::GenerateKeyframeMock)),
        (i18n.t("video.shot_mock_short"), ACCENT_BLUE, Some(Action::GenerateShotVideoMock)),
        (
            promote_lbl,
            if can_promote { ACCENT_PURPLE } else { STATUS_LOCKED },
            if can_promote { Some(Action::PromoteShotVideo) } else { None },
        ),
        (
            &spk_lbl,
            if state.audio_muted { STATUS_LOOK } else { SURFACE_ALT },
            Some(Action::ToggleAudioOutput),
        ),
    ];
    let gen_btns: Vec<(&str, f32, u32, Option<Action>)> = gen_raw
        .into_iter()
        .map(|(lbl, col, act)| {
            let bw = (controls.width(fs, lbl) + 12.0).ceil().max(84.0);
            (lbl, bw, col, act)
        })
        .collect();
    let total_btns_w: f32 = gen_btns.iter().map(|(_, bw, _, _)| *bw + 4.0).sum();
    let mut gx = if lx + pill_w + 8.0 + total_btns_w <= rx + 2.0 {
        lx + pill_w + 8.0
    } else {
        y += 26.0;
        lx
    };
    for (lbl, bw, fill_col, maybe_act) in gen_btns {
        if gx + bw > rx + 2.0 {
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
                fs, swash, buf, width, height, [gx, y, gx + bw, y + 24.0], lbl, fill_col, ink, act,
            );
        } else {
            rect(buf, width, height, gx as i32, y as i32, bw as i32, 24, fill_col);
            rect_border(buf, width, height, gx as i32, y as i32, bw as i32, 24, 1, BORDER);
            controls.text_styled(
                fs, swash, buf, width, height, gx + 6.0, y + 3.0, (gx + bw - 4.0) as i32,
                lbl, false, 80, ink,
            );
        }
        gx += bw + 4.0;
    }

    y + 28.0
}
