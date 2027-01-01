//! Cinema-style centered subtitle overlay and pill-shaped slide toggle switch control.

use crate::controls::{Action, Controls, Rect};
use crate::pixels::{blit_rect_clipped, color_from_argb, rect};
use crate::{ACCENT_BLUE, TEXT_PRIMARY};
use cosmic_text::{FontSystem, SwashCache};

const CINEMA_BACKDROP: u32 = 0xCC06_090F;
const CINEMA_SHADOW: u32 = 0xE800_0000;
const CINEMA_TEXT: u32 = 0xFFFF_FFFF;
const TOGGLE_TRACK_OFF: u32 = 0xFF2B_3444;
const TOGGLE_BORDER_OFF: u32 = 0xFF47_5569;
const TOGGLE_BORDER_ON: u32 = 0xFF60_A5FA;
const TOGGLE_KNOB_OFF: u32 = 0xFFCB_D5E1;
const TOGGLE_KNOB_ON: u32 = 0xFFFF_FFFF;
const TOGGLE_LABEL_OFF: u32 = 0xFFC0_CADB;

const CINEMA_PAD_X: f32 = 18.0;
const CINEMA_PAD_Y: f32 = 6.0;
const CINEMA_MIN_W: f32 = 80.0;
const CINEMA_MIN_H: f32 = 28.0;

/// Compute a sleek content-hugging cinema subtitle box horizontally centered on `vp`,
/// positioned `bottom_inset` px above `vp[3]`, and clamped strictly inside `vp`.
pub fn compute_cinema_subtitle_box(vp: Rect, used_w: f32, text_h: f32, bottom_inset: f32) -> Rect {
    let vp_w = (vp[2] - vp[0]).max(0.0);
    let vp_h = (vp[3] - vp[1]).max(0.0);
    if vp_w <= 0.0 || vp_h <= 0.0 {
        return [vp[0], vp[1], vp[0], vp[1]];
    }
    let max_w = (vp_w - 16.0).max(0.0).min(vp_w);
    let min_w = CINEMA_MIN_W.min(vp_w);
    let box_w = (used_w.max(0.0) + CINEMA_PAD_X * 2.0)
        .min(if max_w >= min_w { max_w } else { vp_w })
        .max(min_w)
        .min(vp_w);
    let max_h = (vp_h * 0.42).max(CINEMA_MIN_H).min(vp_h);
    let min_h = CINEMA_MIN_H.min(vp_h);
    let box_h = (text_h.max(0.0) + CINEMA_PAD_Y * 2.0)
        .min(max_h)
        .max(min_h)
        .min(vp_h);

    let cx = (vp[0] + vp[2]) * 0.5;
    let bx0 = (cx - box_w * 0.5).clamp(vp[0], (vp[2] - box_w).max(vp[0]));
    let bx1 = (bx0 + box_w).min(vp[2]);
    let by1 = (vp[3] - bottom_inset.max(0.0)).clamp((vp[1] + box_h).min(vp[3]), vp[3]);
    let by0 = (by1 - box_h).clamp(vp[1], by1);
    [bx0, by0, bx1, by1]
}

fn fill_pill(buf: &mut [u32], width: usize, height: usize, x: i32, y: i32, w: i32, h: i32, c: u32) {
    if w <= 4 || h <= 4 {
        rect(buf, width, height, x, y, w, h, c);
        return;
    }
    rect(buf, width, height, x + 2, y, w - 4, 1, c);
    rect(buf, width, height, x + 1, y + 1, w - 2, 1, c);
    rect(buf, width, height, x, y + 2, w, h - 4, c);
    rect(buf, width, height, x + 1, y + h - 2, w - 2, 1, c);
    rect(buf, width, height, x + 2, y + h - 1, w - 4, 1, c);
}

fn fill_knob(buf: &mut [u32], width: usize, height: usize, x: i32, y: i32, s: i32, c: u32) {
    if s <= 4 {
        rect(buf, width, height, x, y, s, s, c);
        return;
    }
    rect(buf, width, height, x + 2, y, s - 4, 1, c);
    rect(buf, width, height, x + 1, y + 1, s - 2, s - 2, c);
    rect(buf, width, height, x + 2, y + s - 1, s - 4, 1, c);
    rect(buf, width, height, x, y + 2, s, s - 4, c);
}

impl Controls {
    /// Draw a tactile pill-shaped slide switch (label + 32x16 capsule track + sliding knob)
    /// and register the entire `[x, y, x + total_w, y + row_h]` rect as click target.
    /// Returns the total consumed horizontal width.
    #[allow(clippy::too_many_arguments)]
    pub fn slide_toggle(
        &mut self,
        fs: &mut FontSystem,
        swash: &mut SwashCache,
        buf: &mut [u32],
        width: usize,
        height: usize,
        x: f32,
        y: f32,
        row_h: f32,
        label: &str,
        on: bool,
        action: Action,
    ) -> f32 {
        let track_w = 32.0f32;
        let track_h = 16.0f32;
        let pad_x = 5.0f32;
        let gap = 6.0f32;
        let lbl_w = if label.is_empty() { 0.0 } else { self.width(fs, label) * 0.84 };
        let total_w = pad_x + lbl_w + if lbl_w > 0.0 { gap } else { 0.0 } + track_w + pad_x;

        let bx = x.round() as i32;
        let by = y.round() as i32;
        let bw = total_w.ceil() as i32;
        let bh = row_h.round() as i32;
        let pill_bg = if on { 0xFF14_233A } else { 0xFF14_1923 };
        let pill_bd = if on { 0xFF2D_4F85 } else { 0xFF26_3042 };
        fill_pill(buf, width, height, bx, by, bw, bh, pill_bd);
        fill_pill(buf, width, height, bx + 1, by + 1, (bw - 2).max(1), (bh - 2).max(1), pill_bg);

        let mut tx = x + pad_x;
        if lbl_w > 0.0 {
            let text_y = y + ((row_h - (self.font_px + 2.0) * self.scale * 0.82).max(2.0) * 0.5);
            let ink = color_from_argb(if on { TEXT_PRIMARY } else { TOGGLE_LABEL_OFF });
            self.text_styled(
                fs,
                swash,
                buf,
                width,
                height,
                tx,
                text_y,
                (x + total_w - track_w - pad_x - 2.0) as i32,
                label,
                on,
                82,
                ink,
            );
            tx += lbl_w + gap;
        }

        let track_x = tx.round() as i32;
        let track_y = (y + (row_h - track_h) * 0.5).round() as i32;
        let tw = track_w as i32;
        let th = track_h as i32;
        let (track_bg, track_bd, knob_col, knob_x) = if on {
            (ACCENT_BLUE, TOGGLE_BORDER_ON, TOGGLE_KNOB_ON, track_x + tw - 14)
        } else {
            (TOGGLE_TRACK_OFF, TOGGLE_BORDER_OFF, TOGGLE_KNOB_OFF, track_x + 2)
        };
        fill_pill(buf, width, height, track_x, track_y, tw, th, track_bd);
        fill_pill(buf, width, height, track_x + 1, track_y + 1, tw - 2, th - 2, track_bg);
        fill_knob(buf, width, height, knob_x, track_y + 2, 12, knob_col);

        self.target([x, y, x + total_w, y + row_h], action);
        total_w
    }

    /// Render horizontally centered bold cinema-style subtitle text inside `vp` with a
    /// translucent dark backdrop, optional centered speaker accent underline, and 1px shadow.
    #[allow(clippy::too_many_arguments)]
    pub fn draw_cinema_subtitle(
        &mut self,
        fs: &mut FontSystem,
        swash: &mut SwashCache,
        buf: &mut [u32],
        width: usize,
        height: usize,
        vp: Rect,
        subtitle: &str,
        size_pct: u16,
        bottom_inset: f32,
        speaker_accent: Option<u32>,
    ) -> Option<Rect> {
        let trimmed = subtitle.trim();
        if trimmed.is_empty() {
            return None;
        }
        let vp_w = vp[2] - vp[0];
        let vp_h = vp[3] - vp[1];
        if vp_w < 32.0 || vp_h < 24.0 {
            return None;
        }
        let max_text_w = (vp_w - 16.0 - CINEMA_PAD_X * 2.0).max(24.0);
        let (text_h, used_w) = {
            let entry = self.shape_wrapped_cached(fs, trimmed, true, size_pct, max_text_w, true);
            (entry.2, entry.3)
        };
        let sub_box = compute_cinema_subtitle_box(vp, used_w, text_h, bottom_inset);
        let (sx, sy, sw, sh) = (
            sub_box[0].round() as i32,
            sub_box[1].round() as i32,
            (sub_box[2] - sub_box[0]).round() as i32,
            (sub_box[3] - sub_box[1]).round() as i32,
        );
        fill_pill(buf, width, height, sx, sy, sw, sh, CINEMA_BACKDROP);
        if let Some(accent) = speaker_accent {
            let aw = ((sw as f32 * 0.45).round() as i32).clamp(24, (sw - 8).max(1));
            let ax = sx + (sw - aw) / 2;
            rect(buf, width, height, ax, sy + sh - 2, aw, 2, accent);
        }

        let box_cx = (sub_box[0] + sub_box[2]) * 0.5;
        let text_ox = (box_cx - max_text_w * 0.5).round() as i32;
        let text_oy = (sub_box[1] + ((sub_box[3] - sub_box[1]) - text_h).max(0.0) * 0.5).round() as i32;
        let clip_x0 = (sub_box[0] + 4.0).floor() as i32;
        let clip_y0 = (sub_box[1] + 2.0).floor() as i32;
        let clip_x1 = (sub_box[2] - 4.0).ceil() as i32;
        let clip_y1 = (sub_box[3] - 2.0).ceil() as i32;

        let entry = self.shape_wrapped_cached(fs, trimmed, true, size_pct, max_text_w, true);
        blit_rect_clipped(
            &mut entry.0, fs, swash, buf, width, height,
            text_ox + 1, text_oy + 1, clip_x0, clip_y0, clip_x1, clip_y1,
            color_from_argb(CINEMA_SHADOW),
        );
        blit_rect_clipped(
            &mut entry.0, fs, swash, buf, width, height,
            text_ox, text_oy, clip_x0, clip_y0, clip_x1, clip_y1,
            color_from_argb(CINEMA_TEXT),
        );
        Some(sub_box)
    }
}
