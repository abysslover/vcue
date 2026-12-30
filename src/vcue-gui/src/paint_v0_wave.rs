//! V12 Dual-Lane Bottom Full-Chapter dB-Scale (`-56..-10 dB`) Audio Waveform & Per-Track Controls:
//! - Top compact Speaker Legend bar: active speakers in canonical order + overlap/overflow alerts
//! - Left column (~152px): Voice & Music track headers with ON/MUTE pill and `-` / `0dB` / `+` gain
//! - Top Lane — Voice: per-speaker colored clip bars, speaker badges, overlap dual sub-lanes,
//!   shot-overflow markers, and per-speaker colored dB-scale bars from `voice_peaks_db`
//! - Bottom Lane — Music: piece-colored (A/B/C/D) dB-scale bars from `music_peaks_db`,
//!   translucent God-duck/mute overlay, magenta Dip bands (`dip_windows`), Act & Part ticks,
//!   cyan drag-range selection highlight, red remark pins, and crisp white playhead spanning BOTH lanes!

use crate::paint_v0_voice_lane::{
    paint_speaker_legend_bar, paint_voice_hover_tooltip, paint_voice_lane,
};
use crate::speaker_palette::resolve_voice_segments;
use crate::state::WorkbenchState;
use cosmic_text::{FontSystem, SwashCache};
use vcue_core::ChapterTimeline;
use vcue_gui_primitives::{
    controls::{Action, Controls, Rect},
    pixels::{color_from_argb, rect, rect_border, vline},
    BORDER, STATUS_PASS, SURFACE_ALT, TEXT_MUTED, TEXT_PRIMARY,
};

pub(crate) const V0_SPEAKER_HEADER_H: f32 = 20.0;
pub(crate) const V0_WAVE_H: f32 = 104.0;
pub(crate) const V0_WAVE_LEGEND_H: f32 = 18.0;
pub(crate) const V0_WAVE_TOTAL_H: f32 =
    V0_SPEAKER_HEADER_H + 2.0 + V0_WAVE_H + 4.0 + V0_WAVE_LEGEND_H;
const TRACK_CTRL_W: f32 = 152.0;

/// A/B/C/D music piece palette matching the reference layout: `(bar_color, band_bg_color)`.
const MUSIC_PALETTE: [(u32, u32); 5] = [
    (0xFF4F_9DDE, 0xFF1F_3042), // A: blue (#4f9dde)
    (0xFFD9_774F, 0xFF39_2823), // B: terracotta (#d9774f)
    (0xFF9A_87DF, 0xFF2E_2B42), // C: lavender (#9a87df)
    (0xFF6F_AE5A, 0xFF25_3326), // D: sage green (#6fae5a)
    (0xFFEC_4899, 0xFF3D_2132), // E: pink fallback
];

const WAVE_BG: u32 = 0xFF1B_1E25;
const TRACK_HEADER_BG: u32 = 0xFF14_1820;
const LANE_MIDLINE: u32 = 0xFF25_2A35;
const GOD_SILENCE_BG: u32 = 0xFF34_3A46;
const GOD_DUCK_BG: u32 = 0xFF2B_2822;
const GOD_DUCK_STRIPE: u32 = 0xFFD9_9B26;
const DIP_BAND_BG: u32 = 0xFF3A_2034;
const DIP_ACCENT: u32 = 0xFFEC_4899;
const VOICE_GOLD: u32 = 0xFFFB_BF24;
const MUTE_RED_BG: u32 = 0xFF99_1B1B;
const REMARK_PIN_RED: u32 = 0xFFFF_6B6B;
const PART_TICK_VIOLET: u32 = 0xFFA7_8BFA;
const PART_TAG_BG: u32 = 0xFF28_1F42;
const ACT_TICK_WHITE: u32 = 0xFFE9_EAEE;
const RANGE_FILL_CYAN: u32 = 0x5538_BDF8;
const RANGE_EDGE_CYAN: u32 = 0xFF38_BDF8;
const DB_BADGE_BG: u32 = 0xFF23_2936;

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

fn dim_argb(c: u32) -> u32 {
    let r = (((c >> 16) & 0xFF) * 35 + 0x1B * 65) / 100;
    let g = (((c >> 8) & 0xFF) * 35 + 0x1E * 65) / 100;
    let b = ((c & 0xFF) * 35 + 0x25 * 65) / 100;
    0xFF00_0000 | (r << 16) | (g << 8) | b
}

fn fmt_db_compact(db: i32) -> String {
    if db > 0 {
        format!("+{db}dB")
    } else {
        format!("{db}dB")
    }
}

fn fmt_god_duck_db(db: f32) -> String {
    if (db - db.round()).abs() < 0.05 {
        format!("{}", db.round() as i32)
    } else {
        format!("{db:.1}")
    }
}

#[allow(clippy::too_many_arguments)]
fn paint_track_header_cell(
    controls: &mut Controls,
    fs: &mut FontSystem,
    swash: &mut SwashCache,
    buf: &mut [u32],
    width: usize,
    height: usize,
    r: Rect,
    accent_col: u32,
    label: &str,
    on_label: &str,
    muted_label: &str,
    muted: bool,
    gain_db: i32,
    toggle_action: Action,
    minus_action: Action,
    plus_action: Action,
) {
    let x0 = r[0] as i32;
    let y0 = r[1] as i32;
    let w = (r[2] - r[0]).max(40.0) as i32;
    let h = (r[3] - r[1]).max(20.0) as i32;
    rect(buf, width, height, x0, y0, w, h, TRACK_HEADER_BG);
    rect_border(buf, width, height, x0, y0, w, h, 1, BORDER);

    // Row 1: swatch + label + ON/MUTE pill
    let swatch_col = if muted { dim_argb(accent_col) } else { accent_col };
    rect(buf, width, height, x0 + 5, y0 + 4, 4, 12, swatch_col);

    let pill_w = 42.0;
    let pill_h = 16.0;
    let pill_x0 = (r[2] - pill_w - 4.0).max(r[0] + 64.0);
    let pill_r: Rect = [pill_x0, r[1] + 2.0, pill_x0 + pill_w, r[1] + 2.0 + pill_h];

    controls.text_styled(
        fs,
        swash,
        buf,
        width,
        height,
        r[0] + 13.0,
        r[1] + 2.0,
        (pill_x0 - 3.0) as i32,
        label,
        true,
        78,
        color_from_argb(if muted { TEXT_MUTED } else { TEXT_PRIMARY }),
    );

    let pill_lbl = if muted { muted_label } else { on_label };
    let pill_bg = if muted { MUTE_RED_BG } else { STATUS_PASS };
    let pill_ink = if muted { TEXT_PRIMARY } else { 0xFF0A_0D12 };
    rect(
        buf,
        width,
        height,
        pill_r[0] as i32,
        pill_r[1] as i32,
        (pill_r[2] - pill_r[0]) as i32,
        (pill_r[3] - pill_r[1]) as i32,
        pill_bg,
    );
    rect_border(
        buf,
        width,
        height,
        pill_r[0] as i32,
        pill_r[1] as i32,
        (pill_r[2] - pill_r[0]) as i32,
        (pill_r[3] - pill_r[1]) as i32,
        1,
        BORDER,
    );
    let ptw = controls.width(fs, pill_lbl) * 0.72;
    let ptx = pill_r[0] + ((pill_w - ptw).max(2.0) * 0.5);
    controls.text_styled(
        fs,
        swash,
        buf,
        width,
        height,
        ptx,
        pill_r[1] + 1.0,
        (pill_r[2] - 2.0) as i32,
        pill_lbl,
        true,
        72,
        color_from_argb(pill_ink),
    );
    controls.target(pill_r, toggle_action);

    // Row 2: '-' button, gain dB readout, '+' button
    let row2_y0 = (r[1] + 21.0).min(r[3] - 18.0);
    let btn_h = (r[3] - 3.0 - row2_y0).clamp(14.0, 17.0);
    let btn_w = 24.0;
    let minus_r: Rect = [r[0] + 6.0, row2_y0, r[0] + 6.0 + btn_w, row2_y0 + btn_h];
    let plus_r: Rect = [r[2] - 6.0 - btn_w, row2_y0, r[2] - 6.0, row2_y0 + btn_h];

    for (br, sym, act) in [(minus_r, "-", minus_action), (plus_r, "+", plus_action)] {
        rect(
            buf,
            width,
            height,
            br[0] as i32,
            br[1] as i32,
            (br[2] - br[0]) as i32,
            (br[3] - br[1]) as i32,
            SURFACE_ALT,
        );
        rect_border(
            buf,
            width,
            height,
            br[0] as i32,
            br[1] as i32,
            (br[2] - br[0]) as i32,
            (br[3] - br[1]) as i32,
            1,
            BORDER,
        );
        let sw = controls.width(fs, sym) * 0.80;
        let sx = br[0] + ((br[2] - br[0] - sw).max(2.0) * 0.5);
        controls.text_styled(
            fs,
            swash,
            buf,
            width,
            height,
            sx,
            br[1] + 1.0,
            (br[2] - 2.0) as i32,
            sym,
            true,
            80,
            color_from_argb(TEXT_PRIMARY),
        );
        controls.target(br, act);
    }

    let gain_txt = fmt_db_compact(gain_db);
    let mid_x0 = minus_r[2] + 2.0;
    let mid_x1 = plus_r[0] - 2.0;
    let gw = controls.width(fs, &gain_txt) * 0.74;
    let gx = mid_x0 + ((mid_x1 - mid_x0 - gw).max(0.0) * 0.5);
    controls.text_styled(
        fs,
        swash,
        buf,
        width,
        height,
        gx,
        row2_y0 + 1.0,
        mid_x1 as i32,
        &gain_txt,
        gain_db != 0,
        74,
        color_from_argb(if muted { TEXT_MUTED } else { TEXT_PRIMARY }),
    );
}

/// Paint the dual-lane `-56..-10 dB` waveform strip (Voice + Music) with left per-track controls
/// and legend row underneath.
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
    let avail_h = (bounds[3] - bounds[1]).max(92.0);
    let spk_hdr_h = if avail_h >= 122.0 {
        V0_SPEAKER_HEADER_H
    } else {
        17.0
    };
    let legend_h = if avail_h >= 122.0 {
        V0_WAVE_LEGEND_H
    } else {
        16.0
    };
    let spk_hdr_y0 = bounds[1];
    let spk_hdr_y1 = spk_hdr_y0 + spk_hdr_h;
    let wave_top = spk_hdr_y1 + 2.0;
    let wave_h = V0_WAVE_H.min((bounds[3] - wave_top - legend_h - 3.0).max(56.0));
    let total_w = (bounds[2] - bounds[0]).max(200.0);
    let ctrl_w = TRACK_CTRL_W.min(total_w * 0.28).max(118.0);
    let lane_gap = 2.0;
    let top_lane_h = ((wave_h - lane_gap) * 0.56).floor().max(28.0);
    let voice_y0 = wave_top;
    let voice_y1 = voice_y0 + top_lane_h;
    let music_y0 = voice_y1 + lane_gap;
    let music_y1 = wave_top + wave_h;

    let ctrl_x0 = bounds[0];
    let ctrl_x1 = ctrl_x0 + ctrl_w;
    let wave_x0 = ctrl_x1 + 2.0;
    let wave_x1 = bounds[2];
    let wr: Rect = [wave_x0, wave_top, wave_x1, music_y1];

    let wf = &state.v0.waveform;
    let voice_segments = resolve_voice_segments(
        &state.project,
        tl,
        &wf.voice_segments,
        &state.line_audio_cache,
        i18n.active_code(),
    );

    // Top compact Speaker Legend bar
    paint_speaker_legend_bar(
        state,
        &voice_segments,
        controls,
        fs,
        swash,
        buf,
        width,
        height,
        [bounds[0], spk_hdr_y0, bounds[2], spk_hdr_y1],
    );

    // Left track headers: Voice (top) and Music (bottom)
    let on_lbl = i18n.t("v0.track.on");
    let muted_lbl = i18n.t("v0.track.muted");
    paint_track_header_cell(
        controls,
        fs,
        swash,
        buf,
        width,
        height,
        [ctrl_x0, voice_y0, ctrl_x1, voice_y1],
        VOICE_GOLD,
        i18n.t("v0.track.voice"),
        on_lbl,
        muted_lbl,
        state.v0.voice_muted,
        state.v0.voice_gain_db,
        Action::ToggleVoiceTrackMute,
        Action::AdjustVoiceTrackGainDb(-3),
        Action::AdjustVoiceTrackGainDb(3),
    );
    paint_track_header_cell(
        controls,
        fs,
        swash,
        buf,
        width,
        height,
        [ctrl_x0, music_y0, ctrl_x1, music_y1],
        MUSIC_PALETTE[0].0,
        i18n.t("v0.track.music"),
        on_lbl,
        muted_lbl,
        state.v0.music_muted,
        state.v0.music_gain_db,
        Action::ToggleMusicTrackMute,
        Action::AdjustMusicTrackGainDb(-3),
        Action::AdjustMusicTrackGainDb(3),
    );

    // Right dual-lane waveform canvas
    let wx0 = wr[0] as i32;
    let wy0 = wr[1] as i32;
    let ww = (wr[2] - wr[0]).max(40.0) as i32;
    let wh = (wr[3] - wr[1]).max(40.0) as i32;
    rect(buf, width, height, wx0, wy0, ww, wh, WAVE_BG);

    let inner_x0 = wr[0] + 2.0;
    let inner_x1 = wr[2] - 2.0;
    let inner_w = (inner_x1 - inner_x0).max(1.0);
    let total_frames = tl.total_frames().max(1);
    controls.global_scrub_zone(wr, inner_x0, inner_x1, total_frames);

    let x_for_frac = |f: f32| inner_x0 + f.clamp(0.0, 1.0) * inner_w;

    // --- TOP LANE: VOICE (per-speaker clip bars, badges, overlap stacking, & dB peaks) ---
    let voice_lane_rect: Rect = [wr[0], voice_y0, wr[2], voice_y1];
    paint_voice_lane(
        state,
        tl,
        &voice_segments,
        controls,
        fs,
        swash,
        buf,
        width,
        height,
        voice_lane_rect,
        inner_x0,
        inner_w,
    );

    // Lane separator
    rect(
        buf,
        width,
        height,
        wx0,
        voice_y1 as i32,
        ww,
        lane_gap as i32,
        BORDER,
    );

    // --- BOTTOM LANE: MUSIC (-56..-10 dB) ---
    let my0 = music_y0 as i32;
    let mh = (music_y1 - music_y0).max(20.0) as i32;
    let m_mid_y = (music_y0 + music_y1) * 0.5;
    let m_max_half = ((music_y1 - music_y0) * 0.43).max(6.0);

    // 1. Colored music span background bands
    for span in &wf.music_spans {
        let (_, bg_col) = MUSIC_PALETTE[span.color_index % MUSIC_PALETTE.len()];
        let sx = x_for_frac(span.start_frac) as i32;
        let ex = x_for_frac(span.end_frac) as i32;
        let bw = (ex - sx).max(2);
        rect(buf, width, height, sx, my0 + 1, bw, (mh - 2).max(2), bg_col);
    }

    // 2. God-duck / mute overlay bands
    let god_band_col = if wf.god_duck_db.is_some() {
        GOD_DUCK_BG
    } else {
        GOD_SILENCE_BG
    };
    for &(gs, ge) in &wf.god_windows {
        let sx = x_for_frac(gs) as i32;
        let ex = x_for_frac(ge) as i32;
        let bw = (ex - sx).max(2);
        rect(buf, width, height, sx, my0 + 1, bw, (mh - 2).max(2), god_band_col);
        if wf.god_duck_db.is_some() {
            rect(buf, width, height, sx, my0 + 1, bw, 2, GOD_DUCK_STRIPE);
        }
    }

    // 3. Explicit BGM Dip bands (magenta/amber)
    for &(ds, de, _db) in &wf.dip_windows {
        let sx = x_for_frac(ds) as i32;
        let ex = x_for_frac(de) as i32;
        let bw = (ex - sx).max(2);
        rect(buf, width, height, sx, my0 + 1, bw, (mh - 2).max(2), DIP_BAND_BG);
        rect(buf, width, height, sx, my0 + 1, bw, 2, DIP_ACCENT);
    }

    rect(
        buf,
        width,
        height,
        wx0 + 1,
        m_mid_y as i32,
        (ww - 2).max(1),
        1,
        LANE_MIDLINE,
    );

    // 4. Piece-colored music dB-scale bars
    let music_peaks: &[f32] = if !wf.music_peaks_db.is_empty() {
        &wf.music_peaks_db
    } else {
        &wf.peaks
    };
    if !music_peaks.is_empty() {
        let n = music_peaks.len();
        let n_f = n as f32;
        let bar_w = ((inner_w / n_f).ceil() as i32).max(1);
        for (idx, &peak) in music_peaks.iter().enumerate() {
            if peak <= 0.001 {
                continue;
            }
            let frac = ((idx as f32) + 0.5) / n_f;
            if wf.god_duck_db.is_none()
                && wf
                    .god_windows
                    .iter()
                    .any(|&(gs, ge)| frac >= gs && frac < ge)
            {
                continue;
            }
            let raw_col = wf
                .active_music_at(frac)
                .map(|m| MUSIC_PALETTE[m.color_index % MUSIC_PALETTE.len()].0)
                .unwrap_or(MUSIC_PALETTE[0].0);
            let bar_col = if state.v0.music_muted {
                dim_argb(raw_col)
            } else {
                raw_col
            };
            let half = (peak.clamp(0.0, 1.0) * m_max_half).max(1.0);
            let bx = (inner_x0 + (idx as f32 / n_f) * inner_w) as i32;
            let by = (m_mid_y - half).round() as i32;
            let bh = (half * 2.0).round().max(2.0) as i32;
            rect(buf, width, height, bx, by, bar_w, bh, bar_col);
        }
    }

    // --- SHARED OVERLAYS SPANNING BOTH LANES ---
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

    // 6. Red vertical Remark pins (V16: current-version only; drawn BEFORE act/part pills so labels stay legible)
    for rem in &state.remarks.items {
        if !vcue_model::remark_is_current(&state.project, rem) {
            continue;
        }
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

    // 6.5 White vertical Act border ticks spanning BOTH lanes, with dark pill labels placed cleanly
    // in the Music lane header area so they never obscure Voice-lane speaker clip badges.
    let has_parts = !wf.part_borders.is_empty();
    let act_lbl_y = if has_parts {
        (music_y0 + 14.0).min(music_y1 - 14.0)
    } else {
        music_y0 + 2.0
    };
    for (frac, act_lbl) in &wf.act_borders {
        let ax = x_for_frac(*frac) as i32;
        vline(buf, width, height, ax, wy0 + 1, wh - 2, ACT_TICK_WHITE);
        let short = short_act_label(act_lbl);
        let aw = (controls.width(fs, &short) * 0.76 + 8.0).clamp(24.0, 96.0) as i32;
        rect(buf, width, height, ax + 2, (act_lbl_y as i32).saturating_sub(1), aw, 13, 0xD80A_0E16);
        controls.text_styled(
            fs,
            swash,
            buf,
            width,
            height,
            (ax + 5) as f32,
            act_lbl_y,
            (wr[2] - 4.0) as i32,
            &short,
            true,
            72,
            color_from_argb(ACT_TICK_WHITE),
        );
    }

    // 6.75 Taller crisp violet Part (`부`) border ticks spanning BOTH lanes & tags at top of Music lane
    let part_lbl_y = music_y0 + 1.0;
    for (frac, part_lbl) in &wf.part_borders {
        let px = x_for_frac(*frac) as i32;
        rect(buf, width, height, px, wy0, 2, wh, PART_TICK_VIOLET);
        let tag_w = (controls.width(fs, part_lbl) * 0.78 + 8.0).clamp(24.0, 64.0) as i32;
        rect(buf, width, height, px + 2, part_lbl_y as i32, tag_w, 13, PART_TAG_BG);
        controls.text_styled(
            fs,
            swash,
            buf,
            width,
            height,
            (px + 5) as f32,
            part_lbl_y,
            (wr[2] - 4.0) as i32,
            part_lbl,
            true,
            72,
            color_from_argb(PART_TICK_VIOLET),
        );
    }

    // 7. Crisp white playhead spanning BOTH lanes
    let cur_g = state.current_global_frame();
    let ph_x = x_for_frac(cur_g as f32 / total_f) as i32;
    rect(buf, width, height, ph_x.saturating_sub(1), wy0, 2, wh, 0xFFFF_FFFF);
    rect(buf, width, height, ph_x.saturating_sub(3), wy0, 6, 4, 0xFFFF_FFFF);

    if state.is_waveform_loading() && wf.peaks.is_empty() {
        let lbl = i18n.t("v0.wave.loading");
        let pw = (controls.width(fs, lbl) + 16.0).min((wr[2] - wr[0] - 12.0).max(80.0));
        let px = wr[0] + ((wr[2] - wr[0] - pw) * 0.5).max(6.0);
        let py = wr[1] + ((wr[3] - wr[1] - 20.0) * 0.5).max(4.0);
        rect(buf, width, height, px as i32, py as i32, pw as i32, 20, DB_BADGE_BG);
        rect_border(buf, width, height, px as i32, py as i32, pw as i32, 20, 1, BORDER);
        controls.text_styled(
            fs,
            swash,
            buf,
            width,
            height,
            px + 8.0,
            py + 2.0,
            (px + pw - 4.0) as i32,
            lbl,
            false,
            78,
            color_from_argb(TEXT_MUTED),
        );
    }

    rect_border(buf, width, height, wx0, wy0, ww, wh, 1, BORDER);

    // Floating hover tooltip when pointer rests over a voice clip
    paint_voice_hover_tooltip(
        state,
        &voice_segments,
        controls,
        fs,
        swash,
        buf,
        width,
        height,
        bounds,
        voice_lane_rect,
        inner_x0,
        inner_w,
    );

    // --- LEGEND ROW UNDERNEATH ---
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
    let god_lbl = if let Some(db) = wf.god_duck_db {
        let db_s = fmt_god_duck_db(db);
        i18n.tf("v0.wave.legend_god_duck", &[("db", &db_s)])
    } else {
        i18n.t("v0.wave.legend_god").to_string()
    };
    legend_items.push((
        if wf.god_duck_db.is_some() {
            GOD_DUCK_STRIPE
        } else {
            GOD_SILENCE_BG
        },
        god_lbl,
    ));
    if !wf.dip_windows.is_empty() {
        legend_items.push((DIP_ACCENT, i18n.t("v0.wave.legend_dip").to_string()));
    }
    if voice_segments.is_empty() {
        legend_items.push((VOICE_GOLD, i18n.t("v0.wave.legend_voice").to_string()));
    }
    legend_items.push((REMARK_PIN_RED, i18n.t("v0.wave.legend_remark").to_string()));

    // Reserve right side for `-56..-10 dB` badge and drag-range hint
    let hint_txt = if let Some((rs, re)) = state.active_review_range() {
        let ss = rs.to_string();
        let es = re.to_string();
        i18n.tf("video.review.range_fmt", &[("s", &ss), ("e", &es)])
    } else {
        i18n.t("remarks.range_hint").to_string()
    };
    let db_scale_txt = i18n.t("v0.wave.db_scale");
    let hint_w = controls.width(fs, &hint_txt) * 0.76;
    let db_w = controls.width(fs, db_scale_txt) * 0.72 + 10.0;
    let hint_x = right_limit - hint_w - 4.0;
    let db_x = hint_x - db_w - 8.0;
    let legend_max_x = db_x.min(right_limit) - 6.0;

    for (swatch_col, lbl) in legend_items {
        let tw = controls.width(fs, &lbl) * 0.76;
        if lx + 14.0 + tw > legend_max_x {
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
            legend_max_x as i32,
            &lbl,
            false,
            75,
            color_from_argb(TEXT_MUTED),
        );
        lx += 14.0 + drawn + 11.0;
    }

    if db_x > lx + 4.0 {
        rect(
            buf,
            width,
            height,
            db_x as i32,
            (ly + 1.0) as i32,
            db_w as i32,
            15,
            DB_BADGE_BG,
        );
        rect_border(
            buf,
            width,
            height,
            db_x as i32,
            (ly + 1.0) as i32,
            db_w as i32,
            15,
            1,
            BORDER,
        );
        controls.text_styled(
            fs,
            swash,
            buf,
            width,
            height,
            db_x + 5.0,
            ly + 1.0,
            (db_x + db_w - 2.0) as i32,
            db_scale_txt,
            false,
            72,
            color_from_argb(TEXT_MUTED),
        );
    }

    if hint_x > lx + 4.0 {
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
