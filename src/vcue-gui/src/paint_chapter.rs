//! Tab 1 (`1. Plan`): Genesis 9 shot list with `+ Add Shot`, scrollable cards with duration,
//! tier/readiness/approval badges, `Up`/`Down`/`Del` controls, compact 3-tier pass bar,
//! `Import Plan (.md)`, primary `Next: Characters ->` stepper, and editable Shot Inspector.

use crate::paint::paint_panel;
use crate::paint_chapter_detail::paint_chapter_shot_inspector;
use crate::state::WorkbenchState;
use crate::tab_sync::compute_plan_shot_scroll;
use cosmic_text::{FontSystem, SwashCache};
use vcue_gui_primitives::{
    controls::{Action, Controls, Rect},
    pixels::{color_from_argb, rect, rect_border},
    timeline_paint::format_frame_tc,
    ACCENT_AMBER, ACCENT_BLUE, ACCENT_PURPLE, BORDER, STATUS_FAIL, STATUS_LOOK, STATUS_PASS,
    SURFACE_ALT, TEXT_MUTED, TEXT_PRIMARY,
};
use vcue_model::{GuidanceMode, QualityTier, ShotTierStatus};

pub(crate) fn tier_color(tier: QualityTier) -> u32 {
    match tier {
        QualityTier::Draft => 0xFF33_4155,
        QualityTier::Standard => ACCENT_BLUE,
        QualityTier::Highlight => ACCENT_PURPLE,
    }
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn paint_chapter_tab(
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
    let gap = 12.0;
    let total_w = bounds[2] - bounds[0];
    let left_w = (total_w * 0.45).clamp(360.0, 580.0);
    let left: Rect = [bounds[0], bounds[1], bounds[0] + left_w, bounds[3]];
    let right: Rect = [left[2] + gap, bounds[1], bounds[2], bounds[3]];

    paint_panel(buf, width, height, left);
    paint_panel(buf, width, height, right);

    let spans = state.project.computed_shot_spans();
    let fps = state.project.chapter.fps.max(1);
    let ts = &state.tier_summary;

    // Left header: Chapter title + total duration + `+ Add Shot` button
    let add_lbl = i18n.t("plan.add_shot");
    let add_w = (controls.width(fs, add_lbl) + 16.0).ceil().max(104.0);
    let ch_title = if state.project.chapter.title.is_empty() {
        i18n.t("plan.header_empty").to_string()
    } else {
        let s_shots = spans.len().to_string();
        let tc = format_frame_tc(state.project.total_frames(), fps);
        i18n.tf(
            "plan.header_summary",
            &[
                ("title", &state.project.chapter.title),
                ("shots", &s_shots),
                ("tc", &tc),
            ],
        )
    };
    controls.text_styled(
        fs,
        swash,
        buf,
        width,
        height,
        left[0] + 12.0,
        left[1] + 10.0,
        (left[2] - add_w - 20.0) as i32,
        &ch_title,
        true,
        98,
        color_from_argb(TEXT_PRIMARY),
    );
    controls.button(
        fs,
        swash,
        buf,
        width,
        height,
        [left[2] - add_w - 12.0, left[1] + 8.0, left[2] - 12.0, left[1] + 32.0],
        i18n.t("plan.add_shot"),
        ACCENT_BLUE,
        color_from_argb(TEXT_PRIMARY),
        Action::AddShot,
    );

    // 3-tier progress bar
    let prog_y = left[1] + 38.0;
    let prog_w = (left[2] - left[0] - 24.0).max(120.0);
    let total_shots = spans.len().max(1);
    let d_s = ts.draft_shots.to_string();
    let st_s = ts.standard_shots.to_string();
    let hi_s = ts.highlight_shots.to_string();
    let rd_s = ts.ready_shots.to_string();
    let tot_s = spans.len().to_string();
    let prog_label = i18n.tf(
        "plan.tier_progress",
        &[
            ("draft", &d_s),
            ("standard", &st_s),
            ("highlight", &hi_s),
            ("ready", &rd_s),
            ("total", &tot_s),
        ],
    );
    controls.text_styled(
        fs,
        swash,
        buf,
        width,
        height,
        left[0] + 12.0,
        prog_y,
        (left[2] - 12.0) as i32,
        &prog_label,
        true,
        82,
        color_from_argb(if ts.ready_shots == spans.len() && !spans.is_empty() {
            STATUS_PASS
        } else {
            ACCENT_AMBER
        }),
    );
    let bar_y = prog_y + 19.0;
    rect(
        buf,
        width,
        height,
        (left[0] + 12.0) as i32,
        bar_y as i32,
        prog_w as i32,
        7,
        0xFF1A_2230,
    );
    let ready_frac = (ts.ready_shots as f32 / total_shots as f32).clamp(0.0, 1.0);
    let fill_w = (prog_w * ready_frac).round() as i32;
    if fill_w > 0 {
        rect(
            buf,
            width,
            height,
            (left[0] + 12.0) as i32,
            bar_y as i32,
            fill_w,
            7,
            STATUS_PASS,
        );
    }

    // Scrollable shot cards (crisp 68px cards fit 6-8 shots cleanly before scroll)
    let list_top = bar_y + 14.0;
    let card_h = 68.0;
    let card_gap = 6.0;
    let list_bottom = left[3] - 34.0;
    let avail_h = (list_bottom - list_top).max(0.0);
    let visible_slots = if avail_h >= card_h {
        1 + ((avail_h - card_h) / (card_h + card_gap)).floor() as usize
    } else {
        1
    };
    state.v0.plan_visible_slots.set(visible_slots);
    let mut y = list_top;
    let mut rendered_start = 0usize;

    if spans.is_empty() {
        state.v0.plan_effective_scroll.set(0);
        controls.text_wrapped(
            fs,
            swash,
            buf,
            width,
            height,
            left[0] + 14.0,
            y + 8.0,
            prog_w,
            list_bottom,
            i18n.t("plan.empty_hint"),
            false,
            90,
            color_from_argb(TEXT_MUTED),
        );
    } else {
        let selected_pos = state
            .current_shot()
            .and_then(|cs| spans.iter().position(|s| s.shot_id == cs.id))
            .unwrap_or_else(|| state.selected_shot.min(spans.len().saturating_sub(1)));
        let start = if state.v0.plan_reveal_selected.get() {
            compute_plan_shot_scroll(selected_pos, spans.len(), visible_slots)
        } else {
            state.shot_scroll.min(spans.len().saturating_sub(1))
        };
        rendered_start = start;
        state.v0.plan_effective_scroll.set(start);

        for (slot, (idx, span)) in spans.iter().enumerate().skip(start).enumerate() {
            if slot >= visible_slots || y + card_h > list_bottom + 0.5 {
                break;
            }
            let Some(shot) = state.project.shot(&span.shot_id) else {
                continue;
            };
            let selected = idx == selected_pos;
            let card: Rect = [left[0] + 10.0, y, left[2] - 10.0, y + card_h];
            rect(
                buf,
                width,
                height,
                card[0] as i32,
                card[1] as i32,
                (card[2] - card[0]) as i32,
                card_h as i32,
                if selected { 0xFF1F_334D } else { SURFACE_ALT },
            );
            rect_border(
                buf,
                width,
                height,
                card[0] as i32,
                card[1] as i32,
                (card[2] - card[0]) as i32,
                card_h as i32,
                if selected { 2 } else { 1 },
                if selected { ACCENT_BLUE } else { BORDER },
            );
            if selected {
                rect(
                    buf,
                    width,
                    height,
                    card[0] as i32,
                    card[1] as i32,
                    5,
                    card_h as i32,
                    0xFF38_BDF8,
                );
            }

            // Register card hit first so Up/Down/Del buttons drawn after win click hits
            controls.target(card, Action::SelectShot(idx));

            let secs = span.duration_frames as f64 / fps as f64;
            let dur_tag = format!("{secs:.1}s ({}f)", span.duration_frames);
            let mut title_x = card[0] + 12.0;
            if selected {
                let now_w = controls.pill(
                    fs,
                    swash,
                    buf,
                    width,
                    height,
                    card[0] + 10.0,
                    card[1] + 5.0,
                    i18n.t("plan.badge.current"),
                    0xFF38_BDF8,
                    color_from_argb(0xFF0A_0D12),
                );
                title_x = card[0] + 10.0 + now_w + 6.0;
            }
            controls.text_styled(
                fs,
                swash,
                buf,
                width,
                height,
                title_x,
                card[1] + 7.0,
                (card[2] - 126.0) as i32,
                &format!("#{}. {}", idx + 1, shot.title),
                true,
                90,
                color_from_argb(TEXT_PRIMARY),
            );
            controls.text_styled(
                fs,
                swash,
                buf,
                width,
                height,
                card[2] - 118.0,
                card[1] + 8.0,
                (card[2] - 8.0) as i32,
                &dur_tag,
                false,
                80,
                color_from_argb(TEXT_MUTED),
            );

            // Badges row + Up / Down / Delete compact buttons on right (generous widths, zero clipping)
            let del_w = 56.0;
            let dn_w = 50.0;
            let up_w = 36.0;
            let del_x = card[2] - del_w - 6.0;
            let dn_x = del_x - dn_w - 4.0;
            let up_x = dn_x - up_w - 4.0;
            let by = card[1] + 37.0;

            let mut bx = card[0] + 10.0;
            bx += controls.pill(
                fs,
                swash,
                buf,
                width,
                height,
                bx,
                by,
                state.tier_label(shot.quality_tier),
                tier_color(shot.quality_tier),
                color_from_argb(TEXT_PRIMARY),
            ) + 5.0;

            let status = ts
                .per_shot
                .iter()
                .find(|a| a.shot_id == shot.id)
                .map(|a| a.status)
                .unwrap_or(ShotTierStatus::MissingTake);
            let (ready_col, ready_ink) = match status {
                ShotTierStatus::MeetsTarget { .. } | ShotTierStatus::ExceedsTarget { .. } => {
                    (STATUS_PASS, 0xFF0A_0D12)
                }
                ShotTierStatus::BelowTarget { .. } => (STATUS_LOOK, 0xFF0A_0D12),
                ShotTierStatus::MockOnly { .. } => (ACCENT_AMBER, 0xFF0A_0D12),
                ShotTierStatus::SeamFailed { .. } | ShotTierStatus::MissingTake => {
                    (STATUS_FAIL, TEXT_PRIMARY)
                }
            };
            if bx + 70.0 < up_x {
                bx += controls.pill(
                    fs,
                    swash,
                    buf,
                    width,
                    height,
                    bx,
                    by,
                    state.shot_tier_badge(status),
                    ready_col,
                    color_from_argb(ready_ink),
                ) + 5.0;
            }
            if bx + 66.0 < up_x {
                let lc_s = shot.lines.len().to_string();
                let lc_lbl = i18n.tf("plan.lines_count", &[("count", &lc_s)]);
                bx += controls.pill(
                    fs,
                    swash,
                    buf,
                    width,
                    height,
                    bx,
                    by,
                    &lc_lbl,
                    0xFF26_3142,
                    color_from_argb(TEXT_PRIMARY),
                ) + 5.0;
            }
            if let Some(blk) = shot.blocking.as_ref().filter(|b| b.mode != GuidanceMode::None) {
                if bx + 42.0 < up_x {
                    let (b_lbl, b_bg, b_ink) = match blk.mode {
                        GuidanceMode::Animatic2D => ("2D", ACCENT_AMBER, 0xFF0A_0D12),
                        GuidanceMode::Stage3D => ("3D", ACCENT_BLUE, TEXT_PRIMARY),
                        GuidanceMode::Blender3D => ("B3D", ACCENT_PURPLE, TEXT_PRIMARY),
                        GuidanceMode::None => ("", 0, 0),
                    };
                    controls.pill(
                        fs,
                        swash,
                        buf,
                        width,
                        height,
                        bx,
                        by,
                        b_lbl,
                        b_bg,
                        color_from_argb(b_ink),
                    );
                }
            }

            controls.button(
                fs,
                swash,
                buf,
                width,
                height,
                [up_x, by - 1.0, up_x + up_w, by + 23.0],
                i18n.t("plan.move_up"),
                SURFACE_ALT,
                color_from_argb(TEXT_MUTED),
                Action::MoveShotUp(idx),
            );
            controls.button(
                fs,
                swash,
                buf,
                width,
                height,
                [dn_x, by - 1.0, dn_x + dn_w, by + 23.0],
                i18n.t("plan.move_down"),
                SURFACE_ALT,
                color_from_argb(TEXT_MUTED),
                Action::MoveShotDown(idx),
            );
            controls.button(
                fs,
                swash,
                buf,
                width,
                height,
                [del_x, by - 1.0, del_x + del_w, by + 23.0],
                i18n.t("plan.delete_shot"),
                0xFF3A_1A1E,
                color_from_argb(STATUS_FAIL),
                Action::DeleteShot(idx),
            );

            y += card_h + card_gap;
        }
    }

    // Left bottom scroll bar whenever shots exceed visible slots
    if spans.len() > visible_slots {
        let sy = left[3] - 30.0;
        controls.button(
            fs,
            swash,
            buf,
            width,
            height,
            [left[0] + 10.0, sy, left[0] + 104.0, sy + 22.0],
            i18n.t("plan.scroll_up"),
            SURFACE_ALT,
            color_from_argb(TEXT_PRIMARY),
            Action::ScrollShotList(-1),
        );
        controls.button(
            fs,
            swash,
            buf,
            width,
            height,
            [left[0] + 110.0, sy, left[0] + 204.0, sy + 22.0],
            i18n.t("plan.scroll_down"),
            SURFACE_ALT,
            color_from_argb(TEXT_PRIMARY),
            Action::ScrollShotList(1),
        );
        let cur_n = (state.selected_shot + 1).min(spans.len());
        let first_n = (rendered_start + 1).min(spans.len());
        let last_n = (rendered_start + visible_slots).min(spans.len());
        let pos_txt = format!("#{cur_n} ({first_n}-{last_n}/{})", spans.len());
        controls.text_styled(
            fs,
            swash,
            buf,
            width,
            height,
            left[0] + 216.0,
            sy + 3.0,
            (left[2] - 10.0) as i32,
            &pos_txt,
            false,
            80,
            color_from_argb(TEXT_MUTED),
        );
    }

    // Right panel: Action toolbar (Import .md, 3-Tier passes, Next: Characters ->) + Inspector
    let rx = right[0] + 14.0;
    let rw = (right[2] - right[0] - 28.0).max(200.0);
    let mut ry = right[1] + 10.0;

    // Row 1: Import Plan (.md) + Import Script + Next: Characters ->
    let next_lbl = i18n.t("stepper.next_characters");
    let imp_md_lbl = i18n.t("plan.import_md");
    let imp_sc_lbl = i18n.t("plan.import_script");
    let next_w = (controls.width(fs, next_lbl) + 16.0).ceil().max(158.0);
    let imp_md_w = (controls.width(fs, imp_md_lbl) + 16.0).ceil().max(128.0);
    let imp_sc_w = (controls.width(fs, imp_sc_lbl) + 16.0).ceil().max(108.0);
    controls.button(
        fs,
        swash,
        buf,
        width,
        height,
        [rx, ry, rx + imp_md_w, ry + 28.0],
        i18n.t("plan.import_md"),
        ACCENT_BLUE,
        color_from_argb(TEXT_PRIMARY),
        Action::ImportMarkdownPlan,
    );
    if !state.is_demo {
        controls.button(
            fs,
            swash,
            buf,
            width,
            height,
            [rx + imp_md_w + 6.0, ry, rx + imp_md_w + 6.0 + imp_sc_w, ry + 28.0],
            i18n.t("plan.import_script"),
            SURFACE_ALT,
            color_from_argb(TEXT_PRIMARY),
            Action::OpenFilePicker(vcue_gui_primitives::controls::FilePickerKind::Script),
        );
    } else {
        let demo_lbl = i18n.t("plan.demo_edit_line");
        let demo_w = (controls.width(fs, demo_lbl) + 18.0).clamp(176.0, 224.0);
        controls.button(
            fs,
            swash,
            buf,
            width,
            height,
            [rx + imp_md_w + 6.0, ry, rx + imp_md_w + 6.0 + demo_w, ry + 28.0],
            demo_lbl,
            SURFACE_ALT,
            color_from_argb(ACCENT_AMBER),
            Action::EditLineTextDemo,
        );
    }
    controls.button(
        fs,
        swash,
        buf,
        width,
        height,
        [rx + rw - next_w, ry, rx + rw, ry + 28.0],
        i18n.t("stepper.next_characters"),
        STATUS_PASS,
        color_from_argb(0xFF0A_0D12),
        Action::NextWorkflowStep,
    );
    ry += 36.0;

    // Row 2: Compact 3-tier batch pass buttons
    let batch_w = ((rw - 12.0) / 3.0).max(96.0);
    let batches: [(&str, u8, u32); 3] = [
        (i18n.t("plan.batch.draft_pass"), 0, 0xFF28_384D),
        (i18n.t("plan.batch.standard_pass"), 1, ACCENT_BLUE),
        (i18n.t("plan.batch.highlight_pass"), 2, ACCENT_PURPLE),
    ];
    for (i, (lbl, code, col)) in batches.into_iter().enumerate() {
        let bx = rx + (i as f32) * (batch_w + 6.0);
        controls.button(
            fs,
            swash,
            buf,
            width,
            height,
            [bx, ry, bx + batch_w, ry + 26.0],
            lbl,
            col,
            color_from_argb(TEXT_PRIMARY),
            Action::RunBatchPhase(code),
        );
    }
    ry += 34.0;

    paint_chapter_shot_inspector(state, controls, fs, swash, buf, width, height, right, rx, rw, ry);
}
