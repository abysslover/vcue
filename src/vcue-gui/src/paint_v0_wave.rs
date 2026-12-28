//! V0 Bottom Full-Chapter Audio Waveform & Legend (`84px` waveform + `18px` legend):
//! - Dark bands for God's words (exact `0.0` music peaks)
//! - Translucent colored music bands + colored peak bars (`bgm_regions` A/B/C/D palette)
//! - Gold bottom voice strip
//! - White vertical Act border ticks with short labels (`1막`, `2막`, ...)
//! - Red vertical Remark pins from `vcue_remarks.json` (clickable to jump!)
//! - Crisp white playhead + click/drag anywhere to jump film & audio!

use crate::state::WorkbenchState;
use cosmic_text::{FontSystem, SwashCache};
use vcue_core::ChapterTimeline;
use vcue_gui_primitives::{
    controls::{Action, Controls, Rect},
    pixels::{color_from_argb, rect, rect_border, vline},
    BORDER, TEXT_MUTED,
};

pub(crate) const V0_WAVE_H: f32 = 84.0;
pub(crate) const V0_WAVE_LEGEND_H: f32 = 18.0;
pub(crate) const V0_WAVE_TOTAL_H: f32 = V0_WAVE_H + 4.0 + V0_WAVE_LEGEND_H;

/// A/B/C/D music piece palette matching the reference layout: `(bar_color, band_bg_color)`.
const MUSIC_PALETTE: [(u32, u32); 5] = [
    (0xFF4F_9DDE, 0xFF1F_3042), // A: blue (#4f9dde)
    (0xFFD9_774F, 0xFF39_2823), // B: terracotta (#d9774f)
    (0xFF9A_87DF, 0xFF2E_2B42), // C: lavender (#9a87df)
    (0xFF6F_AE5A, 0xFF25_3326), // D: sage green (#6fae5a)
    (0xFFEC_4899, 0xFF3D_2132), // E: pink fallback
];

const WAVE_BG: u32 = 0xFF1B_1E25;
const GOD_SILENCE_BG: u32 = 0xFF34_3A46;
const VOICE_GOLD: u32 = 0xFFE6_C35C;
const REMARK_PIN_RED: u32 = 0xFFFF_6B6B;
const PART_TICK_VIOLET: u32 = 0xFFA7_8BFA;
const PART_TAG_BG: u32 = 0xFF28_1F42;
const ACT_TICK_WHITE: u32 = 0xFFE9_EAEE;
const RANGE_FILL_CYAN: u32 = 0x5538_BDF8;
const RANGE_EDGE_CYAN: u32 = 0xFF38_BDF8;

fn short_act_label(label: &str) -> String {
    let trimmed = label.trim();
    if let Some((head, _)) = trimmed.split_once(':') {
        let h = head.trim();
        if !h.is_empty() {
            return h.chars().take(6).collect();
        }
    }
    trimmed.chars().take(4).collect()
}

/// Paint the full-chapter 84px waveform canvas and 18px legend row underneath.
#[allow(clippy::too_many_arguments)]
pub(crate) fn paint_v0_waveform_panel(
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
    let wave_h = V0_WAVE_H.min((bounds[3] - bounds[1] - 20.0).max(52.0));
    let wr: Rect = [bounds[0], bounds[1], bounds[2], bounds[1] + wave_h];
    let wx0 = wr[0] as i32;
    let wy0 = wr[1] as i32;
    let ww = (wr[2] - wr[0]).max(40.0) as i32;
    let wh = wave_h as i32;

    rect(buf, width, height, wx0, wy0, ww, wh, WAVE_BG);

    let inner_x0 = wr[0] + 2.0;
    let inner_x1 = wr[2] - 2.0;
    let inner_w = (inner_x1 - inner_x0).max(1.0);
    let total_frames = tl.total_frames().max(1);
    controls.global_scrub_zone(wr, inner_x0, inner_x1, total_frames);

    let wf = &state.v0.waveform;
    let music_band_h = ((wave_h * 0.86).round() as i32).max(16);
    let mid_y = wr[1] + wave_h * 0.44;
    let max_half_h = (wave_h * 0.40).max(8.0);

    let x_for_frac = |f: f32| inner_x0 + f.clamp(0.0, 1.0) * inner_w;

    // 1. Dark silence bands for God's words (no music)
    for &(gs, ge) in &wf.god_windows {
        let sx = x_for_frac(gs) as i32;
        let ex = x_for_frac(ge) as i32;
        let bw = (ex - sx).max(2);
        rect(buf, width, height, sx, wy0 + 1, bw, music_band_h, GOD_SILENCE_BG);
    }

    // 2. Translucent colored background bands for each music span
    for span in &wf.music_spans {
        let (_, bg_col) = MUSIC_PALETTE[span.color_index % MUSIC_PALETTE.len()];
        let sx = x_for_frac(span.start_frac) as i32;
        let ex = x_for_frac(span.end_frac) as i32;
        let bw = (ex - sx).max(2);
        rect(buf, width, height, sx, wy0 + 1, bw, music_band_h, bg_col);
    }

    // Re-paint dark silence bands over translucent music spans so God silence stands out clearly
    for &(gs, ge) in &wf.god_windows {
        let sx = x_for_frac(gs) as i32;
        let ex = x_for_frac(ge) as i32;
        let bw = (ex - sx).max(2);
        rect(buf, width, height, sx, wy0 + 1, bw, music_band_h, GOD_SILENCE_BG);
    }

    // 3. Colored peak bars (exact 0.0 inside God silence windows)
    if !wf.peaks.is_empty() {
        let n = wf.peaks.len();
        let n_f = n as f32;
        let bar_w = ((inner_w / n_f).ceil() as i32).max(1);
        for (idx, &peak) in wf.peaks.iter().enumerate() {
            if peak <= 0.001 {
                continue;
            }
            let frac = ((idx as f32) + 0.5) / n_f;
            if wf
                .god_windows
                .iter()
                .any(|&(gs, ge)| frac >= gs && frac < ge)
            {
                continue;
            }
            let bar_col = wf
                .active_music_at(frac)
                .map(|m| MUSIC_PALETTE[m.color_index % MUSIC_PALETTE.len()].0)
                .unwrap_or(MUSIC_PALETTE[0].0);
            let half = (peak.clamp(0.0, 1.0) * max_half_h).max(1.0);
            let bx = (inner_x0 + (idx as f32 / n_f) * inner_w) as i32;
            let by = (mid_y - half).round() as i32;
            let bh = (half * 2.0).round().max(2.0) as i32;
            rect(buf, width, height, bx, by, bar_w, bh, bar_col);
        }
    }

    // 4. Gold bottom voice strip
    let voice_y = wy0 + music_band_h + 2;
    let voice_h = (wh - music_band_h - 4).max(4);
    for &(vs, ve) in &wf.voice_windows {
        let sx = x_for_frac(vs) as i32;
        let ex = x_for_frac(ve) as i32;
        let bw = (ex - sx).max(2);
        rect(buf, width, height, sx, voice_y, bw, voice_h, VOICE_GOLD);
    }

    // 5. White vertical Act border ticks with short labels (`1막`, `2막`, ...)
    let has_parts = !wf.part_borders.is_empty();
    let act_lbl_y = if has_parts { wr[1] + 15.0 } else { wr[1] + 3.0 };
    for (frac, act_lbl) in &wf.act_borders {
        let ax = x_for_frac(*frac) as i32;
        vline(buf, width, height, ax, wy0 + 1, wh - 2, ACT_TICK_WHITE);
        let short = short_act_label(act_lbl);
        controls.text_styled(
            fs,
            swash,
            buf,
            width,
            height,
            (ax + 4) as f32,
            act_lbl_y,
            (wr[2] - 4.0) as i32,
            &short,
            true,
            74,
            color_from_argb(ACT_TICK_WHITE),
        );
    }

    // 5.25 Taller crisp violet/cyan Part (`부`) border ticks & labels (`1부`, `2부`)
    for (frac, part_lbl) in &wf.part_borders {
        let px = x_for_frac(*frac) as i32;
        rect(buf, width, height, px, wy0, 2, wh, PART_TICK_VIOLET);
        let tag_w = (controls.width(fs, part_lbl) * 0.78 + 8.0).clamp(24.0, 64.0) as i32;
        rect(buf, width, height, px + 2, wy0 + 1, tag_w, 13, PART_TAG_BG);
        controls.text_styled(
            fs,
            swash,
            buf,
            width,
            height,
            (px + 5) as f32,
            wr[1] + 1.0,
            (wr[2] - 4.0) as i32,
            part_lbl,
            true,
            74,
            color_from_argb(PART_TICK_VIOLET),
        );
    }

    // 5.5 Translucent cyan/blue highlight for active dragged/selected review range
    let total_f = total_frames as f32;
    if let Some((rs, re)) = state.active_review_range() {
        let clamped_s = tl.clamp_global(rs.min(re));
        let clamped_e = tl.clamp_global(rs.max(re));
        let rx0 = x_for_frac(clamped_s as f32 / total_f) as i32;
        let rx1 = x_for_frac(clamped_e as f32 / total_f) as i32;
        let rw = (rx1 - rx0).max(4);
        rect(buf, width, height, rx0, wy0 + 1, rw, wh - 2, RANGE_FILL_CYAN);
        rect(buf, width, height, rx0, wy0 + 1, 2, wh - 2, RANGE_EDGE_CYAN);
        rect(
            buf,
            width,
            height,
            (rx0 + rw - 2).max(rx0),
            wy0 + 1,
            2,
            wh - 2,
            RANGE_EDGE_CYAN,
        );
    }

    // 6. Red vertical Remark pins (clickable to jump film & audio to that exact position!)
    for rem in &state.remarks.items {
        let pin_frame = rem.context.global_frame.or_else(|| {
            rem.context.shot_id.as_deref().and_then(|sid| {
                tl.spans
                    .iter()
                    .find(|s| s.shot_id == sid)
                    .map(|s| s.global_start.saturating_add(rem.context.local_frame.unwrap_or(0)))
            })
        });
        let Some(pf) = pin_frame else {
            continue;
        };
        let clamped = tl.clamp_global(pf);
        let px = x_for_frac(clamped as f32 / total_f);
        rect(
            buf,
            width,
            height,
            (px as i32).saturating_sub(1),
            wy0 + 1,
            3,
            wh - 2,
            REMARK_PIN_RED,
        );
        controls.target(
            [px - 4.0, wr[1], px + 5.0, wr[3]],
            Action::ScrubGlobalFrame(clamped),
        );
    }

    // 7. Crisp white playhead
    let cur_g = state.current_global_frame();
    let ph_x = x_for_frac(cur_g as f32 / total_f) as i32;
    rect(buf, width, height, ph_x.saturating_sub(1), wy0, 2, wh, 0xFFFF_FFFF);
    rect(buf, width, height, ph_x.saturating_sub(3), wy0, 6, 4, 0xFFFF_FFFF);

    rect_border(buf, width, height, wx0, wy0, ww, wh, 1, BORDER);

    // Legend row underneath waveform
    let ly = wr[3] + 4.0;
    let mut lx = bounds[0] + 4.0;
    let right_limit = bounds[2] - 4.0;

    // Show unique music pieces first (up to 4)
    let mut seen_pieces: Vec<(usize, String)> = Vec::new();
    for sp in &wf.music_spans {
        if !seen_pieces.iter().any(|(ci, _)| *ci == sp.color_index) {
            seen_pieces.push((sp.color_index, sp.label.clone()));
        }
        if seen_pieces.len() >= 4 {
            break;
        }
    }
    if seen_pieces.is_empty() {
        seen_pieces.push((0, i18n.t("v0.wave.legend_music").to_string()));
    }

    let mut legend_items: Vec<(u32, String)> = seen_pieces
        .into_iter()
        .map(|(ci, lbl)| (MUSIC_PALETTE[ci % MUSIC_PALETTE.len()].0, lbl))
        .collect();
    legend_items.push((GOD_SILENCE_BG, i18n.t("v0.wave.legend_god").to_string()));
    legend_items.push((VOICE_GOLD, i18n.t("v0.wave.legend_voice").to_string()));
    legend_items.push((REMARK_PIN_RED, i18n.t("v0.wave.legend_remark").to_string()));

    for (swatch_col, lbl) in legend_items {
        let tw = controls.width(fs, &lbl) * 0.78;
        if lx + 14.0 + tw > right_limit {
            break;
        }
        rect(buf, width, height, lx as i32, (ly + 3.0) as i32, 10, 10, swatch_col);
        let drawn = controls.text_styled(
            fs,
            swash,
            buf,
            width,
            height,
            lx + 14.0,
            ly + 1.0,
            right_limit as i32,
            &lbl,
            false,
            76,
            color_from_argb(TEXT_MUTED),
        );
        lx += 14.0 + drawn + 14.0;
    }

    // Right-aligned active range label or drag-range hint
    let hint_txt = if let Some((rs, re)) = state.active_review_range() {
        let ss = rs.to_string();
        let es = re.to_string();
        i18n.tf("video.review.range_fmt", &[("s", &ss), ("e", &es)])
    } else {
        i18n.t("remarks.range_hint").to_string()
    };
    let hint_w = controls.width(fs, &hint_txt) * 0.78;
    let hint_x = right_limit - hint_w - 4.0;
    if hint_x > lx + 8.0 {
        let hint_col = if state.active_review_range().is_some() {
            RANGE_EDGE_CYAN
        } else {
            TEXT_MUTED
        };
        controls.text_styled(
            fs,
            swash,
            buf,
            width,
            height,
            hint_x,
            ly + 1.0,
            right_limit as i32,
            &hint_txt,
            state.active_review_range().is_some(),
            76,
            color_from_argb(hint_col),
        );
    }
}
