//! Always-visible per-shot version list rendered beside the video preview in Tab 5 (`5. Video`),
//! completely independent of the Repair drawer.
//!
//! Displays every take for the current shot in newest-first order with file modification time
//! (or `"모름"` / `"Unknown"`), origin (`가져옴`/`VCUE 생성`/`대기열`/`수리`), seed, quality tier,
//! and selected/approved badges. Clicking a card previews/plays only; changing selection requires
//! clicking the dedicated `"이 버전 선택"` button.

use crate::state::WorkbenchState;
use crate::v4_version_actions::ShotVersionOrigin;
use cosmic_text::{FontSystem, SwashCache};
use vcue_gui_primitives::{
    controls::{Action, Controls, Rect},
    pixels::{color_from_argb, rect, rect_border},
    ACCENT_AMBER, ACCENT_BLUE, ACCENT_PURPLE, BORDER, STATUS_PASS, SURFACE_ALT, TEXT_MUTED,
    TEXT_PRIMARY,
};

/// Shorten a long take ID in the middle while strictly preserving its distinguishing trailing
/// characters (e.g. `_imp_0268`, `_batch_0003`) whenever it does not fit in `max_px`.
pub(crate) fn fit_take_id_preserving_tail(
    controls: &mut Controls,
    fs: &mut FontSystem,
    take_id: &str,
    max_px: f32,
) -> String {
    if controls.width(fs, take_id) <= max_px {
        return take_id.to_string();
    }
    let chars: Vec<char> = take_id.chars().collect();
    if chars.len() <= 14 {
        return take_id.to_string();
    }
    let tail_keep = 12.min(chars.len() - 2);
    let tail: String = chars[chars.len() - tail_keep..].iter().collect();
    let max_head = chars.len().saturating_sub(tail_keep + 2);
    for head_len in (2..=max_head).rev() {
        let head: String = chars[..head_len].iter().collect();
        let cand = format!("{head}...{tail}");
        if controls.width(fs, &cand) <= max_px {
            return cand;
        }
    }
    format!("...{tail}")
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn paint_shot_versions_panel(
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
    let x0 = bounds[0];
    let y0 = bounds[1];
    let w = (bounds[2] - bounds[0]).max(160.0);
    let h = (bounds[3] - bounds[1]).max(48.0);

    rect(
        buf,
        width,
        height,
        x0 as i32,
        y0 as i32,
        w as i32,
        h as i32,
        0xFF10_151F,
    );
    rect_border(
        buf,
        width,
        height,
        x0 as i32,
        y0 as i32,
        w as i32,
        h as i32,
        1,
        BORDER,
    );

    let entries = state.shot_version_entries();
    let count_s = entries.len().to_string();
    let title = i18n.tf("video.versions.title_fmt", &[("count", &count_s)]);

    let pad = 8.0;
    let inner_x = x0 + pad;
    let inner_r = bounds[2] - pad;
    let inner_w = (inner_r - inner_x).max(120.0);
    let mut y = y0 + 6.0;

    // Header row + scroll controls (compact when vertical space is tight, e.g. 1024x700)
    let compact_v = h < 190.0;
    let show_hint = !compact_v;
    let card_h = if compact_v { 60.0 } else { 68.0 };
    let card_gap = if compact_v { 4.0 } else { 5.0 };
    let list_top_est = y + if show_hint { 39.0 } else { 23.0 };
    let avail_h = (bounds[3] - pad - list_top_est).max(card_h);
    let visible_slots = ((avail_h + card_gap) / (card_h + card_gap))
        .floor()
        .max(1.0) as usize;

    let mut hdr_right = inner_r;
    if entries.len() > visible_slots {
        let next_lbl = i18n.t("video.versions.next");
        let prev_lbl = i18n.t("video.versions.prev");
        let nw = (controls.width(fs, next_lbl) + 10.0).ceil().max(48.0);
        let pw = (controls.width(fs, prev_lbl) + 10.0).ceil().max(48.0);
        let nx = inner_r - nw;
        let px = nx - pw - 4.0;
        controls.button(
            fs,
            swash,
            buf,
            width,
            height,
            [px, y - 1.0, px + pw, y + 20.0],
            prev_lbl,
            SURFACE_ALT,
            color_from_argb(TEXT_PRIMARY),
            Action::ScrollShotVersions(-(visible_slots as i32)),
        );
        controls.button(
            fs,
            swash,
            buf,
            width,
            height,
            [nx, y - 1.0, nx + nw, y + 20.0],
            next_lbl,
            SURFACE_ALT,
            color_from_argb(TEXT_PRIMARY),
            Action::ScrollShotVersions(visible_slots as i32),
        );
        hdr_right = px - 6.0;
    }

    controls.text_styled(
        fs,
        swash,
        buf,
        width,
        height,
        inner_x,
        y + 1.0,
        hdr_right as i32,
        &title,
        true,
        84,
        color_from_argb(TEXT_PRIMARY),
    );
    y += 22.0;

    if show_hint {
        controls.text_styled(
            fs,
            swash,
            buf,
            width,
            height,
            inner_x,
            y,
            inner_r as i32,
            i18n.t("video.versions.hint"),
            false,
            72,
            color_from_argb(TEXT_MUTED),
        );
        y += 17.0;
    }

    if entries.is_empty() {
        controls.text_wrapped(
            fs,
            swash,
            buf,
            width,
            height,
            inner_x,
            y + 6.0,
            inner_w,
            bounds[3] - pad,
            i18n.t("video.versions.empty"),
            false,
            78,
            color_from_argb(TEXT_MUTED),
        );
        return;
    }

    let max_start = entries.len().saturating_sub(visible_slots);
    let start = state.review.version_scroll.min(max_start);
    let end = (start + visible_slots).min(entries.len());

    for entry in &entries[start..end] {
        if y + card_h > bounds[3] - 4.0 {
            break;
        }
        let card: Rect = [inner_x, y, inner_r, y + card_h];
        let bg = if entry.is_previewing {
            0xFF16_2438
        } else if entry.is_selected {
            0xFF14_1D2B
        } else {
            0xFF14_1922
        };
        let border_col = if entry.is_previewing {
            ACCENT_BLUE
        } else if entry.is_approved {
            STATUS_PASS
        } else if entry.is_selected {
            0xFF3B_82F6
        } else {
            BORDER
        };
        rect(
            buf,
            width,
            height,
            card[0] as i32,
            card[1] as i32,
            inner_w as i32,
            card_h as i32,
            bg,
        );
        rect_border(
            buf,
            width,
            height,
            card[0] as i32,
            card[1] as i32,
            inner_w as i32,
            card_h as i32,
            if entry.is_previewing { 2 } else { 1 },
            border_col,
        );

        // Register card-level preview-only click target FIRST so the dedicated select button
        // registered afterward takes hit-test precedence on its own rect.
        controls.target(card, Action::PreviewShotTake(entry.take_id.clone()));

        // Row 1 (full width): Take ID preserving distinguishing end number + compact Origin pill
        let r1_y = y + 3.0;
        let (orig_bg, orig_ink) = match entry.origin {
            ShotVersionOrigin::Imported => (0xFF28_344A, TEXT_PRIMARY),
            ShotVersionOrigin::VcueGenerated => (ACCENT_BLUE, TEXT_PRIMARY),
            ShotVersionOrigin::BatchQueue => (ACCENT_PURPLE, TEXT_PRIMARY),
            ShotVersionOrigin::Repair => (ACCENT_AMBER, 0xFF0A_0D12),
        };
        let orig_w = (controls.width(fs, &entry.origin_label) + 12.0).ceil();
        let orig_x = (inner_r - orig_w - 5.0).max(inner_x + 120.0);
        let id_max_px = (orig_x - (inner_x + 6.0) - 6.0).max(90.0);
        let display_id = fit_take_id_preserving_tail(controls, fs, &entry.take_id, id_max_px);
        controls.text_styled(
            fs,
            swash,
            buf,
            width,
            height,
            inner_x + 6.0,
            r1_y + 1.0,
            (orig_x - 4.0) as i32,
            &display_id,
            true,
            76,
            color_from_argb(TEXT_PRIMARY),
        );
        controls.pill(
            fs,
            swash,
            buf,
            width,
            height,
            orig_x,
            r1_y,
            &entry.origin_label,
            orig_bg,
            color_from_argb(orig_ink),
        );

        // Row 2: Tier + File mtime (or Unknown) + Seed
        let r2_y = y + if compact_v { 21.0 } else { 24.0 };
        let meta_line = format!("{} | {} | {}", entry.tier_label, entry.time_label, entry.seed_label);
        controls.text_styled(
            fs,
            swash,
            buf,
            width,
            height,
            inner_x + 6.0,
            r2_y,
            (inner_r - 6.0) as i32,
            &meta_line,
            false,
            72,
            color_from_argb(TEXT_MUTED),
        );

        // Row 3: Selected / Approved / Viewing badges on left + "Add to Remark" & "Use This Version" on right
        let r3_y = y + if compact_v { 37.0 } else { 43.0 };
        let choose_lbl = i18n.t("video.versions.choose_btn");
        let chosen_lbl = i18n.t("video.versions.chosen_pill");
        let btn_lbl = if entry.is_selected {
            chosen_lbl
        } else {
            choose_lbl
        };
        let remark_lbl = i18n.t("video.versions.add_to_remark_btn");
        let btn_gap = 4.0;
        let left_pad = 6.0;
        let right_pad = 5.0;
        let avail_row_w = (inner_r - right_pad - (inner_x + left_pad)).max(110.0);
        let raw_btn_w = (controls.width(fs, btn_lbl) + 12.0).ceil().clamp(64.0, 132.0);
        let raw_remark_w = (controls.width(fs, remark_lbl) + 12.0).ceil().clamp(72.0, 132.0);
        let (btn_w, remark_w) = if raw_btn_w + raw_remark_w + btn_gap <= avail_row_w {
            (raw_btn_w, raw_remark_w)
        } else {
            let scale = (avail_row_w - btn_gap).max(80.0) / (raw_btn_w + raw_remark_w);
            ((raw_btn_w * scale).floor(), (raw_remark_w * scale).floor())
        };
        let btn_x0 = inner_r - right_pad - btn_w;
        let remark_x0 = (btn_x0 - btn_gap - remark_w).max(inner_x + left_pad);
        let badges_limit = remark_x0 - 4.0;

        let mut bx = inner_x + left_pad;
        if entry.is_selected {
            let lbl = i18n.t("video.versions.badge_selected");
            let est_w = (controls.width(fs, lbl) * 0.85 + 14.0).ceil();
            if bx + est_w <= badges_limit {
                bx += controls.pill(
                    fs,
                    swash,
                    buf,
                    width,
                    height,
                    bx,
                    r3_y + 1.0,
                    lbl,
                    ACCENT_BLUE,
                    color_from_argb(TEXT_PRIMARY),
                ) + 4.0;
            }
        }
        if entry.is_approved {
            let lbl = i18n.t("video.versions.badge_approved");
            let est_w = (controls.width(fs, lbl) * 0.85 + 14.0).ceil();
            if bx + est_w <= badges_limit {
                bx += controls.pill(
                    fs,
                    swash,
                    buf,
                    width,
                    height,
                    bx,
                    r3_y + 1.0,
                    lbl,
                    STATUS_PASS,
                    color_from_argb(0xFF0A_0D12),
                ) + 4.0;
            }
        }
        if entry.is_previewing && !entry.is_selected {
            let lbl = i18n.t("video.versions.badge_viewing");
            let est_w = (controls.width(fs, lbl) * 0.85 + 14.0).ceil();
            if bx + est_w <= badges_limit {
                controls.pill(
                    fs,
                    swash,
                    buf,
                    width,
                    height,
                    bx,
                    r3_y + 1.0,
                    lbl,
                    ACCENT_AMBER,
                    color_from_argb(0xFF0A_0D12),
                );
            }
        }

        controls.button(
            fs,
            swash,
            buf,
            width,
            height,
            [remark_x0, r3_y, remark_x0 + remark_w, r3_y + 21.0],
            remark_lbl,
            SURFACE_ALT,
            color_from_argb(TEXT_PRIMARY),
            Action::InsertVersionToRemark(entry.take_id.clone()),
        );

        if entry.is_selected {
            rect(
                buf,
                width,
                height,
                btn_x0 as i32,
                r3_y as i32,
                btn_w as i32,
                21,
                0xFF1C_2738,
            );
            rect_border(
                buf,
                width,
                height,
                btn_x0 as i32,
                r3_y as i32,
                btn_w as i32,
                21,
                1,
                BORDER,
            );
            controls.text_styled(
                fs,
                swash,
                buf,
                width,
                height,
                btn_x0 + 6.0,
                r3_y + 2.0,
                (btn_x0 + btn_w - 4.0) as i32,
                chosen_lbl,
                false,
                72,
                color_from_argb(TEXT_MUTED),
            );
        } else {
            controls.button(
                fs,
                swash,
                buf,
                width,
                height,
                [btn_x0, r3_y, btn_x0 + btn_w, r3_y + 21.0],
                choose_lbl,
                ACCENT_BLUE,
                color_from_argb(TEXT_PRIMARY),
                Action::SelectTake(entry.take_id.clone()),
            );
        }

        y += card_h + card_gap;
    }
}
