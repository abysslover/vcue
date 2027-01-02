//! Selected-shot editable inspector for Tab 1 (`1. Plan`):
//! Editable Shot Title (`TextInputTarget::ShotTitle`), Duration controls (`-5s`/`-1s`/`+1s`/`+5s`),
//! Target Tier selector, Editable Visual Prompt (`TextInputTarget::ShotPrompt`), Assigned &
//! Unassigned Lines with `+ Add Line`, `-6f`/`+6f` offset, assign/unassign, and Cast Sheets.

use crate::paint_chapter::tier_color;
use crate::state::WorkbenchState;
use cosmic_text::{FontSystem, SwashCache};
use std::collections::BTreeSet;
use vcue_gui_primitives::{
    controls::{Action, Controls, Rect, TextFieldPaint, TextInputTarget},
    pixels::{color_from_argb, rect, rect_border},
    ACCENT_AMBER, ACCENT_BLUE, BORDER, STATUS_PASS, SURFACE_ALT, TEXT_MUTED, TEXT_PRIMARY,
};
use vcue_model::{QualityTier, StaleStatus};

#[allow(clippy::too_many_arguments)]
pub(crate) fn paint_chapter_shot_inspector(
    state: &WorkbenchState,
    controls: &mut Controls,
    fs: &mut FontSystem,
    swash: &mut SwashCache,
    buf: &mut [u32],
    width: usize,
    height: usize,
    right: Rect,
    rx: f32,
    rw: f32,
    mut ry: f32,
) {
    let i18n = &state.i18n;
    let impact = &state.change_impact;
    let Some(shot) = state.current_shot() else {
        controls.text_styled(
            fs,
            swash,
            buf,
            width,
            height,
            rx,
            ry + 8.0,
            (right[2] - 14.0) as i32,
            i18n.t("plan.no_shot_selected"),
            false,
            92,
            color_from_argb(TEXT_MUTED),
        );
        return;
    };

    let fps = state.project.chapter.fps.max(1) as i32;
    let editing_shot_badge = |target: TextInputTarget| -> Option<String> {
        if state.focused_text_input != Some(target) {
            return None;
        }
        let bound_id = state.text_cursor.entity_id.as_deref()?;
        if bound_id == shot.id {
            return None;
        }
        let n = state
            .project
            .chapter
            .shot_ids
            .iter()
            .position(|id| id == bound_id)
            .map(|i| (i + 1).to_string())
            .unwrap_or_else(|| bound_id.to_string());
        Some(i18n.tf("plan.editing_shot_badge_fmt", &[("n", &n)]))
    };

    // 1. Editable Shot Title + right-aligned current shot locator (`#N/Total | shot_id`)
    let title_badge = editing_shot_badge(TextInputTarget::ShotTitle);
    let title_hdr = match &title_badge {
        Some(b) => format!("{} ({b})", i18n.t("plan.shot_title")),
        None => i18n.t("plan.shot_title").to_string(),
    };
    let total_shots = state.project.chapter.shot_ids.len().max(1);
    let cur_shot_num = (state.selected_shot + 1).min(total_shots);
    let loc_txt = format!("#{cur_shot_num}/{total_shots} | {}", shot.id);
    let loc_w = (controls.width(fs, &loc_txt) * 0.84 + 6.0).min((rw * 0.55).max(80.0));
    let loc_x = (rx + rw - loc_w).max(rx + 90.0);
    controls.text_styled(
        fs,
        swash,
        buf,
        width,
        height,
        rx,
        ry,
        (loc_x - 6.0) as i32,
        &title_hdr,
        true,
        82,
        color_from_argb(if title_badge.is_some() { ACCENT_AMBER } else { TEXT_MUTED }),
    );
    controls.text_styled(
        fs,
        swash,
        buf,
        width,
        height,
        loc_x,
        ry,
        (rx + rw) as i32,
        &loc_txt,
        true,
        80,
        color_from_argb(0xFF38_BDF8),
    );
    ry += 18.0;
    let editing_title = state.focused_text_input == Some(TextInputTarget::ShotTitle);
    let title_box: Rect = [rx, ry, rx + rw, ry + 28.0];
    rect(
        buf,
        width,
        height,
        title_box[0] as i32,
        title_box[1] as i32,
        rw as i32,
        28,
        if editing_title { 0xFF13_2034 } else { 0xFF11_161F },
    );
    rect_border(
        buf,
        width,
        height,
        title_box[0] as i32,
        title_box[1] as i32,
        rw as i32,
        28,
        1,
        if editing_title { ACCENT_AMBER } else { BORDER },
    );
    let bound_title = editing_title
        .then(|| state.active_text_for_target(TextInputTarget::ShotTitle))
        .flatten();
    let title_text = bound_title.as_deref().unwrap_or(&shot.title);
    let (title_cur, title_sel) =
        state.text_cursor_for_paint(TextInputTarget::ShotTitle, title_text);
    controls.paint_editable_text(
        fs,
        swash,
        buf,
        width,
        height,
        TextFieldPaint {
            target: TextInputTarget::ShotTitle,
            box_rect: title_box,
            pad_x: 8.0,
            pad_y: 5.0,
            raw_text: title_text,
            unfocused_override: None,
            placeholder: i18n.t("plan.shot_title_placeholder"),
            focused_prefix: None,
            focused: editing_title,
            cursor_byte: title_cur,
            affinity_before: state.text_cursor.affinity_before,
            selection: title_sel,
            ime_preedit: state.ime_preedit.as_deref(),
            bold: true,
            size_pct: 92,
            multiline: false,
            text_ink: color_from_argb(if editing_title { ACCENT_AMBER } else { TEXT_PRIMARY }),
            placeholder_ink: color_from_argb(TEXT_MUTED),
            caret_color: ACCENT_AMBER,
            selection_bg: 0xFF26_4F78,
            register_hit: true,
        },
    );
    ry += 34.0;

    // 2. Duration controls (-5s, -1s, +1s, +5s) + Quality Tier selector
    let secs = shot.duration_frames as f64 / fps as f64;
    let dur_lbl = format!("{}: {secs:.1}s ({}f)", i18n.t("plan.duration"), shot.duration_frames);
    controls.text_styled(
        fs,
        swash,
        buf,
        width,
        height,
        rx,
        ry + 4.0,
        (rx + 170.0) as i32,
        &dur_lbl,
        true,
        82,
        color_from_argb(TEXT_PRIMARY),
    );
    let mut dx = rx + 168.0;
    let dur_btns: [(&str, i32); 4] = [
        (i18n.t("plan.dur_minus_5s"), -fps * 5),
        (i18n.t("plan.dur_minus_1s"), -fps),
        (i18n.t("plan.dur_plus_1s"), fps),
        (i18n.t("plan.dur_plus_5s"), fps * 5),
    ];
    for (lbl, delta) in dur_btns {
        controls.button(
            fs,
            swash,
            buf,
            width,
            height,
            [dx, ry, dx + 42.0, ry + 24.0],
            lbl,
            SURFACE_ALT,
            color_from_argb(TEXT_PRIMARY),
            Action::AdjustShotDuration(delta),
        );
        dx += 46.0;
    }

    // Quality tier buttons on right side (or next row if tight)
    let tier_row_y = if dx + 220.0 <= rx + rw {
        ry
    } else {
        ry += 28.0;
        ry
    };
    let mut tx = if tier_row_y == ry && dx + 220.0 <= rx + rw {
        rx + rw - 218.0
    } else {
        rx
    };
    let tier_btns: [(QualityTier, u8); 3] = [
        (QualityTier::Draft, 0),
        (QualityTier::Standard, 1),
        (QualityTier::Highlight, 2),
    ];
    for (t, code) in tier_btns {
        let active = shot.quality_tier == t;
        controls.button(
            fs,
            swash,
            buf,
            width,
            height,
            [tx, tier_row_y, tx + 70.0, tier_row_y + 24.0],
            state.tier_label(t),
            if active { tier_color(t) } else { 0xFF18_202B },
            color_from_argb(TEXT_PRIMARY),
            Action::SetShotTier(state.selected_shot, code),
        );
        tx += 74.0;
    }
    ry = tier_row_y + 32.0;

    // 3. Editable Visual Prompt / Direction
    let prompt_badge = editing_shot_badge(TextInputTarget::ShotPrompt);
    let prompt_hdr = match &prompt_badge {
        Some(b) => format!("{} ({b})", i18n.t("plan.visual_prompt")),
        None => i18n.t("plan.visual_prompt").to_string(),
    };
    controls.text_styled(
        fs,
        swash,
        buf,
        width,
        height,
        rx,
        ry,
        (rx + rw) as i32,
        &prompt_hdr,
        true,
        82,
        color_from_argb(if prompt_badge.is_some() { ACCENT_AMBER } else { TEXT_MUTED }),
    );
    ry += 18.0;
    let editing_prompt = state.focused_text_input == Some(TextInputTarget::ShotPrompt);
    let prompt_h = 68.0;
    let prompt_box: Rect = [rx, ry, rx + rw, ry + prompt_h];
    rect(
        buf,
        width,
        height,
        prompt_box[0] as i32,
        prompt_box[1] as i32,
        rw as i32,
        prompt_h as i32,
        if editing_prompt { 0xFF13_2034 } else { 0xFF11_161F },
    );
    rect_border(
        buf,
        width,
        height,
        prompt_box[0] as i32,
        prompt_box[1] as i32,
        rw as i32,
        prompt_h as i32,
        1,
        if editing_prompt { ACCENT_AMBER } else { BORDER },
    );
    let bound_prompt = editing_prompt
        .then(|| state.active_text_for_target(TextInputTarget::ShotPrompt))
        .flatten();
    let prompt_text = bound_prompt.as_deref().unwrap_or(&shot.direction);
    let (prompt_cur, prompt_sel) =
        state.text_cursor_for_paint(TextInputTarget::ShotPrompt, prompt_text);
    if editing_prompt {
        state.text_cursor.last_multiline_metrics.set(Some(
            crate::state_types::TextMultilineMetrics {
                target: TextInputTarget::ShotPrompt,
                max_w: (prompt_box[2] - prompt_box[0] - 16.0).max(16.0),
                bold: false,
                size_pct: 84,
                scale: controls.scale,
                font_px: controls.font_px,
            },
        ));
    }
    controls.paint_editable_text(
        fs,
        swash,
        buf,
        width,
        height,
        TextFieldPaint {
            target: TextInputTarget::ShotPrompt,
            box_rect: prompt_box,
            pad_x: 8.0,
            pad_y: 6.0,
            raw_text: prompt_text,
            unfocused_override: None,
            placeholder: i18n.t("plan.visual_prompt_placeholder"),
            focused_prefix: None,
            focused: editing_prompt,
            cursor_byte: prompt_cur,
            affinity_before: state.text_cursor.affinity_before,
            selection: prompt_sel,
            ime_preedit: state.ime_preedit.as_deref(),
            bold: false,
            size_pct: 84,
            multiline: true,
            text_ink: color_from_argb(if editing_prompt { ACCENT_AMBER } else { TEXT_PRIMARY }),
            placeholder_ink: color_from_argb(TEXT_MUTED),
            caret_color: ACCENT_AMBER,
            selection_bg: 0xFF26_4F78,
            register_hit: true,
        },
    );
    ry += prompt_h + 10.0;

    // 4. Assigned & Unassigned Dialogue Lines + `+ Add Line`
    let unassigned_ids: BTreeSet<String> = state.project.unassigned_line_ids().into_iter().collect();
    let cnt_s = shot.lines.len().to_string();
    let un_s = unassigned_ids.len().to_string();
    let header_txt = if unassigned_ids.is_empty() {
        i18n.tf("plan.shot_lines", &[("count", &cnt_s)])
    } else {
        format!(
            "{} | {}",
            i18n.tf("plan.shot_lines", &[("count", &cnt_s)]),
            i18n.tf("plan.unassigned_lines", &[("count", &un_s)])
        )
    };
    let add_line_lbl = i18n.t("plan.add_line");
    let add_line_w = (controls.width(fs, add_line_lbl) + 16.0).ceil().max(96.0);
    controls.text_styled(
        fs,
        swash,
        buf,
        width,
        height,
        rx,
        ry + 3.0,
        (rx + rw - add_line_w - 8.0) as i32,
        &header_txt,
        true,
        88,
        color_from_argb(if unassigned_ids.is_empty() {
            TEXT_PRIMARY
        } else {
            ACCENT_AMBER
        }),
    );
    controls.button(
        fs,
        swash,
        buf,
        width,
        height,
        [rx + rw - add_line_w, ry, rx + rw, ry + 24.0],
        add_line_lbl,
        ACCENT_BLUE,
        color_from_argb(TEXT_PRIMARY),
        Action::AddLine,
    );
    ry += 28.0;

    let btn_w = 88.0;
    if shot.lines.is_empty() {
        controls.text_styled(
            fs,
            swash,
            buf,
            width,
            height,
            rx + 6.0,
            ry,
            (rx + rw) as i32,
            i18n.t("plan.no_lines_in_shot"),
            false,
            84,
            color_from_argb(TEXT_MUTED),
        );
        ry += 22.0;
    } else {
        for lref in &shot.lines {
            if ry > right[3] - 116.0 {
                break;
            }
            if let Some((line_idx, line)) = state
                .project
                .lines
                .iter()
                .enumerate()
                .find(|(_, l)| l.id == lref.line_id)
            {
                let text = format!("[{}] #{}f | {}", line.speaker, lref.offset_frames, line.text);
                let nudge_w = 34.0;
                let unassign_x = rx + rw - btn_w;
                let plus_x = unassign_x - nudge_w - 4.0;
                let minus_x = plus_x - nudge_w - 4.0;
                let text_w = (minus_x - rx - 14.0).max(80.0);
                let (_, meas_h) = controls.measure_wrapped(fs, &text, false, 82, text_w);
                let row_h = (meas_h + 10.0).clamp(28.0, 44.0);
                if ry + row_h > right[3] - 96.0 {
                    break;
                }
                rect(buf, width, height, rx as i32, ry as i32, rw as i32, row_h as i32, 0xFF14_1B26);
                rect_border(buf, width, height, rx as i32, ry as i32, rw as i32, row_h as i32, 1, BORDER);
                controls.text_wrapped(
                    fs,
                    swash,
                    buf,
                    width,
                    height,
                    rx + 6.0,
                    ry + 4.0,
                    text_w,
                    ry + row_h - 2.0,
                    &text,
                    false,
                    82,
                    color_from_argb(TEXT_PRIMARY),
                );
                let by = ry + ((row_h - 22.0) * 0.5).max(2.0);
                controls.button(
                    fs,
                    swash,
                    buf,
                    width,
                    height,
                    [minus_x, by, minus_x + nudge_w, by + 22.0],
                    "-6f",
                    SURFACE_ALT,
                    color_from_argb(TEXT_PRIMARY),
                    Action::NudgeShotLineOffset(line_idx, -6),
                );
                controls.button(
                    fs,
                    swash,
                    buf,
                    width,
                    height,
                    [plus_x, by, plus_x + nudge_w, by + 22.0],
                    "+6f",
                    SURFACE_ALT,
                    color_from_argb(TEXT_PRIMARY),
                    Action::NudgeShotLineOffset(line_idx, 6),
                );
                controls.button(
                    fs,
                    swash,
                    buf,
                    width,
                    height,
                    [unassign_x, by, rx + rw - 3.0, by + 22.0],
                    i18n.t("audio.unassign"),
                    SURFACE_ALT,
                    color_from_argb(TEXT_PRIMARY),
                    Action::ToggleLineShotAssignment(line_idx),
                );
                ry += row_h + 4.0;
            }
        }
    }

    for (line_idx, line) in state.project.lines.iter().enumerate() {
        if !unassigned_ids.contains(&line.id) {
            continue;
        }
        if ry > right[3] - 86.0 {
            break;
        }
        let pill_w = controls.pill(
            fs,
            swash,
            buf,
            width,
            height,
            rx + 4.0,
            ry + 2.0,
            i18n.t("plan.badge.unassigned"),
            ACCENT_AMBER,
            color_from_argb(0xFF0A_0D12),
        );
        let text = format!("[{}] {}", line.speaker, line.text);
        let text_clip = (rx + rw - btn_w - 8.0).max(rx + pill_w + 24.0);
        controls.text_styled(
            fs,
            swash,
            buf,
            width,
            height,
            rx + pill_w + 10.0,
            ry + 3.0,
            text_clip as i32,
            &text,
            false,
            82,
            color_from_argb(ACCENT_AMBER),
        );
        controls.button(
            fs,
            swash,
            buf,
            width,
            height,
            [rx + rw - btn_w, ry, rx + rw, ry + 23.0],
            i18n.t("audio.assign_shot"),
            ACCENT_BLUE,
            color_from_argb(TEXT_PRIMARY),
            Action::ToggleLineShotAssignment(line_idx),
        );
        ry += 27.0;
    }
    ry += 4.0;

    // 5. Cast & Reference Sheets + Compact Change Impact footer
    if ry < right[3] - 48.0 && !shot.sheet_ids.is_empty() {
        controls.text_styled(
            fs,
            swash,
            buf,
            width,
            height,
            rx,
            ry,
            (rx + rw) as i32,
            i18n.t("plan.sheets_in_shot"),
            true,
            84,
            color_from_argb(TEXT_PRIMARY),
        );
        ry += 20.0;
        let names: Vec<String> = shot
            .sheet_ids
            .iter()
            .filter_map(|sid| state.project.sheet(sid))
            .map(|sh| {
                let lock = if sh.locked {
                    i18n.t("characters.locked")
                } else {
                    i18n.t("characters.unlocked")
                };
                format!("{} ({}) [{}]", sh.character_id, sh.age, lock)
            })
            .collect();
        let cast_line = names.join(" | ");
        let h = controls.text_wrapped(
            fs,
            swash,
            buf,
            width,
            height,
            rx + 6.0,
            ry,
            rw - 12.0,
            right[3] - 28.0,
            &cast_line,
            false,
            82,
            color_from_argb(TEXT_MUTED),
        );
        ry += h + 6.0;
    }

    if ry < right[3] - 22.0 {
        let imp_txt = format!("{}: {}", i18n.t("plan.impact_title"), state.localized_impact_summary());
        let imp_col = if impact.stale_shot_count > 0
            || impact.stale_line_count > 0
            || !impact.missing_files.is_empty()
        {
            ACCENT_AMBER
        } else {
            STATUS_PASS
        };
        controls.text_styled(
            fs,
            swash,
            buf,
            width,
            height,
            rx,
            ry,
            (rx + rw) as i32,
            &imp_txt,
            true,
            82,
            color_from_argb(imp_col),
        );
        if let Some(StaleStatus::NeedsRefresh { reasons }) = impact.shot_statuses.get(&shot.id) {
            if let Some(first) = reasons.first() {
                let localized_reason = state.localize_impact_reason(first);
                controls.text_wrapped(
                    fs,
                    swash,
                    buf,
                    width,
                    height,
                    rx,
                    ry + 18.0,
                    rw,
                    right[3] - 6.0,
                    &localized_reason,
                    false,
                    78,
                    color_from_argb(ACCENT_AMBER),
                );
            }
        }
    }
}
