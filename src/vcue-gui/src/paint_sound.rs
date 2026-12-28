//! Tab 3 (`3. Audio`): dialogue `Line` list with `+ Add Line`, `Delete Line`, editable Speaker
//! (`TextInputTarget::LineSpeaker`) & Dialogue Text (`TextInputTarget::ActiveLineText`),
//! scrollable rows showing assigned Shot (`Shot #N` or `Unassigned`), real WAV peak bars,
//! BGM timeline strip with explicit silence gaps, and primary `Next: Video ->` stepper.

use crate::paint::paint_panel;
use crate::state::WorkbenchState;
use cosmic_text::{FontSystem, SwashCache};
use std::collections::{BTreeMap, BTreeSet};
use vcue_gui_primitives::{
    controls::{Action, Controls, FilePickerKind, Rect, TextInputTarget},
    pixels::{color_from_argb, hline, rect, rect_border, vline},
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
    let gap = 12.0;
    let total_h = bounds[3] - bounds[1];
    let top_h = (total_h * 0.58).clamp(250.0, 460.0);
    let top: Rect = [bounds[0], bounds[1], bounds[2], bounds[1] + top_h];
    let bottom: Rect = [bounds[0], top[3] + gap, bounds[2], bounds[3]];

    paint_panel(buf, width, height, top);
    paint_panel(buf, width, height, bottom);

    paint_dialogue_lines(state, controls, fs, swash, buf, width, height, top);
    paint_bgm_timeline_strip(state, controls, fs, swash, buf, width, height, bottom);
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
    // Top action toolbar from right to left (generous widths + concise labels, fits cleanly at 1280px+)
    let next_w = 128.0;
    let spk_w = 144.0;
    let pf_w = 84.0;
    let gen_w = 104.0;
    let wav_w = 104.0;
    let del_w = 96.0;
    let add_w = 96.0;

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
            if selected { ACCENT_BLUE } else { BORDER },
        );
        if selected {
            rect(buf, width, height, rx0, ry0, 4, rh, ACCENT_BLUE);
        }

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

        let editing_spk = selected && state.focused_text_input == Some(TextInputTarget::LineSpeaker);
        let editing_line =
            selected && state.focused_text_input == Some(TextInputTarget::ActiveLineText);

        rect(
            buf, width, height, spk_box[0] as i32, spk_box[1] as i32,
            (spk_box[2] - spk_box[0]) as i32, 26,
            if editing_spk { 0xFF13_2034 } else { 0xFF14_1B26 },
        );
        rect_border(
            buf, width, height, spk_box[0] as i32, spk_box[1] as i32,
            (spk_box[2] - spk_box[0]) as i32, 26,
            1, if editing_spk { ACCENT_AMBER } else { BORDER },
        );
        let spk_disp = if editing_spk {
            let pre = state.ime_preedit.as_deref().unwrap_or("");
            if pre.is_empty() { format!("{}|", line.speaker) } else { format!("{}[{}]|", line.speaker, pre) }
        } else if line.speaker.is_empty() {
            i18n.t("audio.speaker").to_string()
        } else {
            line.speaker.clone()
        };
        controls.text_styled(
            fs, swash, buf, width, height, spk_box[0] + 6.0, spk_box[1] + 4.0,
            (spk_box[2] - 4.0) as i32, &spk_disp, true, 84,
            color_from_argb(if editing_spk { ACCENT_AMBER } else { ACCENT_BLUE }),
        );
        if selected {
            controls.target(spk_box, Action::FocusTextInput(TextInputTarget::LineSpeaker));
        }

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
        let line_disp = if editing_line {
            let pre = state.ime_preedit.as_deref().unwrap_or("");
            if pre.is_empty() { format!("{}|", line.text) } else { format!("{}[{}]|", line.text, pre) }
        } else if line.text.is_empty() {
            i18n.t("audio.dialogue_placeholder").to_string()
        } else {
            line.text.clone()
        };
        controls.text_styled(
            fs, swash, buf, width, height, text_box[0] + 6.0, text_box[1] + 4.0,
            text_right as i32, &line_disp, true, 88,
            color_from_argb(if editing_line {
                ACCENT_AMBER
            } else if line.text.is_empty() {
                TEXT_MUTED
            } else {
                TEXT_PRIMARY
            }),
        );
        if selected {
            controls.target(text_box, Action::FocusTextInput(TextInputTarget::ActiveLineText));
        }

        // Second row: Shot assignment badge + prefilter badge + WAV floor metrics
        let preview = state.line_audio_cache.get(&line.id);
        let prefilter = state.prefilter_cache.get(&line.id);
        let (pf_label, pf_color, pf_ink) = match prefilter {
            Some(rep) if rep.passed => {
                let sc = format!("{:.0}", rep.score_0_100);
                (i18n.tf("audio.prefilter_score_pass", &[("score", &sc)]), STATUS_PASS, 0xFF0A_0D12)
            }
            Some(rep) => {
                let sc = format!("{:.0}", rep.score_0_100);
                (i18n.tf("audio.prefilter_score_review", &[("score", &sc)]), STATUS_LOOK, 0xFF0A_0D12)
            }
            None => match preview {
                Some(p) if p.has_real_wav => {
                    (i18n.t("audio.prefilter_pending").to_string(), ACCENT_BLUE, TEXT_PRIMARY)
                }
                _ => (i18n.t("audio.prefilter_missing").to_string(), STATUS_LOCKED, TEXT_PRIMARY),
            },
        };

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

        let floor_text = match preview {
            Some(p) if p.has_real_wav => {
                let dur = format!("{:.2}", p.duration_sec);
                let lufs = format!("{:.1}", p.lufs);
                if p.silence_floor_ok {
                    i18n.tf("audio.floor_stable", &[("dur", &dur), ("lufs", &lufs)])
                } else {
                    i18n.tf("audio.floor_tail", &[("dur", &dur), ("lufs", &lufs)])
                }
            }
            _ => i18n.t("audio.no_wav_hint").to_string(),
        };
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
        controls.button(
            fs, swash, buf, width, height,
            [btn_col_x, row[1] + 38.0, btn_col_x + btn_col_w, row[1] + 64.0],
            i18n.t("audio.voice_mock_short"),
            SURFACE_ALT, color_from_argb(TEXT_PRIMARY), Action::GenerateVoiceMock(idx),
        );

        let wave_rect: Rect = [row[2] - wave_w - 8.0, row[1] + 10.0, row[2] - 8.0, row[3] - 10.0];
        paint_real_wav_bars(state, controls, fs, swash, buf, width, height, wave_rect, preview);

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
) {
    let x0 = bounds[0] as i32;
    let y0 = bounds[1] as i32;
    let w = (bounds[2] - bounds[0]) as i32;
    let h = (bounds[3] - bounds[1]) as i32;
    rect(buf, width, height, x0, y0, w, h, 0xFF0E_131B);
    rect_border(buf, width, height, x0, y0, w, h, 1, BORDER);
    let mid_y = y0 + h / 2;
    hline(buf, width, height, x0 + 1, mid_y, w - 2, 0xFF23_2B3A);

    let Some(p) = preview.filter(|p| p.has_real_wav && !p.peaks.is_empty()) else {
        controls.text_styled(
            fs,
            swash,
            buf,
            width,
            height,
            bounds[0] + 10.0,
            (mid_y - 8) as f32,
            (bounds[2] - 6.0) as i32,
            state.i18n.t("audio.no_wav_box"),
            false,
            78,
            color_from_argb(STATUS_LOCKED),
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
            rect(buf, width, height, px, mid_y - bh, 1, bh * 2, STATUS_PASS);
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn paint_bgm_timeline_strip(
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
    let x = bounds[0] + 14.0;
    let w = (bounds[2] - bounds[0] - 28.0).max(160.0);

    let bgm_passed = state
        .bgm_prefilter_cache
        .values()
        .filter(|r| r.passed)
        .count();
    let bgm_title = if state.bgm_prefilter_cache.is_empty() {
        i18n.t("audio.bgm_timeline").to_string()
    } else {
        let p_s = bgm_passed.to_string();
        let t_s = state.bgm_prefilter_cache.len().to_string();
        i18n.tf("audio.bgm_timeline_pf", &[("passed", &p_s), ("total", &t_s)])
    };
    let bgm_title = if state.project.chapter.bgm_candidates.is_empty() {
        bgm_title
    } else {
        let sel_lbl = state
            .project
            .chapter
            .selected_bgm_candidate()
            .map(|c| c.label.as_str())
            .unwrap_or("none");
        format!(
            "{bgm_title} | BGM Candidates: {} (Selected: {sel_lbl})",
            state.project.chapter.bgm_candidates.len()
        )
    };
    controls.text_styled(
        fs, swash, buf, width, height, x, bounds[1] + 10.0,
        (bounds[2] - 180.0) as i32, &bgm_title, true, 96, color_from_argb(TEXT_PRIMARY),
    );
    controls.button(
        fs, swash, buf, width, height,
        [bounds[2] - 170.0, bounds[1] + 8.0, bounds[2] - 14.0, bounds[1] + 32.0],
        i18n.t("audio.generate_bgm_mock"),
        ACCENT_BLUE, color_from_argb(TEXT_PRIMARY), Action::GenerateBgmMock,
    );

    let spans = state.project.computed_shot_spans();
    let total_frames = state.project.total_frames().max(1);
    let strip_top = bounds[1] + 40.0;
    let shot_bar_h = 32.0;
    let bgm_bar_y = strip_top + shot_bar_h + 8.0;
    let bgm_bar_h = 52.0;

    if spans.is_empty() {
        controls.text_styled(
            fs, swash, buf, width, height, x, strip_top, (bounds[2] - 14.0) as i32,
            i18n.t("audio.bgm_no_shots"), false, 88, color_from_argb(TEXT_MUTED),
        );
        return;
    }

    rect(buf, width, height, x as i32, strip_top as i32, w as i32, shot_bar_h as i32, 0xFF12_161E);
    rect_border(buf, width, height, x as i32, strip_top as i32, w as i32, shot_bar_h as i32, 1, BORDER);

    let total_f = total_frames as f32;
    for span in &spans {
        let sx = x + (span.start_frame as f32 / total_f) * w;
        let sw = ((span.duration_frames as f32 / total_f) * w).max(20.0);
        let title = state
            .project
            .shot(&span.shot_id)
            .map(|s| s.title.as_str())
            .unwrap_or(&span.shot_id);
        vline(buf, width, height, sx as i32, strip_top as i32, shot_bar_h as i32, BORDER);
        controls.text_styled(
            fs, swash, buf, width, height, sx + 6.0, strip_top + 7.0,
            (sx + sw - 4.0) as i32, title, false, 80, color_from_argb(TEXT_PRIMARY),
        );
    }

    rect(buf, width, height, x as i32, bgm_bar_y as i32, w as i32, bgm_bar_h as i32, 0xFF11_151C);
    let mut hx = x as i32 + 6;
    while hx < (x + w) as i32 - 4 {
        vline(buf, width, height, hx, bgm_bar_y as i32 + 2, bgm_bar_h as i32 - 4, 0xFF1B_2230);
        hx += 10;
    }
    rect_border(buf, width, height, x as i32, bgm_bar_y as i32, w as i32, bgm_bar_h as i32, 1, BORDER);

    let mut resolved: Vec<(u32, u32, &vcue_model::BgmRegion)> = state
        .project
        .chapter
        .bgm_regions
        .iter()
        .filter_map(|r| state.project.resolve_bgm_region_frames(r).map(|(s, e)| (s, e, r)))
        .collect();
    resolved.sort_by_key(|(s, _, _)| *s);

    for &(sf, ef, region) in &resolved {
        let bx = x + (sf as f32 / total_f) * w;
        let bw = (((ef.saturating_sub(sf)) as f32 / total_f) * w).max(32.0);
        rect(buf, width, height, bx as i32, bgm_bar_y as i32 + 3, bw as i32, bgm_bar_h as i32 - 6, 0xFF1D_3557);
        rect_border(buf, width, height, bx as i32, bgm_bar_y as i32 + 3, bw as i32, bgm_bar_h as i32 - 6, 1, ACCENT_BLUE);
        let label = format!("BGM {} | {:.1}dB (duck {:.1}dB)", region.id, region.gain_db, region.duck_db);
        controls.text_styled(
            fs, swash, buf, width, height, bx + 6.0, bgm_bar_y + 7.0,
            (bx + bw - 4.0) as i32, &label, true, 80, color_from_argb(TEXT_PRIMARY),
        );
        let fi = region.fade_in_ms.to_string();
        let fo = region.fade_out_ms.to_string();
        let fade_txt = i18n.tf("audio.bgm_fade", &[("fin", &fi), ("fout", &fo)]);
        controls.text_styled(
            fs, swash, buf, width, height, bx + 6.0, bgm_bar_y + 27.0,
            (bx + bw - 4.0) as i32, &fade_txt, false, 76, color_from_argb(TEXT_MUTED),
        );
    }

    let mut cursor = 0u32;
    let mut silence_gaps: Vec<(u32, u32)> = Vec::new();
    for &(sf, ef, _) in &resolved {
        if sf > cursor + 4 {
            silence_gaps.push((cursor, sf));
        }
        cursor = cursor.max(ef);
    }
    if cursor + 4 < total_frames {
        silence_gaps.push((cursor, total_frames));
    }
    for (gs, ge) in &silence_gaps {
        let gx = x + (*gs as f32 / total_f) * w;
        let gw = (((ge - gs) as f32 / total_f) * w).max(40.0);
        rect_border(buf, width, height, gx as i32, bgm_bar_y as i32 + 3, gw as i32, bgm_bar_h as i32 - 6, 1, ACCENT_AMBER);
        controls.text_styled(
            fs, swash, buf, width, height, gx + 6.0, bgm_bar_y + 17.0,
            (gx + gw - 4.0) as i32, i18n.t("audio.bgm_silence_gap"),
            true, 80, color_from_argb(ACCENT_AMBER),
        );
    }

    let meter_y = bgm_bar_y + bgm_bar_h + 12.0;
    if meter_y + 36.0 <= bounds[3] - 4.0 {
        let duck_total = state
            .project
            .chapter
            .bgm_regions
            .first()
            .map(|r| r.gain_db + r.duck_db)
            .unwrap_or(-10.5);
        let db_s = format!("{duck_total:.1}");
        let gaps_s = silence_gaps.len().to_string();
        let summary = i18n.tf("audio.bgm_db_summary", &[("db", &db_s), ("gaps", &gaps_s)]);
        controls.text_styled(
            fs, swash, buf, width, height, x, meter_y, (bounds[2] - 14.0) as i32,
            &summary, true, 84, color_from_argb(TEXT_PRIMARY),
        );
        let bar_y = meter_y + 22.0;
        let bar_w = (w * 0.55).min(460.0);
        rect(buf, width, height, x as i32, bar_y as i32, bar_w as i32, 10, 0xFF1C_2430);
        rect(buf, width, height, x as i32, bar_y as i32, (bar_w * 0.88) as i32, 4, STATUS_PASS);
        let bgm_ratio = ((30.0 + duck_total) / 30.0).clamp(0.15, 0.8);
        rect(buf, width, height, x as i32, bar_y as i32 + 5, (bar_w * bgm_ratio) as i32, 5, ACCENT_BLUE);
    }
}
