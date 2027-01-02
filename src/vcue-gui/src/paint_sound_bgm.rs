//! V-BGM3 Native GUI `4. Audio` BGM Studio panel:
//! - Interactive Chapter BGM candidate rows (`Main` / `Play` / `Stop` + clickable scrub bar)
//! - Proportional color-coded `bgm_regions` full-chapter timeline strip with God-speech
//!   mute windows (`compute_god_bgm_mute_windows`) and click-to-play voices + BGM.

use crate::paint_v0_voice_lane::paint_sound_voice_mini_strip;
use crate::state::WorkbenchState;
use crate::v4_bgm_actions::format_mm_ss;
use cosmic_text::{FontSystem, SwashCache};
use std::collections::BTreeMap;
use vcue_core::compute_god_bgm_mute_windows;
use vcue_gui_primitives::{
    controls::{Action, Controls, RatioZoneKind, Rect},
    pixels::{color_from_argb, rect, rect_border, vline},
    ACCENT_AMBER, ACCENT_BLUE, BORDER, STATUS_FAIL, STATUS_PASS, SURFACE, SURFACE_ALT, TEXT_MUTED,
    TEXT_PRIMARY,
};

const BGM_REGION_PALETTE: [(u32, u32); 5] = [
    (0xFF3B_82F6, 0xFF1A_2F4F), // #3b82f6 blue
    (0xFF10_B981, 0xFF13_382B), // #10b981 emerald
    (0xFFF5_9E0B, 0xFF3D_2D10), // #f59e0b amber
    (0xFFA8_55F7, 0xFF2D_1C45), // #a855f7 purple
    (0xFFEC_4899, 0xFF42_192F), // #ec4899 pink
];

#[allow(clippy::too_many_arguments)]
pub(crate) fn paint_bgm_studio_panel(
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
    let x = bounds[0] + 12.0;
    let w = (bounds[2] - bounds[0] - 24.0).max(180.0);

    // Header row: BGM title + candidate summary + Generate BGM Mock button
    let bgm_passed = state
        .bgm_prefilter_cache
        .values()
        .filter(|r| r.passed)
        .count();
    let base_title = if state.bgm_prefilter_cache.is_empty() {
        i18n.t("audio.bgm_candidates_title").to_string()
    } else {
        let p_s = bgm_passed.to_string();
        let t_s = state.bgm_prefilter_cache.len().to_string();
        i18n.tf("audio.bgm_timeline_pf", &[("passed", &p_s), ("total", &t_s)])
    };
    let header_title = if state.project.chapter.bgm_candidates.is_empty() {
        base_title
    } else {
        let sel_lbl = state
            .project
            .chapter
            .selected_bgm_candidate()
            .map(|c| c.label.as_str())
            .unwrap_or("-");
        format!(
            "{base_title} ({}) | {}: {sel_lbl}",
            state.project.chapter.bgm_candidates.len(),
            i18n.t("audio.bgm_main_track")
        )
    };
    let bgm_gen_lbl = i18n.t("audio.generate_bgm_mock");
    let bgm_gen_w = (controls.width(fs, bgm_gen_lbl) + 18.0).ceil().max(156.0);
    controls.text_styled(
        fs,
        swash,
        buf,
        width,
        height,
        x,
        bounds[1] + 8.0,
        (bounds[2] - bgm_gen_w - 20.0) as i32,
        &header_title,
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
        [bounds[2] - bgm_gen_w - 12.0, bounds[1] + 6.0, bounds[2] - 12.0, bounds[1] + 28.0],
        bgm_gen_lbl,
        ACCENT_BLUE,
        color_from_argb(TEXT_PRIMARY),
        Action::GenerateBgmMock,
    );

    let strip_reserve_h = 104.0;
    let cands_top = bounds[1] + 34.0;
    let cands_bottom = (bounds[3] - strip_reserve_h).max(cands_top + 28.0);
    let strip_top = paint_bgm_candidates_list(
        state,
        controls,
        fs,
        swash,
        buf,
        width,
        height,
        [x, cands_top, x + w, cands_bottom],
    );

    paint_colored_bgm_regions_strip(
        state,
        controls,
        fs,
        swash,
        buf,
        width,
        height,
        [x, strip_top + 4.0, x + w, bounds[3] - 6.0],
    );
}

#[allow(clippy::too_many_arguments)]
fn paint_bgm_candidates_list(
    state: &WorkbenchState,
    controls: &mut Controls,
    fs: &mut FontSystem,
    swash: &mut SwashCache,
    buf: &mut [u32],
    width: usize,
    height: usize,
    bounds: Rect,
) -> f32 {
    let i18n = &state.i18n;
    let cands = &state.project.chapter.bgm_candidates;
    if cands.is_empty() {
        controls.text_styled(
            fs,
            swash,
            buf,
            width,
            height,
            bounds[0],
            bounds[1] + 4.0,
            bounds[2] as i32,
            i18n.t("audio.bgm_candidates_empty"),
            false,
            82,
            color_from_argb(TEXT_MUTED),
        );
        return bounds[1] + 24.0;
    }

    let row_h = 28.0;
    let row_gap = 4.0;
    let avail_h = (bounds[3] - bounds[1]).max(row_h);
    let max_vis = ((avail_h / (row_h + row_gap)).floor() as usize).clamp(1, 4);
    let need_scroll = cands.len() > max_vis;
    let list_bottom = if need_scroll {
        bounds[3] - 24.0
    } else {
        bounds[3]
    };
    let start = state.bgm_ui.candidate_scroll.min(cands.len().saturating_sub(1));
    let selected_id = state.project.chapter.selected_bgm_candidate_id.as_deref();

    let mut y = bounds[1];
    let mut rendered = 0usize;
    for (idx, cand) in cands.iter().enumerate().skip(start) {
        if rendered >= max_vis || y + row_h > list_bottom + 1.0 {
            break;
        }
        let is_main = selected_id == Some(cand.id.as_str());
        let is_preview_target = !state.bgm_ui.is_chapter_mix
            && state.bgm_preview_candidate_id.as_deref() == Some(cand.id.as_str());
        let is_playing = is_preview_target && state.bgm_preview_playing;
        let row: Rect = [bounds[0], y, bounds[2], y + row_h];
        let (rx0, ry0, rw, rh) = (
            row[0] as i32,
            row[1] as i32,
            (row[2] - row[0]) as i32,
            row_h as i32,
        );
        let fill = if is_playing {
            0xFF1A_2F3F
        } else if is_main {
            0xFF1B_293B
        } else {
            SURFACE_ALT
        };
        rect(buf, width, height, rx0, ry0, rw, rh, fill);
        rect_border(
            buf,
            width,
            height,
            rx0,
            ry0,
            rw,
            rh,
            1,
            if is_main { STATUS_PASS } else if is_playing { ACCENT_BLUE } else { BORDER },
        );
        if is_main {
            rect(buf, width, height, rx0, ry0, 4, rh, STATUS_PASS);
        }

        // Right controls: Play/Stop button + Main Track button
        let main_w = 104.0;
        let play_w = 64.0;
        let main_x = row[2] - main_w - 4.0;
        let play_x = main_x - play_w - 4.0;

        let dur_sec = if is_preview_target && state.bgm_preview_dur_sec > 0.0 {
            state.bgm_preview_dur_sec
        } else {
            cand.duration_sec.max(1) as f64
        };
        let pos_sec = if is_preview_target {
            state.bgm_preview_pos_sec.clamp(0.0, dur_sec)
        } else {
            0.0
        };
        let time_txt = format!("{} / {}", format_mm_ss(pos_sec), format_mm_ss(dur_sec));
        let time_w = 88.0;
        let time_x = play_x - time_w - 6.0;

        // Left: Label + duration + seed badge
        let left_w = ((row[2] - row[0]) * 0.34).clamp(180.0, 320.0);
        let label_end = (row[0] + left_w).min(time_x - 90.0);
        let seed_s = cand.seed.to_string();
        let seed_lbl = i18n.tf("audio.bgm_seed_fmt", &[("seed", &seed_s)]);
        let seed_w = (controls.width(fs, &seed_lbl) + 14.0).clamp(58.0, 96.0);
        let label_clip = (label_end - seed_w - 8.0).max(row[0] + 64.0);

        controls.text_styled(
            fs,
            swash,
            buf,
            width,
            height,
            row[0] + 8.0,
            row[1] + 5.0,
            label_clip as i32,
            &cand.label,
            is_main || is_playing,
            82,
            color_from_argb(if is_main { STATUS_PASS } else { TEXT_PRIMARY }),
        );
        controls.pill(
            fs,
            swash,
            buf,
            width,
            height,
            label_clip + 4.0,
            row[1] + 4.0,
            &seed_lbl,
            0xFF23_2E40,
            color_from_argb(TEXT_MUTED),
        );

        // Center: Interactive position scrub bar
        let scrub_x0 = (label_clip + seed_w + 10.0).min(time_x - 36.0);
        let scrub_x1 = (time_x - 6.0).max(scrub_x0 + 24.0);
        let scrub_rect: Rect = [scrub_x0, row[1] + 6.0, scrub_x1, row[3] - 6.0];
        let sw = (scrub_rect[2] - scrub_rect[0]).max(4.0);
        rect(
            buf,
            width,
            height,
            scrub_rect[0] as i32,
            scrub_rect[1] as i32,
            sw as i32,
            (scrub_rect[3] - scrub_rect[1]) as i32,
            0xFF0E_131B,
        );
        rect_border(
            buf,
            width,
            height,
            scrub_rect[0] as i32,
            scrub_rect[1] as i32,
            sw as i32,
            (scrub_rect[3] - scrub_rect[1]) as i32,
            1,
            BORDER,
        );
        let frac = (pos_sec / dur_sec.max(0.1)).clamp(0.0, 1.0) as f32;
        let fill_w = (sw * frac).round() as i32;
        if fill_w > 0 {
            rect(
                buf,
                width,
                height,
                scrub_rect[0] as i32 + 1,
                scrub_rect[1] as i32 + 1,
                (fill_w - 1).max(1),
                (scrub_rect[3] - scrub_rect[1]) as i32 - 2,
                if is_playing { ACCENT_BLUE } else { 0xFF33_4E70 },
            );
        }
        let ph_x = (scrub_rect[0] + sw * frac) as i32;
        rect(
            buf,
            width,
            height,
            ph_x.saturating_sub(1),
            scrub_rect[1] as i32,
            3,
            (scrub_rect[3] - scrub_rect[1]) as i32,
            if is_playing { ACCENT_AMBER } else { TEXT_PRIMARY },
        );
        controls.ratio_zone(
            scrub_rect,
            scrub_rect[0],
            scrub_rect[2],
            RatioZoneKind::BgmCandidateSeek(idx),
        );

        controls.text_styled(
            fs,
            swash,
            buf,
            width,
            height,
            time_x,
            row[1] + 6.0,
            (play_x - 4.0) as i32,
            &time_txt,
            false,
            76,
            color_from_argb(if is_playing { ACCENT_AMBER } else { TEXT_MUTED }),
        );

        controls.button(
            fs,
            swash,
            buf,
            width,
            height,
            [play_x, row[1] + 3.0, play_x + play_w, row[3] - 3.0],
            if is_playing {
                i18n.t("audio.bgm_stop")
            } else {
                i18n.t("audio.bgm_play")
            },
            if is_playing { ACCENT_AMBER } else { ACCENT_BLUE },
            color_from_argb(if is_playing { 0xFF0A_0D12 } else { TEXT_PRIMARY }),
            Action::TogglePlayBgmCandidate(idx),
        );
        controls.button(
            fs,
            swash,
            buf,
            width,
            height,
            [main_x, row[1] + 3.0, main_x + main_w, row[3] - 3.0],
            if is_main {
                i18n.t("audio.bgm_main_track")
            } else {
                i18n.t("audio.bgm_set_main_track")
            },
            if is_main { STATUS_PASS } else { SURFACE },
            color_from_argb(if is_main { 0xFF0A_0D12 } else { TEXT_PRIMARY }),
            Action::SelectMainBgmCandidate(idx),
        );

        y += row_h + row_gap;
        rendered += 1;
    }

    if need_scroll {
        let sy = y + 2.0;
        controls.button(
            fs,
            swash,
            buf,
            width,
            height,
            [bounds[0], sy, bounds[0] + 84.0, sy + 20.0],
            i18n.t("audio.bgm_scroll_up"),
            SURFACE_ALT,
            color_from_argb(TEXT_PRIMARY),
            Action::ScrollBgmCandidates(-1),
        );
        controls.button(
            fs,
            swash,
            buf,
            width,
            height,
            [bounds[0] + 90.0, sy, bounds[0] + 174.0, sy + 20.0],
            i18n.t("audio.bgm_scroll_down"),
            SURFACE_ALT,
            color_from_argb(TEXT_PRIMARY),
            Action::ScrollBgmCandidates(1),
        );
        let pos_s = format!("{}-{} / {}", start + 1, (start + rendered).min(cands.len()), cands.len());
        controls.text_styled(
            fs,
            swash,
            buf,
            width,
            height,
            bounds[0] + 184.0,
            sy + 2.0,
            bounds[2] as i32,
            &pos_s,
            false,
            76,
            color_from_argb(TEXT_MUTED),
        );
        y = sy + 22.0;
    }

    y
}

#[allow(clippy::too_many_arguments)]
fn paint_colored_bgm_regions_strip(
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
    let x = bounds[0];
    let w = (bounds[2] - bounds[0]).max(160.0);
    let spans = state.project.computed_shot_spans();
    let total_frames = state.project.total_frames().max(1);
    let fps = state.project.chapter.fps.max(1);
    let total_sec = (total_frames as f64) / (fps as f64);

    // Strip header + active chapter mix time readout
    let strip_hdr = if state.bgm_ui.is_chapter_mix && state.bgm_preview_dur_sec > 0.0 {
        format!(
            "{} | {} ({} / {})",
            i18n.t("audio.bgm_strip_title"),
            state.bgm_ui.preview_label,
            format_mm_ss(state.bgm_preview_pos_sec),
            format_mm_ss(total_sec)
        )
    } else {
        i18n.t("audio.bgm_strip_title").to_string()
    };
    controls.text_styled(
        fs,
        swash,
        buf,
        width,
        height,
        x,
        bounds[1],
        bounds[2] as i32,
        &strip_hdr,
        true,
        82,
        color_from_argb(if state.bgm_ui.is_chapter_mix && state.bgm_preview_playing {
            ACCENT_AMBER
        } else {
            TEXT_PRIMARY
        }),
    );

    let shot_bar_y = bounds[1] + 20.0;
    let shot_bar_h = 18.0;
    let voice_mini_y = shot_bar_y + shot_bar_h + 2.0;
    let voice_mini_h = 14.0;
    let bgm_bar_y = voice_mini_y + voice_mini_h + 3.0;
    let bgm_bar_h = (bounds[3] - bgm_bar_y - 18.0).clamp(32.0, 48.0);

    if spans.is_empty() {
        controls.text_styled(
            fs,
            swash,
            buf,
            width,
            height,
            x,
            shot_bar_y,
            bounds[2] as i32,
            i18n.t("audio.bgm_no_shots"),
            false,
            82,
            color_from_argb(TEXT_MUTED),
        );
        return;
    }

    let total_f = total_frames as f32;
    // Shot ruler bar
    rect(buf, width, height, x as i32, shot_bar_y as i32, w as i32, shot_bar_h as i32, 0xFF12_161E);
    rect_border(buf, width, height, x as i32, shot_bar_y as i32, w as i32, shot_bar_h as i32, 1, BORDER);
    for span in &spans {
        let sx = x + (span.start_frame as f32 / total_f) * w;
        let sw = ((span.duration_frames as f32 / total_f) * w).max(16.0);
        let title = state
            .project
            .shot(&span.shot_id)
            .map(|s| s.title.as_str())
            .unwrap_or(&span.shot_id);
        vline(buf, width, height, sx as i32, shot_bar_y as i32, shot_bar_h as i32, BORDER);
        controls.text_styled(
            fs,
            swash,
            buf,
            width,
            height,
            sx + 4.0,
            shot_bar_y + 2.0,
            (sx + sw - 2.0).min(x + w) as i32,
            title,
            false,
            74,
            color_from_argb(TEXT_MUTED),
        );
    }

    // Per-speaker colored voice clip mini-strip aligned with shot ruler & BGM strip
    paint_sound_voice_mini_strip(
        state,
        controls,
        fs,
        swash,
        buf,
        width,
        height,
        [x, voice_mini_y, x + w, voice_mini_y + voice_mini_h],
    );

    // Colored BGM regions strip background
    let strip_rect: Rect = [x, bgm_bar_y, x + w, bgm_bar_y + bgm_bar_h];
    rect(buf, width, height, x as i32, bgm_bar_y as i32, w as i32, bgm_bar_h as i32, 0xFF11_151C);
    rect_border(buf, width, height, x as i32, bgm_bar_y as i32, w as i32, bgm_bar_h as i32, 1, BORDER);

    // Assign stable palette indices per candidate/song key
    let mut color_map: BTreeMap<String, usize> = BTreeMap::new();
    for (ci, c) in state.project.chapter.bgm_candidates.iter().enumerate() {
        color_map.insert(c.id.clone(), ci % BGM_REGION_PALETTE.len());
    }

    let mut resolved: Vec<(u32, u32, &vcue_model::BgmRegion)> = state
        .project
        .chapter
        .bgm_regions
        .iter()
        .filter_map(|r| state.project.resolve_bgm_region_frames(r).map(|(s, e)| (s, e, r)))
        .collect();
    resolved.sort_by_key(|(s, _, _)| *s);

    // Precompute God-speech mute pixel spans so region labels stay visible outside muted spans.
    let exported_spans: Vec<(String, u32, u32)> = spans
        .iter()
        .map(|s| (s.shot_id.clone(), s.start_frame, s.end_frame))
        .collect();
    let god_mutes = compute_god_bgm_mute_windows(&state.project, &exported_spans, fps);
    let total_ms = (total_sec * 1000.0).max(1.0);
    let mute_px_spans: Vec<(f32, f32)> = god_mutes
        .iter()
        .map(|mw| {
            let mx0 = x + ((mw.start_ms as f64 / total_ms).clamp(0.0, 1.0) as f32) * w;
            let mx1 = x + ((mw.end_ms as f64 / total_ms).clamp(0.0, 1.0) as f32) * w;
            (mx0, mx1.max(mx0 + 12.0).min(x + w))
        })
        .collect();

    for (ri, &(sf, ef, region)) in resolved.iter().enumerate() {
        let key = region
            .candidate_id
            .clone()
            .unwrap_or_else(|| region.audio.path.clone());
        let next_idx = color_map.len();
        let pal_idx = *color_map
            .entry(key)
            .or_insert((next_idx + ri) % BGM_REGION_PALETTE.len());
        let (accent, fill) = BGM_REGION_PALETTE[pal_idx % BGM_REGION_PALETTE.len()];

        let bx = x + (sf as f32 / total_f) * w;
        let bw = (((ef.saturating_sub(sf)) as f32 / total_f) * w).max(24.0).min((x + w) - bx);
        let by = bgm_bar_y + 2.0;
        let bh = (bgm_bar_h - 4.0).max(16.0);
        rect(buf, width, height, bx as i32, by as i32, bw as i32, bh as i32, fill);
        rect_border(buf, width, height, bx as i32, by as i32, bw as i32, bh as i32, 1, accent);
        rect(buf, width, height, bx as i32, by as i32, bw as i32, 3, accent);

        let mut lbl_x = bx + 5.0;
        for &(mx0, mx1) in &mute_px_spans {
            if lbl_x >= mx0 - 2.0 && lbl_x < mx1 && mx1 + 28.0 < bx + bw {
                lbl_x = mx1 + 5.0;
            }
        }
        let piece_label = match region
            .candidate_id
            .as_deref()
            .and_then(|cid| state.project.chapter.bgm_candidate(cid))
        {
            Some(c) => format!("{} ({})", region.id, c.label),
            None => region.id.clone(),
        };
        controls.text_styled(
            fs,
            swash,
            buf,
            width,
            height,
            lbl_x,
            by + 5.0,
            (bx + bw - 3.0) as i32,
            &piece_label,
            true,
            76,
            color_from_argb(TEXT_PRIMARY),
        );
        if bh >= 34.0 {
            let meta = format!("{:.1}dB | duck {:.1}dB", region.gain_db, region.duck_db);
            controls.text_styled(
                fs,
                swash,
                buf,
                width,
                height,
                lbl_x,
                by + 20.0,
                (bx + bw - 3.0) as i32,
                &meta,
                false,
                70,
                color_from_argb(TEXT_MUTED),
            );
        }
    }

    // Silence gaps when regions don't cover entire chapter
    let mut cursor = 0u32;
    let mut silence_gaps: Vec<(u32, u32)> = Vec::new();
    for &(sf, ef, _) in &resolved {
        if sf > cursor + 4 {
            silence_gaps.push((cursor, sf));
        }
        cursor = cursor.max(ef);
    }
    if !resolved.is_empty() && cursor + 4 < total_frames {
        silence_gaps.push((cursor, total_frames));
    }
    for (gs, ge) in &silence_gaps {
        let gx = x + (*gs as f32 / total_f) * w;
        let gw = (((ge - gs) as f32 / total_f) * w).max(28.0).min((x + w) - gx);
        rect_border(
            buf,
            width,
            height,
            gx as i32,
            bgm_bar_y as i32 + 3,
            gw as i32,
            (bgm_bar_h as i32 - 6).max(10),
            1,
            ACCENT_AMBER,
        );
        controls.text_styled(
            fs,
            swash,
            buf,
            width,
            height,
            gx + 4.0,
            bgm_bar_y + 12.0,
            (gx + gw - 3.0) as i32,
            i18n.t("audio.bgm_silence_gap"),
            true,
            74,
            color_from_argb(ACCENT_AMBER),
        );
    }

    // Overlay God-speech automatic BGM mute windows (hatched dark bar + MUTE badge)
    for &(mx, mx1) in &mute_px_spans {
        let mw_px = (mx1 - mx).max(12.0).min((x + w) - mx);
        let my = bgm_bar_y as i32 + 2;
        let mh = (bgm_bar_h as i32 - 4).max(14);
        rect(buf, width, height, mx as i32, my, mw_px as i32, mh, 0xFF14_0D10);
        let mut hx = mx as i32 + 3;
        while hx < (mx + mw_px) as i32 - 2 {
            vline(buf, width, height, hx, my + 1, mh - 2, 0xFF4F_1D24);
            hx += 6;
        }
        rect_border(buf, width, height, mx as i32, my, mw_px as i32, mh, 1, STATUS_FAIL);
        let god_duck_db = state
            .project
            .chapter
            .bgm_mix
            .as_ref()
            .and_then(|c| c.under_god_db);
        let god_bar_lbl = if let Some(db) = god_duck_db {
            let db_s = if (db.round() - db).abs() < 0.05 {
                format!("{:.0}", db)
            } else {
                format!("{db:.1}")
            };
            i18n.tf("v0.wave.legend_god_duck", &[("db", &db_s)])
        } else {
            i18n.t("audio.bgm_god_mute").to_string()
        };
        controls.text_styled(
            fs,
            swash,
            buf,
            width,
            height,
            mx + 3.0,
            bgm_bar_y + 11.0,
            (mx + mw_px - 2.0) as i32,
            &god_bar_lbl,
            true,
            70,
            color_from_argb(STATUS_FAIL),
        );
    }

    // Live chapter-mix playhead marker across shot ruler & colored strip
    if state.bgm_ui.is_chapter_mix && state.bgm_preview_dur_sec > 0.0 {
        let frac = (state.bgm_preview_pos_sec / state.bgm_preview_dur_sec).clamp(0.0, 1.0) as f32;
        let px = (x + frac * w) as i32;
        rect(
            buf,
            width,
            height,
            px.saturating_sub(1),
            shot_bar_y as i32,
            3,
            (bgm_bar_y + bgm_bar_h - shot_bar_y) as i32,
            ACCENT_AMBER,
        );
    }

    // Register full colored strip as click-to-play voices + BGM!
    controls.ratio_zone(strip_rect, x, x + w, RatioZoneKind::ChapterBgmStrip);

    // Compact footer summary line below strip
    let foot_y = bgm_bar_y + bgm_bar_h + 3.0;
    if foot_y + 14.0 <= bounds[3] + 2.0 {
        let duck_total = state
            .project
            .chapter
            .bgm_regions
            .first()
            .map(|r| r.gain_db + r.duck_db)
            .unwrap_or(-10.5);
        let db_s = format!("{duck_total:.1}");
        let gaps_s = silence_gaps.len().to_string();
        let mut summary = i18n.tf("audio.bgm_db_summary", &[("db", &db_s), ("gaps", &gaps_s)]);
        if !god_mutes.is_empty() {
            let god_lbl = if let Some(db) = state
                .project
                .chapter
                .bgm_mix
                .as_ref()
                .and_then(|c| c.under_god_db)
            {
                let db_s = if (db.round() - db).abs() < 0.05 {
                    format!("{:.0}", db)
                } else {
                    format!("{db:.1}")
                };
                i18n.tf("v0.wave.legend_god_duck", &[("db", &db_s)])
            } else {
                i18n.t("audio.bgm_god_mute").to_string()
            };
            summary.push_str(&format!(" | {god_lbl}: {}", god_mutes.len()));
        }
        controls.text_styled(
            fs,
            swash,
            buf,
            width,
            height,
            x,
            foot_y,
            bounds[2] as i32,
            &summary,
            false,
            74,
            color_from_argb(TEXT_MUTED),
        );
    }
}
