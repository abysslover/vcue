//! Watch-tab Voice Track rendering with per-speaker color coding, speaker badges,
//! compact chapter speaker legend header, dual-row overlap stacking, shot-overflow
//! cutoff markers, per-speaker dB-scale waveform bars, floating hover tooltips, and
//! the Sound-tab compact voice mini-strip.

use crate::speaker_palette::{
    collect_chapter_speaker_legend, compute_overlap_intervals, resolve_voice_segments,
    ResolvedVoiceSegment, DARK_BADGE_INK, OVERFLOW_ALERT_COLOR, OVERFLOW_TAIL_FILL,
    OVERLAP_ALERT_COLOR, OVERLAP_BAND_BG,
};
use crate::state::WorkbenchState;
use cosmic_text::{FontSystem, SwashCache};
use vcue_core::ChapterTimeline;
use vcue_gui_primitives::{
    controls::{Controls, Rect},
    pixels::{color_from_argb, rect, rect_border, vline},
    BORDER, TEXT_MUTED, TEXT_PRIMARY,
};

const HEADER_BAR_BG: u32 = 0xFF14_1820;
const LANE_MIDLINE: u32 = 0xFF25_2A35;
const SHOT_TICK_SUBTLE: u32 = 0xFF28_3040;
const VOICE_FALLBACK_GOLD: u32 = 0xFFFB_BF24;
const VOICE_FALLBACK_GOLD_MUTED: u32 = 0xFF5A_4D2A;
const TOOLTIP_BG: u32 = 0xF010_151E;

fn format_sec_tenths(sec: f64) -> String {
    let s = sec.max(0.0);
    let mins = (s / 60.0).floor() as u32;
    let rem = s - (mins as f64) * 60.0;
    format!("{mins:02}:{rem:04.1}")
}

/// Paint the compact top Speaker Legend header bar above the Voice lane:
/// - Left: `화자` / `Speakers` prefix + active speaker color pills in canonical order
///   (with active-at-playhead highlight and graceful `+N` overflow at narrow viewports)
/// - Right: overlap (`겹침 N`) and shot-overflow (`샷 초과 M`) alert badges when present
#[allow(clippy::too_many_arguments)]
pub(crate) fn paint_speaker_legend_bar(
    state: &WorkbenchState,
    segments: &[ResolvedVoiceSegment],
    controls: &mut Controls,
    fs: &mut FontSystem,
    swash: &mut SwashCache,
    buf: &mut [u32],
    width: usize,
    height: usize,
    bounds: Rect,
) {
    let (x0, y0) = (bounds[0] as i32, bounds[1] as i32);
    let (w, h) = ((bounds[2] - bounds[0]).max(80.0) as i32, (bounds[3] - bounds[1]).max(14.0) as i32);
    rect(buf, width, height, x0, y0, w, h, HEADER_BAR_BG);
    rect_border(buf, width, height, x0, y0, w, h, 1, BORDER);

    let i18n = &state.i18n;
    let cur_g = state.current_global_frame();
    let active_keys: Vec<&str> = segments
        .iter()
        .filter(|s| cur_g >= s.start_frame && cur_g < s.end_frame)
        .map(|s| s.style.canonical_key.as_str())
        .collect();

    let overlap_intervals = compute_overlap_intervals(segments);
    let overflow_count = segments.iter().filter(|s| s.overflows_shot).count();
    let mut right_cursor = bounds[2] - 4.0;
    let pill_h = (bounds[3] - bounds[1] - 4.0).clamp(11.0, 15.0);
    let pill_y = bounds[1] + ((bounds[3] - bounds[1] - pill_h) * 0.5).max(1.0);

    if overflow_count > 0 {
        let cs = overflow_count.to_string();
        let lbl = i18n.tf("v0.wave.overflow_badge", &[("count", &cs)]);
        let pw = (controls.width(fs, &lbl) * 0.72 + 10.0).clamp(44.0, 118.0);
        let px = right_cursor - pw;
        if px > bounds[0] + 90.0 {
            rect(buf, width, height, px as i32, pill_y as i32, pw as i32, pill_h as i32, OVERFLOW_ALERT_COLOR);
            controls.text_styled(
                fs, swash, buf, width, height, px + 5.0, pill_y, (px + pw - 2.0) as i32,
                &lbl, true, 70, color_from_argb(DARK_BADGE_INK),
            );
            right_cursor = px - 4.0;
        }
    }

    if !overlap_intervals.is_empty() {
        let cs = overlap_intervals.len().to_string();
        let lbl = i18n.tf("v0.wave.overlap_badge", &[("count", &cs)]);
        let pw = (controls.width(fs, &lbl) * 0.72 + 10.0).clamp(42.0, 108.0);
        let px = right_cursor - pw;
        if px > bounds[0] + 80.0 {
            rect(buf, width, height, px as i32, pill_y as i32, pw as i32, pill_h as i32, OVERLAP_ALERT_COLOR);
            controls.text_styled(
                fs, swash, buf, width, height, px + 5.0, pill_y, (px + pw - 2.0) as i32,
                &lbl, true, 70, color_from_argb(0xFFFF_FFFF),
            );
            right_cursor = px - 4.0;
        }
    }

    let mut lx = bounds[0] + 6.0;
    let prefix = i18n.t("v0.wave.speakers_label");
    let prefix_w = controls.width(fs, prefix) * 0.74;
    if lx + prefix_w + 8.0 < right_cursor {
        controls.text_styled(
            fs, swash, buf, width, height, lx, pill_y, right_cursor as i32,
            prefix, true, 72, color_from_argb(TEXT_MUTED),
        );
        lx += prefix_w + 8.0;
    }

    let speakers = collect_chapter_speaker_legend(&state.project, i18n.active_code());
    let total_speakers = speakers.len();
    for (idx, spk) in speakers.iter().enumerate() {
        let reserve_more = if total_speakers.saturating_sub(idx + 1) > 0 { 28.0 } else { 0.0 };
        let name_w = (controls.width(fs, &spk.display_name) * 0.74).clamp(16.0, 92.0);
        let chip_w = 14.0 + name_w + 6.0;
        if lx + chip_w + reserve_more > right_cursor {
            let hidden = total_speakers.saturating_sub(idx);
            if hidden > 0 && lx + 22.0 <= right_cursor {
                let more_lbl = format!("+{hidden}");
                let mw = (controls.width(fs, &more_lbl) * 0.72 + 8.0).min(right_cursor - lx);
                rect(buf, width, height, lx as i32, pill_y as i32, mw as i32, pill_h as i32, 0xFF23_2936);
                rect_border(buf, width, height, lx as i32, pill_y as i32, mw as i32, pill_h as i32, 1, BORDER);
                controls.text_styled(
                    fs, swash, buf, width, height, lx + 4.0, pill_y, (lx + mw - 2.0) as i32,
                    &more_lbl, true, 70, color_from_argb(TEXT_MUTED),
                );
            }
            break;
        }

        let is_active = active_keys.contains(&spk.canonical_key.as_str());
        let chip_col = if state.v0.voice_muted { spk.wave_bar_muted } else { spk.wave_bar };
        let chip_border = if is_active { 0xFFFF_FFFF } else { spk.clip_border };
        let (cx, cy, cw, ch) = (lx as i32, pill_y as i32, chip_w as i32, pill_h as i32);
        rect(buf, width, height, cx, cy, cw, ch, spk.clip_fill);
        rect_border(buf, width, height, cx, cy, cw, ch, 1, chip_border);
        rect(buf, width, height, cx + 3, cy + 3, 6, (ch - 6).max(5), chip_col);
        controls.text_styled(
            fs, swash, buf, width, height, lx + 12.0, pill_y, (lx + chip_w - 3.0) as i32,
            &spk.display_name, is_active, 72,
            color_from_argb(if state.v0.voice_muted { TEXT_MUTED } else { spk.text_tint }),
        );
        lx += chip_w + 4.0;
    }
}

/// Paint the Watch-tab top Voice lane:
/// - Subtle shot-boundary vertical hairlines & per-speaker background tints
/// - Upper voice clip bar strip (auto dual-row stacked on overlaps, speaker badges, overflow marks)
/// - Lower per-speaker colored `-56..-10 dB` waveform bars (dual-color split bars on overlaps!)
#[allow(clippy::too_many_arguments)]
pub(crate) fn paint_voice_lane(
    state: &WorkbenchState,
    tl: &ChapterTimeline,
    segments: &[ResolvedVoiceSegment],
    controls: &mut Controls,
    fs: &mut FontSystem,
    swash: &mut SwashCache,
    buf: &mut [u32],
    width: usize,
    height: usize,
    lane_rect: Rect,
    inner_x0: f32,
    inner_w: f32,
) {
    state.v0.voice_lane_rect.set(Some(lane_rect));

    let wx0 = lane_rect[0] as i32;
    let ww = (lane_rect[2] - lane_rect[0]).max(40.0) as i32;
    let (voice_y0, voice_y1) = (lane_rect[1], lane_rect[3]);
    let lane_h = (voice_y1 - voice_y0).max(20.0);
    let x_for_frac = |f: f32| inner_x0 + f.clamp(0.0, 1.0) * inner_w;
    let total_f = tl.total_frames().max(1) as f32;

    let avg_shot_px = if tl.spans.is_empty() { inner_w } else { inner_w / (tl.spans.len() as f32) };
    if avg_shot_px >= 6.0 {
        for span in tl.spans.iter().skip(1) {
            let sx = x_for_frac(span.global_start as f32 / total_f) as i32;
            vline(buf, width, height, sx, voice_y0 as i32 + 1, (lane_h as i32 - 2).max(1), SHOT_TICK_SUBTLE);
        }
    }

    let has_stacked = segments.iter().any(|s| s.sub_lane > 0);
    let clip_strip_h = if segments.is_empty() {
        0.0
    } else if has_stacked {
        (lane_h * 0.44).clamp(16.0, 26.0)
    } else {
        (lane_h * 0.34).clamp(12.0, 18.0)
    };
    let clip_y0 = voice_y0 + 1.0;
    let clip_y1 = (clip_y0 + clip_strip_h).min(voice_y1 - 10.0);
    let wave_y0 = if clip_strip_h > 0.0 { clip_y1 + 1.0 } else { voice_y0 + 1.0 };
    let wave_y1 = voice_y1 - 1.0;
    let wave_h = (wave_y1 - wave_y0).max(8.0);
    let v_mid_y = (wave_y0 + wave_y1) * 0.5;
    let v_max_half = (wave_h * 0.45).max(4.0);

    // Subtle per-speaker background tints & overlap warning bands in waveform zone
    for seg in segments {
        let (sx, ex) = (x_for_frac(seg.start_frac) as i32, x_for_frac(seg.end_frac) as i32);
        rect(buf, width, height, sx, wave_y0 as i32, (ex - sx).max(2), wave_h as i32, seg.style.clip_fill);
    }
    for &(os, oe) in &compute_overlap_intervals(segments) {
        let (sx, ex) = (x_for_frac(os) as i32, x_for_frac(oe) as i32);
        let bw = (ex - sx).max(3);
        rect(buf, width, height, sx, wave_y0 as i32, bw, wave_h as i32, OVERLAP_BAND_BG);
        rect(buf, width, height, sx, wave_y0 as i32, bw, 2, OVERLAP_ALERT_COLOR);
    }

    // Upper voice clip strip: colored blocks, speaker badges, dual sub-lanes, overflow marks
    if clip_strip_h > 0.0 {
        let (sub_rows, sub_gap) = if has_stacked { (2, 1.0) } else { (1, 0.0) };
        let sub_h = (((clip_y1 - clip_y0) - sub_gap) / (sub_rows as f32)).max(6.0);

        for seg in segments {
            let row_idx = if has_stacked { (seg.sub_lane as usize).min(1) } else { 0 };
            let sy0 = clip_y0 + (row_idx as f32) * (sub_h + sub_gap);
            let sh = sub_h.round().max(6.0) as i32;
            let (sx, ex) = (x_for_frac(seg.start_frac), x_for_frac(seg.end_frac));
            let bw_f = (ex - sx).max(3.0);
            let bw = bw_f.round() as i32;
            let accent = if state.v0.voice_muted { seg.style.wave_bar_muted } else { seg.style.wave_bar };
            let border_col = if seg.overlaps_other {
                OVERLAP_ALERT_COLOR
            } else if seg.overflows_shot {
                OVERFLOW_ALERT_COLOR
            } else {
                accent
            };

            rect(buf, width, height, sx as i32, sy0 as i32, bw, sh, seg.style.clip_fill);
            rect(buf, width, height, sx as i32, sy0 as i32, bw, 2, accent);
            rect_border(buf, width, height, sx as i32, sy0 as i32, bw, sh, 1, border_col);

            if seg.overflows_shot {
                let cut_x = x_for_frac(seg.shot_end_frac);
                if cut_x < ex - 1.0 {
                    let tail_x = cut_x.max(sx) as i32;
                    let tail_w = ((ex as i32) - tail_x).max(2);
                    rect(buf, width, height, tail_x, sy0 as i32 + 1, tail_w, (sh - 2).max(2), OVERFLOW_TAIL_FILL);
                    let mut hx = tail_x + 2;
                    while hx < tail_x + tail_w - 1 {
                        vline(buf, width, height, hx, sy0 as i32 + 1, (sh - 2).max(2), OVERFLOW_ALERT_COLOR);
                        hx += 4;
                    }
                    rect(buf, width, height, cut_x as i32, voice_y0 as i32 + 1, 2, (lane_h as i32 - 2).max(2), OVERFLOW_ALERT_COLOR);
                }
            }

            if bw_f >= 24.0 && sh >= 9 {
                let clip_right = (sx + bw_f - 2.0).min(lane_rect[2] - 2.0);
                let max_lbl_w = (clip_right - (sx + 3.0)).max(0.0);
                if max_lbl_w >= 14.0 {
                    let lbl_pct = if sh >= 14 { 70 } else { 64 };
                    let name_w = controls.width(fs, &seg.style.display_name) * ((lbl_pct as f32) / 100.0);
                    if sh >= 13 && name_w + 8.0 <= max_lbl_w {
                        let pw = (name_w + 6.0).min(max_lbl_w) as i32;
                        let ph = (sh - 3).max(9);
                        let bg = if state.v0.voice_muted { seg.style.wave_bar_muted } else { seg.style.badge_bg };
                        let ink = if state.v0.voice_muted { TEXT_PRIMARY } else { seg.style.badge_ink };
                        rect(buf, width, height, (sx + 2.0) as i32, sy0 as i32 + 2, pw, ph, bg);
                        controls.text_styled(
                            fs, swash, buf, width, height, sx + 5.0, sy0 + 1.0,
                            (sx + 2.0 + pw as f32 - 1.0) as i32, &seg.style.display_name,
                            true, lbl_pct, color_from_argb(ink),
                        );
                        let snip_x = sx + 2.0 + (pw as f32) + 4.0;
                        if !seg.text_preview.is_empty() && clip_right - snip_x >= 38.0 {
                            controls.text_styled(
                                fs, swash, buf, width, height, snip_x, sy0 + 1.0, clip_right as i32,
                                &seg.text_preview, false, 66, color_from_argb(TEXT_PRIMARY),
                            );
                        }
                    } else {
                        let ink = if state.v0.voice_muted { TEXT_MUTED } else { seg.style.text_tint };
                        controls.text_styled(
                            fs, swash, buf, width, height, sx + 3.0, sy0 + 1.0, clip_right as i32,
                            &seg.style.display_name, true, lbl_pct, color_from_argb(ink),
                        );
                    }
                }
            }
        }
    }

    rect(buf, width, height, wx0 + 1, v_mid_y as i32, (ww - 2).max(1), 1, LANE_MIDLINE);

    // Lower per-speaker colored dB-scale waveform bars (split dual-color on overlap!)
    let wf = &state.v0.waveform;
    let fallback_col = if state.v0.voice_muted { VOICE_FALLBACK_GOLD_MUTED } else { VOICE_FALLBACK_GOLD };
    if wf.voice_peaks_db.iter().any(|&v| v > 0.001) {
        let n = wf.voice_peaks_db.len();
        let n_f = n as f32;
        let bar_w = ((inner_w / n_f).ceil() as i32).max(1);
        for (idx, &val) in wf.voice_peaks_db.iter().enumerate() {
            if val <= 0.001 {
                continue;
            }
            let frac = ((idx as f32) + 0.5) / n_f;
            let half = (val.clamp(0.0, 1.0) * v_max_half).max(1.0);
            let bx = (inner_x0 + (idx as f32 / n_f) * inner_w) as i32;
            let by = (v_mid_y - half).round() as i32;
            let bh = (half * 2.0).round().max(2.0) as i32;

            let (mut c0, mut c1) = (None, None);
            for seg in segments {
                if frac >= seg.start_frac && (frac < seg.end_frac || (idx + 1 == n && frac <= seg.end_frac)) {
                    let col = if state.v0.voice_muted { seg.style.wave_bar_muted } else { seg.style.wave_bar };
                    if c0.is_none() {
                        c0 = Some(col);
                    } else {
                        c1 = Some(col);
                        break;
                    }
                }
            }
            match (c0, c1) {
                (Some(top), Some(bot)) => {
                    let top_h = (bh / 2).max(1);
                    rect(buf, width, height, bx, by, bar_w, top_h, top);
                    rect(buf, width, height, bx, by + top_h, bar_w, (bh - top_h).max(1), bot);
                }
                (Some(col), None) => rect(buf, width, height, bx, by, bar_w, bh, col),
                _ => rect(buf, width, height, bx, by, bar_w, bh, fallback_col),
            }
        }
    } else if !segments.is_empty() {
        let ind_h = (wave_h * 0.34).round().clamp(4.0, 10.0) as i32;
        let ind_y = (v_mid_y - (ind_h as f32) * 0.5).round() as i32;
        for seg in segments {
            let (sx, ex) = (x_for_frac(seg.start_frac) as i32, x_for_frac(seg.end_frac) as i32);
            let col = if state.v0.voice_muted { seg.style.wave_bar_muted } else { seg.style.wave_bar };
            rect(buf, width, height, sx, ind_y, (ex - sx).max(2), ind_h, col);
        }
    } else {
        let ind_h = (wave_h * 0.30).round().clamp(4.0, 10.0) as i32;
        let ind_y = (v_mid_y - (ind_h as f32) * 0.5).round() as i32;
        for &(vs, ve) in &wf.voice_windows {
            let (sx, ex) = (x_for_frac(vs) as i32, x_for_frac(ve) as i32);
            rect(buf, width, height, sx, ind_y, (ex - sx).max(2), ind_h, fallback_col);
        }
    }
}

/// Render a floating hover tooltip above the waveform panel when `state.v0.hover_pos`
/// rests over one or more voice segments inside `voice_lane_rect`.
#[allow(clippy::too_many_arguments)]
pub(crate) fn paint_voice_hover_tooltip(
    state: &WorkbenchState,
    segments: &[ResolvedVoiceSegment],
    controls: &mut Controls,
    fs: &mut FontSystem,
    swash: &mut SwashCache,
    buf: &mut [u32],
    width: usize,
    height: usize,
    panel_bounds: Rect,
    voice_lane_rect: Rect,
    inner_x0: f32,
    inner_w: f32,
) {
    let Some((hx, hy)) = state.v0.hover_pos else {
        return;
    };
    if hx < voice_lane_rect[0] || hx > voice_lane_rect[2] || hy < voice_lane_rect[1] || hy > voice_lane_rect[3] || segments.is_empty() {
        return;
    }

    let x_for_frac = |f: f32| inner_x0 + f.clamp(0.0, 1.0) * inner_w;
    let hovered: Vec<&ResolvedVoiceSegment> = segments
        .iter()
        .filter(|seg| hx >= x_for_frac(seg.start_frac) - 2.0 && hx <= x_for_frac(seg.end_frac) + 2.0)
        .collect();
    if hovered.is_empty() {
        return;
    }

    let i18n = &state.i18n;
    let shown = hovered.len().min(2);
    let extra = hovered.len().saturating_sub(shown);
    let entry_h = 34.0;
    let card_h = (shown as f32) * entry_h + if extra > 0 { 16.0 } else { 0.0 } + 10.0;
    let card_w = (panel_bounds[2] - panel_bounds[0] - 12.0).clamp(180.0, 340.0);
    let cx0 = (hx - card_w * 0.5).clamp(panel_bounds[0] + 4.0, (panel_bounds[2] - card_w - 4.0).max(panel_bounds[0] + 4.0));
    let cy0 = (panel_bounds[1] - card_h - 4.0).max(4.0);
    let has_alert = hovered.iter().any(|s| s.overlaps_other || s.overflows_shot);

    rect(buf, width, height, cx0 as i32, cy0 as i32, card_w as i32, card_h as i32, TOOLTIP_BG);
    rect_border(
        buf, width, height, cx0 as i32, cy0 as i32, card_w as i32, card_h as i32, 1,
        if has_alert { OVERLAP_ALERT_COLOR } else { BORDER },
    );

    let mut ty = cy0 + 5.0;
    for seg in hovered.iter().take(shown) {
        rect(buf, width, height, cx0 as i32 + 6, ty as i32 + 2, 4, 26, seg.style.wave_bar);
        let mut header = seg.style.display_name.clone();
        if !seg.voice_id.trim().is_empty() {
            header.push_str(&format!(" ({})", seg.voice_id.trim()));
        }
        header.push_str(&format!(
            " | {} {}–{}",
            seg.shot_id, format_sec_tenths(seg.start_sec), format_sec_tenths(seg.end_sec),
        ));
        if seg.overlaps_other {
            header.push_str(&format!(" [{}]", i18n.t("v0.wave.tooltip_overlap")));
        }
        if seg.overflows_shot {
            header.push_str(&format!(" [{}]", i18n.t("v0.wave.tooltip_overflow")));
        }
        let hdr_col = if seg.overlaps_other { OVERLAP_ALERT_COLOR } else { seg.style.text_tint };
        controls.text_styled(
            fs, swash, buf, width, height, cx0 + 14.0, ty, (cx0 + card_w - 6.0) as i32,
            &header, true, 74, color_from_argb(hdr_col),
        );
        let snippet = if seg.text_preview.is_empty() {
            format!("{} (f{}..f{})", seg.line_id, seg.start_frame, seg.end_frame)
        } else {
            seg.text_preview.clone()
        };
        controls.text_styled(
            fs, swash, buf, width, height, cx0 + 14.0, ty + 15.0, (cx0 + card_w - 6.0) as i32,
            &snippet, false, 72, color_from_argb(TEXT_PRIMARY),
        );
        ty += entry_h;
    }

    if extra > 0 {
        let more = format!("+{extra} more");
        controls.text_styled(
            fs, swash, buf, width, height, cx0 + 14.0, ty, (cx0 + card_w - 6.0) as i32,
            &more, false, 70, color_from_argb(TEXT_MUTED),
        );
    }
}

/// Compact per-speaker voice clip mini-strip for the Sound tab BGM timeline strip,
/// aligned horizontally with the shot ruler and BGM regions below it.
#[allow(clippy::too_many_arguments)]
pub(crate) fn paint_sound_voice_mini_strip(
    state: &WorkbenchState,
    controls: &mut Controls,
    fs: &mut FontSystem,
    swash: &mut SwashCache,
    buf: &mut [u32],
    width: usize,
    height: usize,
    bounds: Rect,
) {
    let (x, y) = (bounds[0], bounds[1]);
    let (w, h) = ((bounds[2] - bounds[0]).max(40.0), (bounds[3] - bounds[1]).max(10.0));
    rect(buf, width, height, x as i32, y as i32, w as i32, h as i32, 0xFF10_141C);
    rect_border(buf, width, height, x as i32, y as i32, w as i32, h as i32, 1, BORDER);

    let tl = state.chapter_timeline();
    let segments = resolve_voice_segments(
        &state.project, &tl, &state.v0.waveform.voice_segments,
        &state.line_audio_cache, state.i18n.active_code(),
    );
    let has_stacked = segments.iter().any(|s| s.sub_lane > 0);
    let sub_h = if has_stacked { ((h - 3.0) * 0.5).max(4.0) } else { (h - 2.0).max(6.0) };
    for seg in &segments {
        let sx = x + seg.start_frac * w;
        let bw = ((x + seg.end_frac * w) - sx).max(3.0).min((x + w) - sx);
        let sy = if has_stacked && seg.sub_lane > 0 { y + 1.0 + sub_h + 1.0 } else { y + 1.0 };
        let sh = sub_h.round() as i32;
        let border_col = if seg.overlaps_other {
            OVERLAP_ALERT_COLOR
        } else if seg.overflows_shot {
            OVERFLOW_ALERT_COLOR
        } else {
            seg.style.wave_bar
        };
        rect(buf, width, height, sx as i32, sy as i32, bw as i32, sh, seg.style.clip_fill);
        rect(buf, width, height, sx as i32, sy as i32, bw as i32, 2, seg.style.wave_bar);
        rect_border(buf, width, height, sx as i32, sy as i32, bw as i32, sh, 1, border_col);
        if !has_stacked && bw >= 24.0 && sh >= 10 {
            controls.text_styled(
                fs, swash, buf, width, height, sx + 3.0, sy, (sx + bw - 2.0) as i32,
                &seg.style.display_name, true, 64, color_from_argb(seg.style.text_tint),
            );
        }
    }
}
