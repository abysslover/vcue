//! Fast deterministic CPU rasterizer for VCUE synthetic media (character sheets,
//! keyframes, animated Draft/Standard/Highlight shots, and repair bridge interiors).

use crate::seam::RgbFrame;
use crate::synth_media::{SynthTierStyle, SynthVisualSpec};
use std::f32::consts::PI;

#[derive(Clone, Copy)]
pub(crate) enum SheetView {
    Front,
    Left,
    Right,
    Back,
}

#[inline]
pub(crate) fn splitmix64(mut x: u64) -> u64 {
    x = x.wrapping_add(0x9E37_79B9_7F4A_7C15);
    x = (x ^ (x >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
    x = (x ^ (x >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
    x ^ (x >> 31)
}

fn hsv_to_rgb(h6: f32, s: f32, v: f32) -> [u8; 3] {
    let h = h6.rem_euclid(6.0);
    let c = v * s;
    let x = c * (1.0 - (h % 2.0 - 1.0).abs());
    let m = v - c;
    let (r, g, b) = if h < 1.0 {
        (c, x, 0.0)
    } else if h < 2.0 {
        (x, c, 0.0)
    } else if h < 3.0 {
        (0.0, c, x)
    } else if h < 4.0 {
        (0.0, x, c)
    } else if h < 5.0 {
        (x, 0.0, c)
    } else {
        (c, 0.0, x)
    };
    [
        ((r + m) * 255.0).round().clamp(0.0, 255.0) as u8,
        ((g + m) * 255.0).round().clamp(0.0, 255.0) as u8,
        ((b + m) * 255.0).round().clamp(0.0, 255.0) as u8,
    ]
}

/// Derive a vibrant, deterministic RGB accent color from `seed`.
pub fn accent_rgb_from_seed(seed: u64) -> [u8; 3] {
    let h = splitmix64(seed ^ 0xA5A5_5A5A_1357_9BDF);
    let hue = ((h & 0xFFFF) as f32) / 65535.0 * 6.0;
    hsv_to_rgb(hue, 0.72, 0.88)
}

pub(crate) fn tier_border_rgb(tier: SynthTierStyle) -> [u8; 3] {
    match tier {
        SynthTierStyle::Draft => [235, 168, 42],
        SynthTierStyle::Standard => [42, 188, 178],
        SynthTierStyle::Highlight => [245, 206, 72],
    }
}

#[inline]
fn lerp_rgb(a: [u8; 3], b: [u8; 3], t: f32) -> [u8; 3] {
    let w = (t.clamp(0.0, 1.0) * 256.0) as u32;
    let inv = 256 - w;
    [
        ((a[0] as u32 * inv + b[0] as u32 * w) >> 8) as u8,
        ((a[1] as u32 * inv + b[1] as u32 * w) >> 8) as u8,
        ((a[2] as u32 * inv + b[2] as u32 * w) >> 8) as u8,
    ]
}

#[inline]
fn scale_rgb(c: [u8; 3], f: f32) -> [u8; 3] {
    let s = (f.clamp(0.0, 2.0) * 256.0) as u32;
    [
        ((c[0] as u32 * s) >> 8).min(255) as u8,
        ((c[1] as u32 * s) >> 8).min(255) as u8,
        ((c[2] as u32 * s) >> 8).min(255) as u8,
    ]
}

struct CharacterPalette {
    skin: [u8; 3],
    hair: [u8; 3],
    jacket: [u8; 3],
    trim: [u8; 3],
    trouser: [u8; 3],
    boot: [u8; 3],
    pack: [u8; 3],
}

fn palette_from_seed(seed: u64, accent_override: Option<[u8; 3]>) -> CharacterPalette {
    let h1 = splitmix64(seed ^ 0x1111_2222_3333_4444);
    let h2 = splitmix64(seed ^ 0x5555_6666_7777_8888);
    let h3 = splitmix64(seed ^ 0x9999_AAAA_BBBB_CCCC);

    let jacket = accent_override.unwrap_or_else(|| accent_rgb_from_seed(seed));
    let trim = hsv_to_rgb(((h1 & 0xFFFF) as f32 / 65535.0) * 6.0, 0.55, 0.94);
    let trouser = hsv_to_rgb(((h2 & 0xFFFF) as f32 / 65535.0) * 6.0, 0.35, 0.42);
    let skin = match (h2 >> 16) % 4 {
        0 => [236, 198, 172],
        1 => [216, 172, 140],
        2 => [176, 128, 96],
        _ => [132, 92, 68],
    };
    let hair = hsv_to_rgb(((h3 & 0xFFFF) as f32 / 65535.0) * 6.0, 0.30, 0.24);
    let boot = scale_rgb(trouser, 0.55);
    let pack = lerp_rgb(jacket, [44, 52, 64], 0.45);
    CharacterPalette {
        skin,
        hair,
        jacket,
        trim,
        trouser,
        boot,
        pack,
    }
}

fn fill_rect(frame: &mut RgbFrame, x0: i32, y0: i32, x1: i32, y1: i32, rgb: [u8; 3]) {
    let w = frame.width as i32;
    let h = frame.height as i32;
    let sx = x0.clamp(0, w) as usize;
    let ex = x1.clamp(0, w) as usize;
    let sy = y0.clamp(0, h) as usize;
    let ey = y1.clamp(0, h) as usize;
    if sx >= ex || sy >= ey {
        return;
    }
    let stride = frame.width as usize * 3;
    for y in sy..ey {
        let slice = &mut frame.pixels[y * stride + sx * 3..y * stride + ex * 3];
        for px in slice.chunks_exact_mut(3) {
            px[0] = rgb[0];
            px[1] = rgb[1];
            px[2] = rgb[2];
        }
    }
}

fn fill_ellipse(frame: &mut RgbFrame, cx: f32, cy: f32, rx: f32, ry: f32, rgb: [u8; 3]) {
    if rx <= 0.5 || ry <= 0.5 {
        return;
    }
    let w = frame.width as i32;
    let h = frame.height as i32;
    let sy = ((cy - ry).floor() as i32).clamp(0, h - 1);
    let ey = ((cy + ry).ceil() as i32).clamp(0, h - 1);
    let stride = frame.width as usize * 3;
    for y in sy..=ey {
        let dy = (y as f32 + 0.5 - cy) / ry;
        let rem = 1.0 - dy * dy;
        if rem < 0.0 {
            continue;
        }
        let half_w = rx * rem.sqrt();
        let sx = ((cx - half_w).ceil() as i32).clamp(0, w) as usize;
        let ex = ((cx + half_w).floor() as i32 + 1).clamp(0, w) as usize;
        if sx >= ex {
            continue;
        }
        let row = (y as usize) * stride;
        for px in frame.pixels[row + sx * 3..row + ex * 3].chunks_exact_mut(3) {
            px[0] = rgb[0];
            px[1] = rgb[1];
            px[2] = rgb[2];
        }
    }
}

fn blend_rect(frame: &mut RgbFrame, x0: i32, y0: i32, x1: i32, y1: i32, rgb: [u8; 3], alpha: f32) {
    let w = frame.width as i32;
    let h = frame.height as i32;
    let sx = x0.clamp(0, w) as usize;
    let ex = x1.clamp(0, w) as usize;
    let sy = y0.clamp(0, h) as usize;
    let ey = y1.clamp(0, h) as usize;
    if sx >= ex || sy >= ey {
        return;
    }
    let a = (alpha.clamp(0.0, 1.0) * 256.0) as u32;
    let inv = 256 - a;
    let r_a = rgb[0] as u32 * a;
    let g_a = rgb[1] as u32 * a;
    let b_a = rgb[2] as u32 * a;
    let stride = frame.width as usize * 3;
    for y in sy..ey {
        let slice = &mut frame.pixels[y * stride + sx * 3..y * stride + ex * 3];
        for px in slice.chunks_exact_mut(3) {
            px[0] = ((px[0] as u32 * inv + r_a) >> 8) as u8;
            px[1] = ((px[1] as u32 * inv + g_a) >> 8) as u8;
            px[2] = ((px[2] as u32 * inv + b_a) >> 8) as u8;
        }
    }
}

fn draw_border(frame: &mut RgbFrame, thickness: i32, rgb: [u8; 3]) {
    let w = frame.width as i32;
    let h = frame.height as i32;
    fill_rect(frame, 0, 0, w, thickness, rgb);
    fill_rect(frame, 0, h - thickness, w, h, rgb);
    fill_rect(frame, 0, 0, thickness, h, rgb);
    fill_rect(frame, w - thickness, 0, w, h, rgb);
}

fn glyph_5x7(ch: char) -> [u8; 7] {
    match ch.to_ascii_uppercase() {
        'A' => [0x0E, 0x11, 0x11, 0x1F, 0x11, 0x11, 0x11],
        'B' => [0x1E, 0x11, 0x11, 0x1E, 0x11, 0x11, 0x1E],
        'C' => [0x0E, 0x11, 0x10, 0x10, 0x10, 0x11, 0x0E],
        'D' => [0x1C, 0x12, 0x11, 0x11, 0x11, 0x12, 0x1C],
        'E' => [0x1F, 0x10, 0x10, 0x1E, 0x10, 0x10, 0x1F],
        'F' => [0x1F, 0x10, 0x10, 0x1E, 0x10, 0x10, 0x10],
        'G' => [0x0E, 0x11, 0x10, 0x17, 0x11, 0x11, 0x0E],
        'H' => [0x11, 0x11, 0x11, 0x1F, 0x11, 0x11, 0x11],
        'I' => [0x0E, 0x04, 0x04, 0x04, 0x04, 0x04, 0x0E],
        'K' => [0x11, 0x12, 0x14, 0x18, 0x14, 0x12, 0x11],
        'L' => [0x10, 0x10, 0x10, 0x10, 0x10, 0x10, 0x1F],
        'M' => [0x11, 0x1B, 0x15, 0x15, 0x11, 0x11, 0x11],
        'N' => [0x11, 0x19, 0x15, 0x13, 0x11, 0x11, 0x11],
        'O' => [0x0E, 0x11, 0x11, 0x11, 0x11, 0x11, 0x0E],
        'P' => [0x1E, 0x11, 0x11, 0x1E, 0x10, 0x10, 0x10],
        'R' => [0x1E, 0x11, 0x11, 0x1E, 0x14, 0x12, 0x11],
        'S' => [0x0F, 0x10, 0x10, 0x0E, 0x01, 0x01, 0x1E],
        'T' => [0x1F, 0x04, 0x04, 0x04, 0x04, 0x04, 0x04],
        'U' => [0x11, 0x11, 0x11, 0x11, 0x11, 0x11, 0x0E],
        'V' => [0x11, 0x11, 0x11, 0x11, 0x11, 0x0A, 0x04],
        'W' => [0x11, 0x11, 0x11, 0x15, 0x15, 0x1B, 0x11],
        'X' => [0x11, 0x11, 0x0A, 0x04, 0x0A, 0x11, 0x11],
        'Y' => [0x11, 0x11, 0x0A, 0x04, 0x04, 0x04, 0x04],
        '0' => [0x0E, 0x11, 0x13, 0x15, 0x19, 0x11, 0x0E],
        '1' => [0x04, 0x0C, 0x04, 0x04, 0x04, 0x04, 0x0E],
        '2' => [0x0E, 0x11, 0x01, 0x06, 0x08, 0x10, 0x1F],
        '3' => [0x1E, 0x01, 0x01, 0x0E, 0x01, 0x01, 0x1E],
        '4' => [0x02, 0x06, 0x0A, 0x12, 0x1F, 0x02, 0x02],
        '5' => [0x1F, 0x10, 0x1E, 0x01, 0x01, 0x11, 0x0E],
        '6' => [0x0E, 0x10, 0x1E, 0x11, 0x11, 0x11, 0x0E],
        '7' => [0x1F, 0x01, 0x02, 0x04, 0x08, 0x08, 0x08],
        '8' => [0x0E, 0x11, 0x11, 0x0E, 0x11, 0x11, 0x0E],
        '9' => [0x0E, 0x11, 0x11, 0x0F, 0x01, 0x02, 0x1C],
        '-' | '_' => [0x00, 0x00, 0x00, 0x1F, 0x00, 0x00, 0x00],
        _ => [0x00; 7],
    }
}

fn draw_text_tag(frame: &mut RgbFrame, x0: i32, y0: i32, scale: i32, text: &str, rgb: [u8; 3]) {
    let s = scale.max(1);
    let mut cx = x0;
    for ch in text.chars().take(24) {
        let bits = glyph_5x7(ch);
        for (row_i, &mask) in bits.iter().enumerate() {
            for col_i in 0..5 {
                if (mask & (1 << (4 - col_i))) != 0 {
                    fill_rect(
                        frame,
                        cx + (col_i as i32) * s,
                        y0 + (row_i as i32) * s,
                        cx + (col_i as i32 + 1) * s,
                        y0 + (row_i as i32 + 1) * s,
                        rgb,
                    );
                }
            }
        }
        cx += 6 * s;
    }
}

pub(crate) fn render_sheet_view_into(
    frame: &mut RgbFrame,
    view: SheetView,
    seed: u64,
    tier: SynthTierStyle,
) {
    let w = frame.width as i32;
    let h = frame.height as i32;
    let pal = palette_from_seed(seed, None);
    let border = tier_border_rgb(tier);

    let (bg_top, bg_bot) = match tier {
        SynthTierStyle::Draft => ([36, 40, 48], [54, 58, 66]),
        SynthTierStyle::Standard => ([28, 38, 48], [56, 74, 88]),
        SynthTierStyle::Highlight => ([22, 26, 38], [58, 52, 68]),
    };
    let stride = frame.width as usize * 3;
    for y in 0..h as usize {
        let c = lerp_rgb(bg_top, bg_bot, y as f32 / (h - 1).max(1) as f32);
        for px in frame.pixels[y * stride..(y + 1) * stride].chunks_exact_mut(3) {
            px[0] = c[0];
            px[1] = c[1];
            px[2] = c[2];
        }
    }

    if tier == SynthTierStyle::Draft {
        for gx in (16..w).step_by(16) {
            blend_rect(frame, gx, 0, gx + 1, h, [190, 165, 110], 0.22);
        }
        for gy in (16..h).step_by(16) {
            blend_rect(frame, 0, gy, w, gy + 1, [190, 165, 110], 0.22);
        }
    } else if tier == SynthTierStyle::Highlight {
        fill_ellipse(
            frame,
            w as f32 * 0.5,
            h as f32 * 0.48,
            w as f32 * 0.36,
            h as f32 * 0.36,
            lerp_rgb(bg_bot, border, 0.22),
        );
    }

    let floor_y = (h * 84) / 100;
    fill_rect(frame, 0, floor_y, w, h, scale_rgb(bg_bot, 0.78));
    fill_rect(frame, 0, floor_y, w, floor_y + 2, lerp_rgb(bg_bot, border, 0.45));
    fill_ellipse(frame, w as f32 * 0.5, floor_y as f32 + 10.0, 48.0, 10.0, scale_rgb(bg_top, 0.55));

    let cx = w / 2;
    match view {
        SheetView::Front => {
            fill_rect(frame, cx - 22, 148, cx - 6, 206, pal.trouser);
            fill_rect(frame, cx + 6, 148, cx + 22, 206, pal.trouser);
            fill_rect(frame, cx - 24, 204, cx - 4, 220, pal.boot);
            fill_rect(frame, cx + 4, 204, cx + 24, 220, pal.boot);
            fill_rect(frame, cx - 44, 94, cx - 28, 156, pal.jacket);
            fill_rect(frame, cx + 28, 94, cx + 44, 156, pal.jacket);
            fill_ellipse(frame, (cx - 36) as f32, 160.0, 7.0, 8.0, pal.skin);
            fill_ellipse(frame, (cx + 36) as f32, 160.0, 7.0, 8.0, pal.skin);
            fill_rect(frame, cx - 28, 86, cx + 28, 152, pal.jacket);
            fill_rect(frame, cx - 6, 86, cx + 6, 148, pal.trim);
            fill_rect(frame, cx - 28, 142, cx + 28, 150, pal.boot);
            fill_rect(frame, cx - 7, 74, cx + 7, 88, pal.skin);
            fill_ellipse(frame, cx as f32, 56.0, 20.0, 23.0, pal.skin);
            fill_ellipse(frame, cx as f32, 42.0, 21.0, 12.0, pal.hair);
            fill_rect(frame, cx - 9, 54, cx - 4, 59, [26, 30, 36]);
            fill_rect(frame, cx + 4, 54, cx + 9, 59, [26, 30, 36]);
            fill_rect(frame, cx - 4, 66, cx + 4, 68, scale_rgb(pal.skin, 0.75));
        }
        SheetView::Left | SheetView::Right => {
            let dir: i32 = if matches!(view, SheetView::Left) { -1 } else { 1 };
            let pack_x0 = if dir < 0 { cx + 10 } else { cx - 30 };
            fill_rect(frame, pack_x0, 92, pack_x0 + 20, 144, pal.pack);
            fill_rect(frame, cx + dir * 6 - 9, 148, cx + dir * 6 + 9, 206, pal.trouser);
            fill_rect(frame, cx - dir * 12 - 8, 150, cx - dir * 12 + 8, 204, scale_rgb(pal.trouser, 0.8));
            fill_rect(frame, cx + dir * 10 - 12, 204, cx + dir * 10 + 12, 220, pal.boot);
            fill_rect(frame, cx - dir * 12 - 10, 202, cx - dir * 12 + 10, 218, scale_rgb(pal.boot, 0.8));
            fill_rect(frame, cx - 18, 86, cx + 18, 152, pal.jacket);
            fill_rect(frame, cx + dir * 8 - 3, 90, cx + dir * 8 + 3, 148, pal.trim);
            fill_rect(frame, cx + dir * 4 - 7, 98, cx + dir * 4 + 7, 156, scale_rgb(pal.jacket, 0.88));
            fill_ellipse(frame, (cx + dir * 6) as f32, 160.0, 6.5, 7.5, pal.skin);
            fill_rect(frame, cx - 6, 74, cx + 6, 88, pal.skin);
            fill_ellipse(frame, cx as f32, 56.0, 18.0, 22.0, pal.skin);
            fill_ellipse(frame, (cx + dir * 17) as f32, 58.0, 5.0, 4.0, pal.skin);
            fill_ellipse(frame, (cx - dir * 5) as f32, 46.0, 17.0, 15.0, pal.hair);
            fill_rect(frame, cx + dir * 9 - 2, 52, cx + dir * 9 + 3, 57, [26, 30, 36]);
        }
        SheetView::Back => {
            fill_rect(frame, cx - 22, 148, cx - 6, 206, scale_rgb(pal.trouser, 0.92));
            fill_rect(frame, cx + 6, 148, cx + 22, 206, scale_rgb(pal.trouser, 0.92));
            fill_rect(frame, cx - 24, 204, cx - 4, 220, pal.boot);
            fill_rect(frame, cx + 4, 204, cx + 24, 220, pal.boot);
            fill_rect(frame, cx - 44, 94, cx - 28, 156, scale_rgb(pal.jacket, 0.9));
            fill_rect(frame, cx + 28, 94, cx + 44, 156, scale_rgb(pal.jacket, 0.9));
            fill_rect(frame, cx - 28, 86, cx + 28, 152, pal.jacket);
            fill_rect(frame, cx - 20, 94, cx + 20, 138, pal.pack);
            fill_rect(frame, cx - 20, 108, cx + 20, 114, pal.trim);
            fill_rect(frame, cx - 28, 142, cx + 28, 150, pal.boot);
            fill_rect(frame, cx - 7, 74, cx + 7, 88, scale_rgb(pal.skin, 0.9));
            fill_ellipse(frame, cx as f32, 55.0, 21.0, 23.0, pal.hair);
        }
    }

    let view_tag = match view {
        SheetView::Front => "FRONT",
        SheetView::Left => "LEFT",
        SheetView::Right => "RIGHT",
        SheetView::Back => "BACK",
    };
    let tier_tag = match tier {
        SynthTierStyle::Draft => "D",
        SynthTierStyle::Standard => "S",
        SynthTierStyle::Highlight => "H",
    };
    blend_rect(frame, 8, 8, 86, 26, [12, 16, 22], 0.65);
    draw_text_tag(frame, 12, 11, 2, view_tag, [242, 245, 248]);
    blend_rect(frame, w - 30, 8, w - 8, 26, [12, 16, 22], 0.65);
    draw_text_tag(frame, w - 24, 11, 2, tier_tag, border);
    draw_border(frame, 4, border);
    if tier == SynthTierStyle::Highlight {
        draw_border(frame, 2, [255, 238, 168]);
    }
}

pub(crate) fn render_shot_frame_into(frame: &mut RgbFrame, spec: &SynthVisualSpec, frame_idx: u32) {
    let w = frame.width as usize;
    let h = frame.height as usize;
    let wi = frame.width as i32;
    let hi = frame.height as i32;
    let stride = w * 3;
    let t = frame_idx as f32 / spec.fps.max(1) as f32;

    let h0 = splitmix64(spec.seed ^ 0x2468_ACE0_1357_9BDF);
    let h1 = splitmix64(spec.seed ^ 0xFEDC_BA98_7654_3210);
    let sky_hue = ((h0 & 0xFFFF) as f32 / 65535.0) * 6.0;
    let sky_top = hsv_to_rgb(sky_hue, 0.42, 0.34);
    let sky_hor = hsv_to_rgb(sky_hue + 0.5, 0.36, 0.72);
    let gnd_near = hsv_to_rgb(sky_hue + 2.2, 0.28, 0.32);
    let gnd_far = hsv_to_rgb(sky_hue + 2.0, 0.22, 0.48);
    let ridge_far_col = lerp_rgb(sky_hor, [34, 42, 58], 0.58);
    let ridge_near_col = lerp_rgb(gnd_far, [24, 30, 42], 0.52);

    let horizon_y = ((h as f32) * (0.56 + 0.015 * (t * 0.7).sin())) as usize;
    let pan = t * 28.0 * if (h1 & 1) == 0 { 1.0 } else { -1.0 };

    // 1D parallax ridge profiles (O(W) trig per frame).
    let mut ridge_far = vec![horizon_y; w];
    let mut ridge_near = vec![horizon_y; w];
    let phase_a = ((h0 >> 16) & 0xFF) as f32 * 0.05;
    let phase_b = ((h1 >> 16) & 0xFF) as f32 * 0.05;
    let amp_far = (h as f32) * 0.12;
    let amp_near = (h as f32) * 0.07;
    let mut min_ridge_far = horizon_y;
    for x in 0..w {
        let xf = x as f32 / (w as f32).max(1.0);
        let hf = 0.5
            + 0.32 * (xf * 7.5 + pan * 0.008 + phase_a).sin()
            + 0.18 * (xf * 17.0 + pan * 0.014 + phase_b).cos();
        let hn = 0.45
            + 0.35 * (xf * 11.0 + pan * 0.022 + phase_b).sin()
            + 0.20 * (xf * 23.0 + pan * 0.032 + phase_a).cos();
        let rf = horizon_y.saturating_sub((hf.max(0.0) * amp_far) as usize);
        if rf < min_ridge_far {
            min_ridge_far = rf;
        }
        ridge_far[x] = rf;
        ridge_near[x] = horizon_y.saturating_sub((hn.max(0.0) * amp_near) as usize);
    }

    // Fast integer scanline sky/ridge/ground fill.
    let is_hl = spec.tier_style == SynthTierStyle::Highlight;
    let mut vig_x = vec![256u32; w];
    if is_hl {
        let denom = w.saturating_sub(1).max(1) as f32;
        for (x, vx) in vig_x.iter_mut().enumerate() {
            let nx = (x as f32 / denom) * 2.0 - 1.0;
            *vx = ((1.0 - 0.22 * nx * nx) * 256.0) as u32;
        }
    }

    for y in 0..h {
        let vy = if is_hl {
            let ny = (y as f32 / h.saturating_sub(1).max(1) as f32) * 2.0 - 1.0;
            ((1.0 - 0.22 * ny * ny) * 256.0) as u32
        } else {
            256
        };
        let row = &mut frame.pixels[y * stride..(y + 1) * stride];
        if y < horizon_y {
            let sky_c = lerp_rgb(sky_top, sky_hor, y as f32 / horizon_y.max(1) as f32);
            if !is_hl && y < min_ridge_far {
                for px in row.chunks_exact_mut(3) {
                    px[0] = sky_c[0];
                    px[1] = sky_c[1];
                    px[2] = sky_c[2];
                }
            } else {
                for (x, px) in row.chunks_exact_mut(3).enumerate() {
                    let c = if y >= ridge_near[x] {
                        ridge_near_col
                    } else if y >= ridge_far[x] {
                        ridge_far_col
                    } else {
                        sky_c
                    };
                    if is_hl {
                        let v = (vig_x[x] * vy) >> 8;
                        px[0] = ((c[0] as u32 * v) >> 8) as u8;
                        px[1] = ((c[1] as u32 * v) >> 8) as u8;
                        px[2] = ((c[2] as u32 * v) >> 8) as u8;
                    } else {
                        px[0] = c[0];
                        px[1] = c[1];
                        px[2] = c[2];
                    }
                }
            }
        } else {
            let g_t = (y - horizon_y) as f32 / (h.saturating_sub(horizon_y).max(1) as f32);
            let gnd_c = lerp_rgb(gnd_far, gnd_near, g_t);
            let stripe_c = lerp_rgb(gnd_c, spec.accent_rgb, 0.18);
            let period = ((28.0 + g_t * 64.0) as usize).max(4);
            let scroll = ((pan * (0.4 + g_t * 1.4)) as i32).rem_euclid(period as i32) as usize;
            if !is_hl {
                for px in row.chunks_exact_mut(3) {
                    px[0] = gnd_c[0];
                    px[1] = gnd_c[1];
                    px[2] = gnd_c[2];
                }
                let first = (period - scroll) % period;
                let mut sx = first;
                while sx < w {
                    for dx in 0..2 {
                        let cx = sx + dx;
                        if cx < w {
                            let idx = cx * 3;
                            row[idx] = stripe_c[0];
                            row[idx + 1] = stripe_c[1];
                            row[idx + 2] = stripe_c[2];
                        }
                    }
                    sx += period;
                }
            } else {
                for (x, px) in row.chunks_exact_mut(3).enumerate() {
                    let c = if (x + scroll) % period < 2 { stripe_c } else { gnd_c };
                    let v = (vig_x[x] * vy) >> 8;
                    px[0] = ((c[0] as u32 * v) >> 8) as u8;
                    px[1] = ((c[1] as u32 * v) >> 8) as u8;
                    px[2] = ((c[2] as u32 * v) >> 8) as u8;
                }
            }
        }
    }

    // Sun disc + clouds
    let sun_x = (w as f32) * (0.22 + 0.56 * (((h1 >> 8) & 0xFF) as f32 / 255.0)) + pan * 0.12;
    let sun_y = (h as f32) * 0.24;
    let sun_r = (h as f32 * 0.065).max(8.0);
    if is_hl {
        fill_ellipse(frame, sun_x, sun_y, sun_r * 2.3, sun_r * 2.3, lerp_rgb(sky_hor, [255, 232, 168], 0.38));
    }
    fill_ellipse(frame, sun_x, sun_y, sun_r, sun_r, [252, 238, 198]);

    let cloud_col = lerp_rgb(sky_hor, [245, 248, 252], 0.55);
    for ci in 0..3 {
        let base_cx = ((ci as f32) * 0.34 + 0.15) * (w as f32) + pan * (0.25 + ci as f32 * 0.08);
        let cx = base_cx.rem_euclid(w as f32 + 120.0) - 60.0;
        let cy = (h as f32) * (0.16 + (ci as f32) * 0.075);
        fill_ellipse(frame, cx, cy, (w as f32 * 0.07).max(14.0), (h as f32 * 0.025).max(5.0), cloud_col);
    }

    // Animated grounded subject silhouette
    let pal = palette_from_seed(spec.seed, Some(spec.accent_rgb));
    let walk_phase = t * 2.0 * PI * 1.25;
    let subj_x = (w as f32) * 0.5 + (t * 0.85 + phase_a).sin() * (w as f32) * 0.16;
    let foot_y = (h as f32) * 0.84;
    let scale = (h as f32 / 384.0).max(0.35);
    let bob = (walk_phase * 2.0).sin().abs() * 4.0 * scale;
    let stride = (walk_phase.sin() * 11.0 * scale).round() as i32;

    fill_ellipse(frame, subj_x, foot_y + 4.0 * scale, 28.0 * scale, 7.0 * scale, scale_rgb(gnd_near, 0.55));
    let sx = subj_x.round() as i32;
    let sy = (foot_y - bob).round() as i32;
    let u = |v: f32| (v * scale).round() as i32;

    fill_rect(frame, sx - u(12.0) + stride, sy - u(52.0), sx - u(2.0) + stride, sy, pal.trouser);
    fill_rect(frame, sx + u(2.0) - stride, sy - u(52.0), sx + u(12.0) - stride, sy, scale_rgb(pal.trouser, 0.85));
    fill_rect(frame, sx - u(14.0) + stride, sy - u(10.0), sx + stride, sy + u(3.0), pal.boot);
    fill_rect(frame, sx - stride, sy - u(10.0), sx + u(14.0) - stride, sy + u(3.0), pal.boot);
    fill_rect(frame, sx - u(18.0), sy - u(106.0), sx + u(18.0), sy - u(50.0), pal.jacket);
    fill_rect(frame, sx - u(5.0), sy - u(104.0), sx + u(5.0), sy - u(52.0), pal.trim);
    fill_rect(frame, sx - u(28.0), sy - u(98.0), sx - u(18.0), sy - u(54.0), pal.jacket);
    fill_rect(frame, sx + u(18.0), sy - u(98.0), sx + u(28.0), sy - u(54.0), pal.jacket);
    fill_ellipse(frame, subj_x, (sy - u(124.0)) as f32, 14.0 * scale, 16.0 * scale, pal.skin);
    fill_ellipse(frame, subj_x, (sy - u(133.0)) as f32, 15.0 * scale, 9.0 * scale, pal.hair);

    // Tier styling
    let border = tier_border_rgb(spec.tier_style);
    match spec.tier_style {
        SynthTierStyle::Draft => {
            let step = (w / 16).max(16) as i32;
            for gx in (step..wi).step_by(step as usize) {
                blend_rect(frame, gx, 0, gx + 1, hi, [235, 196, 120], 0.20);
            }
            for gy in (step..hi).step_by(step as usize) {
                blend_rect(frame, 0, gy, wi, gy + 1, [235, 196, 120], 0.20);
            }
            draw_border(frame, 3, border);
        }
        SynthTierStyle::Standard => draw_border(frame, 2, border),
        SynthTierStyle::Highlight => {
            for orb in 0..4 {
                let ox = ((orb as f32 * 0.23 + 0.12) * (w as f32) + pan * (0.6 + orb as f32 * 0.15))
                    .rem_euclid(w as f32);
                let oy = (h as f32) * (0.34 + 0.14 * (t * 1.1 + orb as f32).sin());
                fill_ellipse(frame, ox, oy, 6.0 * scale, 6.0 * scale, lerp_rgb(spec.accent_rgb, [255, 240, 190], 0.65));
            }
            draw_border(frame, 4, border);
            draw_border(frame, 2, [255, 242, 182]);
        }
    }

    if !spec.label.trim().is_empty() && wi >= 120 && hi >= 48 {
        let tag_w = ((spec.label.chars().count().min(24) as i32) * 12 + 16).min(wi - 16);
        blend_rect(frame, 8, 8, 8 + tag_w, 30, [14, 18, 26], 0.62);
        draw_text_tag(frame, 14, 12, 2, &spec.label, [242, 245, 248]);
    }
}

pub(crate) fn build_micro_seed_luts(seed: u64) -> [[u8; 256]; 3] {
    let h = splitmix64(seed ^ 0x5152_5354_5556_5758);
    let g = [
        0.993 + ((h & 0xFF) as f32 / 255.0) * 0.005,
        0.993 + (((h >> 8) & 0xFF) as f32 / 255.0) * 0.005,
        0.993 + (((h >> 16) & 0xFF) as f32 / 255.0) * 0.005,
    ];
    let b = [
        0.35 + (((h >> 24) & 0xFF) as f32 / 255.0) * 0.55,
        0.35 + (((h >> 32) & 0xFF) as f32 / 255.0) * 0.55,
        0.35 + (((h >> 40) & 0xFF) as f32 / 255.0) * 0.55,
    ];
    let mut luts = [[0u8; 256]; 3];
    for c in 0..3 {
        for v in 0..256 {
            luts[c][v] = (v as f32 * g[c] + b[c]).round().clamp(0.0, 255.0) as u8;
        }
    }
    luts
}

pub(crate) fn apply_rgb_luts(pixels: &mut [u8], luts: &[[u8; 256]; 3]) {
    for px in pixels.chunks_exact_mut(3) {
        px[0] = luts[0][px[0] as usize];
        px[1] = luts[1][px[1] as usize];
        px[2] = luts[2][px[2] as usize];
    }
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn render_keep_after_interior(
    out: &mut [u8],
    entry_end: &[u8],
    exit_start: &[u8],
    width: u32,
    height: u32,
    u: f32,
    seed: u64,
    tier: SynthTierStyle,
) {
    let w = width as usize;
    let h = height as usize;
    let bw = ((0.5 * (1.0 - (PI * u).cos())).clamp(0.0, 1.0) * 256.0) as u32;
    let inv_bw = 256 - bw;
    let env = (PI * u).sin().powi(2);
    let accent = accent_rgb_from_seed(seed);
    let tier_col = tier_border_rgb(tier);
    let phase = (splitmix64(seed) & 0xFFF) as f32 * 0.01;
    let mix_strength = match tier {
        SynthTierStyle::Draft => 0.14,
        SynthTierStyle::Standard => 0.22,
        SynthTierStyle::Highlight => 0.30,
    };

    let mut wave_x = vec![0.0f32; w];
    let mut mod_cols = vec![[0u8; 3]; w];
    for x in 0..w {
        let xf = x as f32 / w.max(1) as f32;
        let wx = 0.5 + 0.5 * (xf * 2.0 * PI + u * 2.0 * PI + phase).sin();
        wave_x[x] = wx;
        mod_cols[x] = lerp_rgb(accent, tier_col, wx);
    }

    for y in 0..h {
        let yf = y as f32 / h.max(1) as f32;
        let wy = 0.5 + 0.5 * (yf * PI + phase).cos();
        let row = y * w * 3;
        for x in 0..w {
            let idx = row + x * 3;
            let br = (entry_end[idx] as u32 * inv_bw + exit_start[idx] as u32 * bw) >> 8;
            let bg = (entry_end[idx + 1] as u32 * inv_bw + exit_start[idx + 1] as u32 * bw) >> 8;
            let bb = (entry_end[idx + 2] as u32 * inv_bw + exit_start[idx + 2] as u32 * bw) >> 8;
            let a = ((env * mix_strength * (0.35 + 0.65 * wave_x[x] * wy)).clamp(0.0, 1.0) * 256.0) as u32;
            let inv_a = 256 - a;
            let mc = mod_cols[x];
            out[idx] = ((br * inv_a + mc[0] as u32 * a) >> 8) as u8;
            out[idx + 1] = ((bg * inv_a + mc[1] as u32 * a) >> 8) as u8;
            out[idx + 2] = ((bb * inv_a + mc[2] as u32 * a) >> 8) as u8;
        }
    }
}
