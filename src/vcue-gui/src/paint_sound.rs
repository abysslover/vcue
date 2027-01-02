//! Tab 3 (`3. Audio`): dialogue `Line` list with `+ Add Line`, `Delete Line`, editable Speaker
//! (`TextInputTarget::LineSpeaker`) & Dialogue Text (`TextInputTarget::ActiveLineText`),
//! scrollable rows showing assigned Shot (`Shot #N` or `Unassigned`), real WAV peak bars,
//! BGM timeline strip with explicit silence gaps, and primary `Next: Video ->` stepper.

use crate::paint::paint_panel;
use crate::paint_sound_bgm::paint_bgm_studio_panel;
use crate::speaker_palette::{collect_chapter_speaker_legend, resolve_speaker_style_in_project};
use crate::state::WorkbenchState;
use cosmic_text::{FontSystem, SwashCache};
use std::collections::{BTreeMap, BTreeSet};
use vcue_gui_primitives::{
    controls::{Action, Controls, FilePickerKind, Rect, TextFieldPaint, TextInputTarget},
    pixels::{color_from_argb, hline, rect, rect_border},
    ACCENT_AMBER, ACCENT_BLUE, BORDER, STATUS_FAIL, STATUS_LOCKED, STATUS_LOOK, STATUS_PASS,
    SURFACE_ALT, TEXT_MUTED, TEXT_PRIMARY,
};

#[allow(clippy::too_many_arguments)]
pub(crate) fn paint_sound_tab(
    state: &WorkbenchState,
    controls: &mut Controls,
    fs: &mut FontSystem,
    swash: &mut SwashCache,
    buf: &mut [u32],
    width: usize,
    height: usize,
    bounds: Rect,
) {
    let gap = 10.0;
    let total_h = bounds[3] - bounds[1];
    let has_cands = !state.project.chapter.bgm_candidates.is_empty();
    let top_ratio = if has_cands { 0.44 } else { 0.56 };
    let top_h = (total_h * top_ratio).clamp(200.0, 420.0);
    let top: Rect = [bounds[0], bounds[1], bounds[2], bounds[1] + top_h];
    let bottom: Rect = [bounds[0], top[3] + gap, bounds[2], bounds[3]];

    paint_panel(buf, width, height, top);
    paint_panel(buf, width, height, bottom);

    paint_dialogue_lines(state, controls, fs, swash, buf, width, height, top);
    paint_bgm_studio_panel(state, controls, fs, swash, buf, width, height, bottom);
}

#[allow(clippy::too_many_arguments)]
fn paint_dialogue_lines(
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
    // Top action toolbar from right to left (measured dynamically so [key] suffixes never clip)
    let next_lbl = i18n.t("stepper.next_video");
    let spk_lbl_pre = i18n.tf("audio.speaker_btn", &[("state", state.audio_output_status())]);
    let pf_lbl = i18n.t("audio.prefilter_short");
    let gen_lbl = i18n.t("audio.voice_mock_short");
    let wav_lbl = if state.is_demo {
        i18n.t("audio.touch_audio")
    } else {
        i18n.t("audio.import_wav_short")
    };
    let del_lbl = i18n.t("audio.delete_line");
    let add_lbl = i18n.t("audio.add_line");

    let next_w = (controls.width(fs, next_lbl) + 14.0).ceil().max(116.0);
    let spk_w = (controls.width(fs, &spk_lbl_pre) + 14.0).ceil().max(120.0);
    let pf_w = (controls.width(fs, pf_lbl) + 14.0).ceil().max(80.0);
    let gen_w = (controls.width(fs, gen_lbl) + 14.0).ceil().max(94.0);
    let wav_w = (controls.width(fs, wav_lbl) + 14.0).ceil().max(94.0);
    let del_w = (controls.width(fs, del_lbl) + 14.0).ceil().max(88.0);
    let add_w = (controls.width(fs, add_lbl) + 14.0).ceil().max(88.0);

    let next_x = bounds[2] - next_w - 10.0;
    let spk_x = next_x - spk_w - 5.0;
    let pf_x = spk_x - pf_w - 5.0;
    let gen_x = pf_x - gen_w - 5.0;
    let wav_x = gen_x - wav_w - 5.0;
    let del_x = wav_x - del_w - 5.0;
    let add_x = del_x - add_w - 5.0;

    let cnt_s = state.project.lines.len().to_string();
    let title = i18n.tf("audio.count_title", &[("count", &cnt_s)]);
    controls.text_styled(
        fs,
        swash,
        buf,
        width,
        height,
        bounds[0] + 12.0,
        bounds[1] + 10.0,
        (add_x - 8.0).max(bounds[0] + 120.0) as i32,
        &title,
        true,
        96,
        color_from_argb(TEXT_PRIMARY),
    );

    controls.button(
        fs,
        swash,
        buf,
        width,
        height,
        [add_x, bounds[1] + 8.0, add_x + add_w, bounds[1] + 32.0],
        i18n.t("audio.add_line"),
        ACCENT_BLUE,
        color_from_argb(TEXT_PRIMARY),
        Action::AddLine,
    );
    controls.button(
        fs,
        swash,
        buf,
        width,
        height,
        [del_x, bounds[1] + 8.0, del_x + del_w, bounds[1] + 32.0],
        i18n.t("audio.delete_line"),
        0xFF3A_1A1E,
        color_from_argb(STATUS_FAIL),
        Action::DeleteLine(state.selected_line),
    );
    if state.is_demo {
        controls.button(
            fs,
            swash,
            buf,
            width,
            height,
            [wav_x, bounds[1] + 8.0, wav_x + wav_w, bounds[1] + 32.0],
            i18n.t("audio.touch_audio"),
            SURFACE_ALT,
            color_from_argb(TEXT_MUTED),
            Action::TouchLineAudio,
        );
    } else {
        controls.button(
            fs,
            swash,
            buf,
            width,
            height,
            [wav_x, bounds[1] + 8.0, wav_x + wav_w, bounds[1] + 32.0],
            i18n.t("audio.import_wav_short"),
            SURFACE_ALT,
            color_from_argb(TEXT_PRIMARY),
            Action::OpenFilePicker(FilePickerKind::VoiceWav),
        );
    }
    controls.button(
        fs,
        swash,
        buf,
        width,
        height,
        [gen_x, bounds[1] + 8.0, gen_x + gen_w, bounds[1] + 32.0],
        i18n.t("audio.voice_mock_short"),
        ACCENT_BLUE,
        color_from_argb(TEXT_PRIMARY),
        Action::GenerateVoiceMock(state.selected_line),
    );
    controls.button(
        fs,
        swash,
        buf,
        width,
        height,
        [pf_x, bounds[1] + 8.0, pf_x + pf_w, bounds[1] + 32.0],
        i18n.t("audio.prefilter_short"),
        SURFACE_ALT,
        color_from_argb(STATUS_PASS),
        Action::RunAudioPrefilter,
    );
    let spk_lbl = i18n.tf("audio.speaker_btn", &[("state", state.audio_output_status())]);
    controls.button(
        fs,
        swash,
        buf,
        width,
        height,
        [spk_x, bounds[1] + 8.0, spk_x + spk_w, bounds[1] + 32.0],
        &spk_lbl,
        if state.audio_muted { STATUS_LOOK } else { SURFACE_ALT },
        color_from_argb(if state.audio_muted { 0xFF0A_0D12 } else { TEXT_PRIMARY }),
        Action::ToggleAudioOutput,
    );
    controls.button(
        fs,
        swash,
        buf,
        width,
        height,
        [next_x, bounds[1] + 8.0, next_x + next_w, bounds[1] + 32.0],
        i18n.t("stepper.next_video"),
        STATUS_PASS,
        color_from_argb(0xFF0A_0D12),
        Action::NextWorkflowStep,
    );

    let mut y = bounds[1] + 40.0;
    // Compact per-speaker legend strip across active dialogue lines
    let speaker_legend = collect_chapter_speaker_legend(&state.project, i18n.active_code());
    if !speaker_legend.is_empty() {
        let bx = bounds[0] + 12.0;
        let max_x = bounds[2] - 12.0;
        let mut lx = bx;
        let prefix = i18n.t("v0.wave.speakers_label");
        let pw = controls.width(fs, prefix) * 0.74;
        if lx + pw + 8.0 < max_x {
            controls.text_styled(
                fs,
                swash,
                buf,
                width,
                height,
                lx,
                y + 2.0,
                max_x as i32,
                prefix,
                true,
                74,
                color_from_argb(TEXT_MUTED),
            );
            lx += pw + 8.0;
        }
        for spk in &speaker_legend {
            let nw = (controls.width(fs, &spk.display_name) * 0.74).clamp(16.0, 96.0);
            let cw = 14.0 + nw + 6.0;
            if lx + cw > max_x {
                break;
            }
            rect(buf, width, height, lx as i32, y as i32, cw as i32, 16, spk.clip_fill);
            rect_border(buf, width, height, lx as i32, y as i32, cw as i32, 16, 1, spk.clip_border);
            rect(buf, width, height, lx as i32 + 3, y as i32 + 3, 6, 10, spk.wave_bar);
            controls.text_styled(
                fs,
                swash,
                buf,
                width,
                height,
                lx + 12.0,
                y + 1.0,
                (lx + cw - 3.0) as i32,
                &spk.display_name,
                true,
                72,
                color_from_argb(spk.text_tint),
            );
            lx += cw + 5.0;
        }
        y += 20.0;
    }
    if !state.line_timing_violations.is_empty() {
        let bx = bounds[0] + 12.0;
        let bw = (bounds[2] - bounds[0] - 24.0).max(120.0);
        rect(buf, width, height, bx as i32, y as i32, bw as i32, 24, 0xFF2B_2110);
        rect_border(buf, width, height, bx as i32, y as i32, bw as i32, 24, 1, ACCENT_AMBER);
        let vc_s = state.line_timing_violations.len().to_string();
        let msg = i18n.tf(
            "audio.timing_warn",
            &[("count", &vc_s), ("detail", &state.line_timing_violations[0].message_ko)],
        );
        controls.text_styled(
            fs, swash, buf, width, height, bx + 8.0, y + 4.0, (bx + bw - 8.0) as i32,
            &msg, true, 82, color_from_argb(ACCENT_AMBER),
        );
        y += 28.0;
    }

    if state.project.lines.is_empty() {
        controls.text_styled(
            fs,
            swash,
            buf,
            width,
            height,
            bounds[0] + 14.0,
            y + 8.0,
            (bounds[2] - 14.0) as i32,
            i18n.t("audio.empty"),
            false,
            90,
            color_from_argb(TEXT_MUTED),
        );
        return;
    }

    let unassigned_ids: BTreeSet<String> = state.project.unassigned_line_ids().into_iter().collect();
    let cur_shot_offsets: BTreeMap<&str, u32> = state
        .current_shot()
        .map(|s| s.lines.iter().map(|r| (r.line_id.as_str(), r.offset_frames)).collect())
        .unwrap_or_default();

    // Map each line_id to its 1-based shot index in chapter order
    let mut line_shot_num: BTreeMap<&str, usize> = BTreeMap::new();
    for (s_idx, sid) in state.project.chapter.shot_ids.iter().enumerate() {
        if let Some(shot) = state.project.shot(sid) {
            for lr in &shot.lines {
                line_shot_num.entry(lr.line_id.as_str()).or_insert(s_idx + 1);
            }
        }
    }

    let row_h = 78.0;
    let row_gap = 7.0;
    let avail_h = (bounds[3] - 32.0 - y).max(row_h);
    let visible_rows = ((avail_h / (row_h + row_gap)).floor() as usize).max(1);
    let need_scroll = state.project.lines.len() > visible_rows;
    let list_bottom = if need_scroll {
        bounds[3] - 32.0
    } else {
        bounds[3] - 8.0
    };
    let start = state.line_scroll.min(state.project.lines.len().saturating_sub(1));

    for (idx, line) in state.project.lines.iter().enumerate().skip(start) {
        if y + row_h > list_bottom {
            break;
        }
        let selected = idx == state.selected_line;
        let spk_style = resolve_speaker_style_in_project(
            &state.project,
            &line.speaker,
            &line.voice_id,
            i18n.active_code(),
        );
        let row: Rect = [bounds[0] + 12.0, y, bounds[2] - 12.0, y + row_h];
        let (rx0, ry0, rw, rh) = (
            row[0] as i32,
            row[1] as i32,
            (row[2] - row[0]) as i32,
            row_h as i32,
        );
        rect(buf, width, height, rx0, ry0, rw, rh, if selected { 0xFF21_2D3D } else { SURFACE_ALT });
        rect_border(
            buf, width, height, rx0, ry0, rw, rh,
            if selected { 2 } else { 1 },
            if selected { spk_style.wave_bar } else { BORDER },
        );
        // Per-speaker vertical color stripe on left edge of every dialogue line row
        rect(buf, width, height, rx0, ry0, 4, rh, spk_style.wave_bar);

        let wave_w = ((row[2] - row[0]) * 0.24).clamp(150.0, 260.0);
        let btn_col_w = 122.0;
        let btn_col_x = row[2] - wave_w - btn_col_w - 14.0;
        let cur_offset = cur_shot_offsets.get(line.id.as_str()).copied();
        let off_col_w = 96.0;
        let off_col_x = btn_col_x - off_col_w - 8.0;
        let text_right = if cur_offset.is_some() {
            off_col_x - 8.0
        } else {
            btn_col_x - 10.0
        };

        // SelectLine target registered BEFORE editable Speaker/Text boxes so focused boxes win hits
        controls.target([row[0], row[1], text_right, row[3]], Action::SelectLine(idx));

        // Editable Speaker box + Dialogue Text box
        let spk_box_w = 128.0_f32.min((text_right - row[0] - 80.0).max(80.0));
        let spk_box: Rect = [row[0] + 8.0, row[1] + 5.0, row[0] + 8.0 + spk_box_w, row[1] + 31.0];
        let text_box: Rect = [spk_box[2] + 6.0, row[1] + 5.0, text_right, row[1] + 31.0];

        let editing_spk =
            state.is_editing_entity(TextInputTarget::LineSpeaker, &line.id, selected);
        let editing_line =
            state.is_editing_entity(TextInputTarget::ActiveLineText, &line.id, selected);

        rect(
            buf, width, height, spk_box[0] as i32, spk_box[1] as i32,
            (spk_box[2] - spk_box[0]) as i32, 26,
            if editing_spk { 0xFF13_2034 } else { spk_style.clip_fill },
        );
        rect(
            buf, width, height, spk_box[0] as i32, spk_box[1] as i32,
            5, 26, spk_style.wave_bar,
        );
        rect_border(
            buf, width, height, spk_box[0] as i32, spk_box[1] as i32,
            (spk_box[2] - spk_box[0]) as i32, 26,
            1, if editing_spk { ACCENT_AMBER } else { spk_style.clip_border },
        );
        let (spk_cur, spk_sel) =
            state.text_cursor_for_paint(TextInputTarget::LineSpeaker, &line.speaker);
        controls.paint_editable_text(
            fs,
            swash,
            buf,
            width,
            height,
            TextFieldPaint {
                target: TextInputTarget::LineSpeaker,
                box_rect: spk_box,
                pad_x: 9.0,
                pad_y: 4.0,
                raw_text: &line.speaker,
                unfocused_override: None,
                placeholder: i18n.t("audio.speaker"),
                focused_prefix: None,
                focused: editing_spk,
                cursor_byte: spk_cur,
                affinity_before: state.text_cursor.affinity_before,
                selection: spk_sel,
                ime_preedit: state.ime_preedit.as_deref(),
                bold: true,
                size_pct: 84,
                multiline: false,
                text_ink: color_from_argb(if editing_spk { ACCENT_AMBER } else { spk_style.text_tint }),
                placeholder_ink: color_from_argb(spk_style.text_tint),
                caret_color: ACCENT_AMBER,
                selection_bg: 0xFF26_4F78,
                register_hit: selected || editing_spk,
            },
        );

        if editing_line {
            rect(
                buf, width, height, text_box[0] as i32, text_box[1] as i32,
                (text_box[2] - text_box[0]) as i32, 26, 0xFF13_2034,
            );
            rect_border(
                buf, width, height, text_box[0] as i32, text_box[1] as i32,
                (text_box[2] - text_box[0]) as i32, 26, 1, ACCENT_AMBER,
            );
        }
        let (line_cur, line_sel) =
            state.text_cursor_for_paint(TextInputTarget::ActiveLineText, &line.text);
        controls.paint_editable_text(
            fs,
            swash,
            buf,
            width,
            height,
            TextFieldPaint {
                target: TextInputTarget::ActiveLineText,
                box_rect: text_box,
                pad_x: 6.0,
                pad_y: 4.0,
                raw_text: &line.text,
                unfocused_override: None,
                placeholder: i18n.t("audio.dialogue_placeholder"),
                focused_prefix: None,
                focused: editing_line,
                cursor_byte: line_cur,
                affinity_before: state.text_cursor.affinity_before,
                selection: line_sel,
                ime_preedit: state.ime_preedit.as_deref(),
                bold: true,
                size_pct: 88,
                multiline: false,
                text_ink: color_from_argb(if editing_line { ACCENT_AMBER } else { TEXT_PRIMARY }),
                placeholder_ink: color_from_argb(TEXT_MUTED),
                caret_color: ACCENT_AMBER,
                selection_bg: 0xFF26_4F78,
                register_hit: selected || editing_line,
            },
        );

        // Second row: Shot assignment badge + prefilter badge + WAV floor metrics
        let preview = state.line_audio_cache.get(&line.id);
        let (pf_label, pf_color, pf_ink, floor_text) =
            sound_line_prefilter_display(state, line);

        let mut px = row[0] + 10.0;
        let py = row[1] + 41.0;
        if unassigned_ids.contains(&line.id) {
            px += controls.pill(
                fs, swash, buf, width, height, px, py,
                i18n.t("plan.badge.unassigned"), ACCENT_AMBER, color_from_argb(0xFF0A_0D12),
            ) + 6.0;
        } else if let Some(&snum) = line_shot_num.get(line.id.as_str()) {
            let sn = snum.to_string();
            let s_lbl = i18n.tf("audio.assigned_to", &[("index", &sn)]);
            px += controls.pill(
                fs, swash, buf, width, height, px, py,
                &s_lbl, 0xFF26_3142, color_from_argb(TEXT_PRIMARY),
            ) + 6.0;
        }
        px += controls.pill(
            fs, swash, buf, width, height, px, py,
            &pf_label, pf_color, color_from_argb(pf_ink),
        ) + 8.0;

        controls.text_styled(
            fs, swash, buf, width, height, px, py + 2.0,
            text_right as i32, &floor_text, false, 80, color_from_argb(TEXT_MUTED),
        );

        let in_cur_shot = cur_offset.is_some();
        if let Some(offset) = cur_offset {
            let off_s = offset.to_string();
            let off_lbl = i18n.tf("audio.offset_fmt", &[("frames", &off_s)]);
            controls.text_styled(
                fs, swash, buf, width, height, off_col_x + 2.0, row[1] + 10.0,
                (off_col_x + off_col_w) as i32, &off_lbl, true, 80, color_from_argb(ACCENT_AMBER),
            );
            controls.button(
                fs, swash, buf, width, height,
                [off_col_x, row[1] + 38.0, off_col_x + 44.0, row[1] + 64.0],
                "-6f", SURFACE_ALT, color_from_argb(TEXT_PRIMARY), Action::NudgeShotLineOffset(idx, -6),
            );
            controls.button(
                fs, swash, buf, width, height,
                [off_col_x + 48.0, row[1] + 38.0, off_col_x + 92.0, row[1] + 64.0],
                "+6f", SURFACE_ALT, color_from_argb(TEXT_PRIMARY), Action::NudgeShotLineOffset(idx, 6),
            );
        }
        controls.button(
            fs, swash, buf, width, height,
            [btn_col_x, row[1] + 8.0, btn_col_x + btn_col_w, row[1] + 34.0],
            if in_cur_shot { i18n.t("audio.unassign") } else { i18n.t("audio.assign_shot") },
            if in_cur_shot { SURFACE_ALT } else { ACCENT_BLUE },
            color_from_argb(TEXT_PRIMARY),
            Action::ToggleLineShotAssignment(idx),
        );
        if !line.subtitle_only {
            controls.button(
                fs, swash, buf, width, height,
                [btn_col_x, row[1] + 38.0, btn_col_x + btn_col_w, row[1] + 64.0],
                i18n.t("audio.voice_mock_short"),
                SURFACE_ALT, color_from_argb(TEXT_PRIMARY), Action::GenerateVoiceMock(idx),
            );
        }

        let wave_rect: Rect = [row[2] - wave_w - 8.0, row[1] + 10.0, row[2] - 8.0, row[3] - 10.0];
        paint_real_wav_bars(
            state,
            controls,
            fs,
            swash,
            buf,
            width,
            height,
            wave_rect,
            preview,
            line.subtitle_only,
            line.audio.is_some(),
            spk_style.wave_bar,
        );

        y += row_h + row_gap;
    }

    if need_scroll {
        let sy = bounds[3] - 28.0;
        controls.button(
            fs, swash, buf, width, height,
            [bounds[0] + 12.0, sy, bounds[0] + 104.0, sy + 22.0],
            i18n.t("plan.scroll_up"), SURFACE_ALT, color_from_argb(TEXT_PRIMARY),
            Action::ScrollLineList(-1),
        );
        controls.button(
            fs, swash, buf, width, height,
            [bounds[0] + 110.0, sy, bounds[0] + 202.0, sy + 22.0],
            i18n.t("plan.scroll_down"), SURFACE_ALT, color_from_argb(TEXT_PRIMARY),
            Action::ScrollLineList(1),
        );
        let pos_txt = format!(
            "{} / {}",
            (state.line_scroll + 1).min(state.project.lines.len()),
            state.project.lines.len()
        );
        controls.text_styled(
            fs, swash, buf, width, height, bounds[0] + 214.0, sy + 3.0,
            (bounds[2] - 12.0) as i32, &pos_txt, false, 80, color_from_argb(TEXT_MUTED),
        );
    }
}

/// Resolve the Sound-tab prefilter badge `(label, bg, ink)` and floor hint text for a line,
/// distinguishing "Pending Check" (WAV linked on disk, cache cleared/deferred) from "No Audio".
pub fn sound_line_prefilter_display(
    state: &WorkbenchState,
    line: &vcue_model::Line,
) -> (String, u32, u32, String) {
    let i18n = &state.i18n;
    let preview = state.line_audio_cache.get(&line.id);
    let prefilter = state.prefilter_cache.get(&line.id);
    let has_linked_wav = line.audio.is_some();

    let (pf_label, pf_color, pf_ink) = if line.subtitle_only {
        (
            i18n.t("audio.subtitle_only_badge").to_string(),
            0xFF2B_3A4F,
            TEXT_PRIMARY,
        )
    } else {
        match prefilter {
            Some(rep) if rep.passed => {
                let sc = format!("{:.0}", rep.score_0_100);
                (
                    i18n.tf("audio.prefilter_score_pass", &[("score", &sc)]),
                    STATUS_PASS,
                    0xFF0A_0D12,
                )
            }
            Some(rep) => {
                let sc = format!("{:.0}", rep.score_0_100);
                (
                    i18n.tf("audio.prefilter_score_review", &[("score", &sc)]),
                    STATUS_LOOK,
                    0xFF0A_0D12,
                )
            }
            None => match preview {
                Some(p) if p.has_real_wav => (
                    i18n.t("audio.prefilter_pending").to_string(),
                    ACCENT_BLUE,
                    TEXT_PRIMARY,
                ),
                None if has_linked_wav => (
                    i18n.t("audio.prefilter_pending").to_string(),
                    ACCENT_BLUE,
                    TEXT_PRIMARY,
                ),
                _ => (
                    i18n.t("audio.prefilter_missing").to_string(),
                    STATUS_LOCKED,
                    TEXT_PRIMARY,
                ),
            },
        }
    };

    let floor_text = if line.subtitle_only {
        i18n.t("audio.subtitle_only_hint").to_string()
    } else {
        match preview {
            Some(p) if p.has_real_wav => {
                let dur = format!("{:.2}", p.duration_sec);
                let lufs = format!("{:.1}", p.lufs);
                if p.silence_floor_ok {
                    i18n.tf("audio.floor_stable", &[("dur", &dur), ("lufs", &lufs)])
                } else {
                    i18n.tf("audio.floor_tail", &[("dur", &dur), ("lufs", &lufs)])
                }
            }
            None if has_linked_wav => i18n.t("audio.wav_pending_hint").to_string(),
            _ => i18n.t("audio.no_wav_hint").to_string(),
        }
    };

    (pf_label, pf_color, pf_ink, floor_text)
}

#[allow(clippy::too_many_arguments)]
fn paint_real_wav_bars(
    state: &WorkbenchState,
    controls: &mut Controls,
    fs: &mut FontSystem,
    swash: &mut SwashCache,
    buf: &mut [u32],
    width: usize,
    height: usize,
    bounds: Rect,
    preview: Option<&crate::state::LineAudioPreview>,
    subtitle_only: bool,
    has_linked_audio: bool,
    bar_color: u32,
) {
    let x0 = bounds[0] as i32;
    let y0 = bounds[1] as i32;
    let w = (bounds[2] - bounds[0]) as i32;
    let h = (bounds[3] - bounds[1]) as i32;
    rect(buf, width, height, x0, y0, w, h, 0xFF0E_131B);
    rect_border(buf, width, height, x0, y0, w, h, 1, BORDER);
    let mid_y = y0 + h / 2;
    hline(buf, width, height, x0 + 1, mid_y, w - 2, 0xFF23_2B3A);

    let Some(p) = preview.filter(|p| !subtitle_only && p.has_real_wav && !p.peaks.is_empty()) else {
        let (msg, col) = if subtitle_only {
            (state.i18n.t("audio.subtitle_only_box"), TEXT_MUTED)
        } else if preview.is_none() && has_linked_audio {
            (state.i18n.t("audio.wav_pending_box"), ACCENT_BLUE)
        } else {
            (state.i18n.t("audio.no_wav_box"), STATUS_LOCKED)
        };
        controls.text_styled(
            fs,
            swash,
            buf,
            width,
            height,
            bounds[0] + 10.0,
            (mid_y - 8) as f32,
            (bounds[2] - 6.0) as i32,
            msg,
            false,
            78,
            color_from_argb(col),
        );
        return;
    };

    let bins = p.peaks.len();
    let inner_w = (w - 8).max(1) as usize;
    let max_half = ((h - 8) / 2).max(2) as f32;
    for col in 0..inner_w {
        let b = (col * bins) / inner_w;
        let peak = p.peaks[b.min(bins - 1)];
        let px = x0 + 4 + col as i32;
        if peak <= 0.002 {
            rect(buf, width, height, px, mid_y - 1, 1, 2, 0xFF33_4155);
        } else {
            let bh = (peak * max_half).round().max(1.0) as i32;
            rect(buf, width, height, px, mid_y - bh, 1, bh * 2, bar_color);
        }
    }
}
