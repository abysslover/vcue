//! V0 Top-Right Scrollable Whole-Chapter Bible Script panel (`effective_chapter_script`):
//! - Act headers (`1막: 복과 명령`, etc.) in amber/gold
//! - Verse-by-verse rows with verse number (`1절` / `v.1`) or `각색` / `Adapted` pill
//! - Color coding: God = warm gold (#FFE2A3), Characters = sky blue (#A8D8FF),
//!   subtitle_only = pale dimmed, Narrator = clean light gray
//! - Active shot's script entry highlighted in accent blue + click any entry to jump!

use crate::speaker_palette::{resolve_speaker_style_in_project, SpeakerRole};
use crate::state::WorkbenchState;
use cosmic_text::{FontSystem, SwashCache};
use vcue_core::{effective_chapter_script, is_god_speaker, ChapterTimeline};
use vcue_gui_primitives::{
    controls::{Action, Controls, Rect},
    pixels::{color_from_argb, hline, rect, rect_border},
    ACCENT_BLUE, BORDER, SURFACE_ALT, TEXT_MUTED, TEXT_PRIMARY,
};
use vcue_model::{effective_part_label, effective_shot_part_label, ScriptEntry};

const SCRIPT_BG: u32 = 0xFF1B_1E25;
const PART_CYAN: u32 = 0xFF38_BDF8;
const PART_BG: u32 = 0xFF17_2538;
const ACT_GOLD: u32 = 0xFFFF_D166;
const SUBTITLE_DIM: u32 = 0xFF7B_8494;
const ACTIVE_ROW_BG: u32 = 0xFF2F_6FB0;
const ADAPTED_PILL_BG: u32 = 0xFF3E_2D5C;

fn is_narrator_speaker(speaker: &str) -> bool {
    let low = speaker.trim().to_ascii_lowercase();
    matches!(
        low.as_str(),
        "narrator" | "내레이터" | "낭독" | "자막만" | "subtitle" | "subtitle_only" | ""
    )
}

fn display_speaker_name(state: &WorkbenchState, entry: &ScriptEntry) -> String {
    let raw = entry.speaker.trim();
    if is_god_speaker(raw) {
        return state.i18n.t("v0.speaker.god").to_string();
    }
    if entry.say == "subtitle_only" && is_narrator_speaker(raw) {
        return state.i18n.t("v0.speaker.subtitle_only").to_string();
    }
    if is_narrator_speaker(raw) {
        return state.i18n.t("v0.speaker.narrator").to_string();
    }
    if let Some(sh) = state.project.sheets.iter().find(|s| {
        s.character_id.eq_ignore_ascii_case(raw) || s.id.eq_ignore_ascii_case(raw)
    }) {
        return vcue_model::sheet_display_name(&state.project, sh, state.i18n.active_code());
    }
    match raw.to_ascii_lowercase().as_str() {
        "chr_era1_noah" | "noah" => "노아".to_string(),
        "chr_era1_shem" | "shem" => "셈".to_string(),
        "chr_era1_ham" | "ham" => "함".to_string(),
        "chr_era1_japheth" | "japheth" => "야벳".to_string(),
        _ => raw.to_string(),
    }
}

fn verse_gutter_label(state: &WorkbenchState, entry: &ScriptEntry) -> Option<String> {
    if entry.adapted {
        return None;
    }
    let raw = entry.verse.as_deref()?.trim();
    if raw.is_empty() {
        return None;
    }
    let num = raw.rsplit(':').next().unwrap_or(raw);
    Some(state.i18n.tf("v0.script.verse_fmt", &[("num", num)]))
}

fn entry_text_color(state: &WorkbenchState, entry: &ScriptEntry, active: bool) -> (u32, u32) {
    let style = resolve_speaker_style_in_project(
        &state.project,
        &entry.speaker,
        "",
        state.i18n.active_code(),
    );
    if active {
        return (0xFFFF_FFFF, style.wave_bar);
    }
    if entry.say == "subtitle_only" {
        return (SUBTITLE_DIM, SUBTITLE_DIM);
    }
    if style.role == SpeakerRole::Narrator {
        return (0xFFE2_E6EE, style.wave_bar);
    }
    (style.text_tint, style.wave_bar)
}

/// Paint the Top-Right scrollable Whole-Chapter Bible Script panel.
#[allow(clippy::too_many_arguments)]
pub(crate) fn paint_v0_script_panel(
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
    let (x0, y0, w, h) = (
        bounds[0] as i32,
        bounds[1] as i32,
        (bounds[2] - bounds[0]) as i32,
        (bounds[3] - bounds[1]) as i32,
    );
    rect(buf, width, height, x0, y0, w, h, SCRIPT_BG);
    rect_border(buf, width, height, x0, y0, w, h, 1, BORDER);

    let script = effective_chapter_script(&state.project);
    let pad = 10.0;
    let hx = bounds[0] + pad;
    let hy = bounds[1] + 6.0;

    // Header row: title + scroll buttons
    let btn_w = 46.0;
    let down_x = bounds[2] - pad - btn_w;
    let up_x = down_x - btn_w - 4.0;
    let title_str = format!("{} ({})", i18n.t("v0.script.title"), script.len());
    controls.text_styled(
        fs,
        swash,
        buf,
        width,
        height,
        hx,
        hy + 2.0,
        (up_x - 6.0) as i32,
        &title_str,
        true,
        92,
        color_from_argb(TEXT_PRIMARY),
    );
    controls.button(
        fs,
        swash,
        buf,
        width,
        height,
        [up_x, hy, up_x + btn_w, hy + 22.0],
        i18n.t("v0.script.scroll_up"),
        SURFACE_ALT,
        color_from_argb(TEXT_PRIMARY),
        Action::ScrollV0Script(-3),
    );
    controls.button(
        fs,
        swash,
        buf,
        width,
        height,
        [down_x, hy, down_x + btn_w, hy + 22.0],
        i18n.t("v0.script.scroll_down"),
        SURFACE_ALT,
        color_from_argb(TEXT_PRIMARY),
        Action::ScrollV0Script(3),
    );

    // Subtle legend hint
    let hint_y = hy + 24.0;
    controls.text_styled(
        fs,
        swash,
        buf,
        width,
        height,
        hx,
        hint_y,
        (bounds[2] - pad) as i32,
        i18n.t("v0.script.hint"),
        false,
        74,
        color_from_argb(TEXT_MUTED),
    );
    let list_top = hint_y + 18.0;
    hline(
        buf,
        width,
        height,
        bounds[0] as i32 + 1,
        (list_top - 2.0) as i32,
        (w - 2).max(0),
        BORDER,
    );

    if script.is_empty() {
        controls.text_styled(
            fs,
            swash,
            buf,
            width,
            height,
            hx,
            list_top + 12.0,
            (bounds[2] - pad) as i32,
            i18n.t("v0.script.empty"),
            false,
            84,
            color_from_argb(TEXT_MUTED),
        );
        return;
    }

    let list_bottom = bounds[3] - 6.0;
    let start = state.v0.script_scroll.min(script.len().saturating_sub(1));
    let active_shot_id = state.current_shot().map(|s| s.id.as_str());
    let gutter_w = 50.0;
    let text_x = bounds[0] + pad + gutter_w + 6.0;
    let text_w = (bounds[2] - pad - text_x).max(100.0);

    let mut y = list_top + 4.0;
    let mut last_part: Option<String> = None;
    let mut last_act: Option<&str> = None;
    let mut last_verse: Option<&str> = None;

    for entry in script.iter().skip(start) {
        if y + 20.0 > list_bottom {
            break;
        }

        // Part (`부`) banner above Act headers whenever effective Part changes
        let resolved_part = effective_part_label(
            entry.part_label.as_deref(),
            entry.act_label.as_deref(),
        )
        .or_else(|| {
            entry
                .shot_id
                .as_deref()
                .and_then(|sid| state.project.shot(sid))
                .and_then(effective_shot_part_label)
        });
        if let Some(part_lbl) = resolved_part {
            if last_part.as_deref() != Some(part_lbl.as_str()) {
                last_part = Some(part_lbl.clone());
                last_act = None;
                last_verse = None;
                let part_h = 24.0;
                if y + part_h > list_bottom {
                    break;
                }
                rect(
                    buf,
                    width,
                    height,
                    (bounds[0] + 6.0) as i32,
                    y as i32,
                    (w - 12).max(10),
                    part_h as i32,
                    PART_BG,
                );
                rect(
                    buf,
                    width,
                    height,
                    (bounds[0] + 6.0) as i32,
                    y as i32,
                    4,
                    part_h as i32,
                    PART_CYAN,
                );
                let part_banner = format!("=== {part_lbl} ===");
                controls.text_styled(
                    fs,
                    swash,
                    buf,
                    width,
                    height,
                    hx + 4.0,
                    y + 4.0,
                    (bounds[2] - pad) as i32,
                    &part_banner,
                    true,
                    90,
                    color_from_argb(PART_CYAN),
                );
                hline(
                    buf,
                    width,
                    height,
                    (bounds[0] + 8.0) as i32,
                    (y + part_h - 1.0) as i32,
                    (w - 16).max(0),
                    0xFF28_4263,
                );
                y += part_h + 4.0;
            }
        }

        // Act header when act_label changes (or on first visible row)
        if let Some(ref act_lbl) = entry.act_label {
            let trimmed = act_lbl.trim();
            if !trimmed.is_empty() && last_act != Some(trimmed) {
                last_act = Some(trimmed);
                last_verse = None;
                let hdr_h = 24.0;
                if y + hdr_h > list_bottom {
                    break;
                }
                rect(
                    buf,
                    width,
                    height,
                    (bounds[0] + 6.0) as i32,
                    y as i32,
                    (w - 12).max(10),
                    hdr_h as i32,
                    0xFF21_2631,
                );
                controls.text_styled(
                    fs,
                    swash,
                    buf,
                    width,
                    height,
                    hx + 2.0,
                    y + 4.0,
                    (bounds[2] - pad) as i32,
                    trimmed,
                    true,
                    86,
                    color_from_argb(ACT_GOLD),
                );
                hline(
                    buf,
                    width,
                    height,
                    (bounds[0] + 8.0) as i32,
                    (y + hdr_h - 1.0) as i32,
                    (w - 16).max(0),
                    0xFF33_3A46,
                );
                y += hdr_h + 4.0;
            }
        }

        let is_active = active_shot_id.is_some() && entry.shot_id.as_deref() == active_shot_id;
        let show_speaker = entry.adapted
            || is_god_speaker(&entry.speaker)
            || !is_narrator_speaker(&entry.speaker);
        let body_text = if show_speaker {
            format!("[{}] {}", display_speaker_name(state, entry), entry.text)
        } else {
            entry.text.clone()
        };

        let (_, measured_h) = controls.measure_wrapped(fs, &body_text, is_active, 86, text_w - 6.0);
        let row_h = (measured_h + 8.0).max(24.0);
        if y + 18.0 > list_bottom {
            break;
        }
        let row_bottom = (y + row_h).min(list_bottom);
        let row_rect: Rect = [bounds[0] + 6.0, y, bounds[2] - 6.0, row_bottom];

        if is_active {
            rect(
                buf,
                width,
                height,
                row_rect[0] as i32,
                row_rect[1] as i32,
                (row_rect[2] - row_rect[0]) as i32,
                (row_rect[3] - row_rect[1]) as i32,
                ACTIVE_ROW_BG,
            );
            rect(
                buf,
                width,
                height,
                row_rect[0] as i32,
                row_rect[1] as i32,
                4,
                (row_rect[3] - row_rect[1]) as i32,
                ACCENT_BLUE,
            );
        }

        // Left gutter: verse number or Adapted/각색 pill
        if entry.adapted {
            last_verse = None;
            let pill_lbl = i18n.t("v0.script.adapted");
            let pw = (gutter_w - 2.0).max(38.0);
            rect(
                buf,
                width,
                height,
                hx as i32,
                (y + 3.0) as i32,
                pw as i32,
                18,
                if is_active { 0xFF1D_3B66 } else { ADAPTED_PILL_BG },
            );
            controls.text_styled(
                fs,
                swash,
                buf,
                width,
                height,
                hx + 4.0,
                y + 4.0,
                (hx + pw - 2.0) as i32,
                pill_lbl,
                true,
                74,
                color_from_argb(0xFFE0_C8FF),
            );
        } else if let Some(v_lbl) = verse_gutter_label(state, entry) {
            let v_key = entry.verse.as_deref();
            if v_key != last_verse {
                last_verse = v_key;
                controls.text_styled(
                    fs,
                    swash,
                    buf,
                    width,
                    height,
                    hx + 2.0,
                    y + 4.0,
                    (hx + gutter_w) as i32,
                    &v_lbl,
                    true,
                    78,
                    color_from_argb(if is_active { 0xFFFF_FFFF } else { 0xFF8C_95A6 }),
                );
            }
        }

        // Wrapped script text with per-speaker color swatch & matching tint
        let (ink, swatch_col) = entry_text_color(state, entry, is_active);
        if entry.say != "subtitle_only" {
            rect(
                buf,
                width,
                height,
                (text_x - 5.0) as i32,
                (y + 4.0) as i32,
                3,
                ((row_bottom - y) as i32 - 8).max(10),
                swatch_col,
            );
        }
        controls.text_wrapped(
            fs,
            swash,
            buf,
            width,
            height,
            text_x,
            y + 3.0,
            text_w - 6.0,
            row_bottom - 2.0,
            &body_text,
            is_active,
            86,
            color_from_argb(ink),
        );

        // Click any entry -> jump to its shot start frame!
        if let Some(ref sid) = entry.shot_id {
            if let Some(span) = tl.spans.iter().find(|s| &s.shot_id == sid) {
                controls.target(row_rect, Action::JumpToScriptShot(span.shot_index));
            }
        }

        y = row_bottom + 3.0;
    }
}
