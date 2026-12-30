//! Strictly clipped software ARGB32 pixel blitting and `cosmic-text` glyph compositing.

use crate::theme::{tone, tone_ink};
use cosmic_text::{Buffer, Color, FontSystem, SwashCache, SwashContent};

/// Blend one pixel `(r, g, b, alpha)` over `dst` (`0xAARRGGBB`).
#[inline(always)]
pub fn blend(dst: &mut u32, r: u32, g: u32, b: u32, alpha: u32) {
    if alpha == 0 {
        return;
    }
    *dst = if alpha == 255 {
        0xFF00_0000 | (r << 16) | (g << 8) | b
    } else {
        let mix = |s: u32, shift: u32| {
            let d = (*dst >> shift) & 0xFF;
            ((d as i32 + (s as i32 - d as i32) * alpha as i32 / 255) as u32) & 0xFF
        };
        0xFF00_0000 | (mix(r, 16) << 16) | (mix(g, 8) << 8) | mix(b, 0)
    };
}

/// Fill a clipped solid rectangle (supports semi-transparent alpha).
pub fn rect(
    buf: &mut [u32],
    width: usize,
    height: usize,
    x: i32,
    y: i32,
    w: i32,
    h: i32,
    color: u32,
) {
    if w <= 0 || h <= 0 || width == 0 || height == 0 {
        return;
    }
    let c = tone(color);
    let alpha = (c >> 24) & 0xFF;
    let r = (c >> 16) & 0xFF;
    let g = (c >> 8) & 0xFF;
    let b = c & 0xFF;
    let y0 = y.max(0);
    let y1 = (y + h).min(height as i32);
    let x0 = x.max(0);
    let x1 = (x + w).min(width as i32);
    if y0 >= y1 || x0 >= x1 {
        return;
    }
    for row in y0..y1 {
        let row_start = row as usize * width;
        if alpha == 255 {
            let slice_start = row_start + x0 as usize;
            let slice_end = (row_start + x1 as usize).min(buf.len());
            if slice_start < slice_end {
                buf[slice_start..slice_end].fill(c);
            }
        } else {
            for col in x0..x1 {
                if let Some(px) = buf.get_mut(row_start + col as usize) {
                    blend(px, r, g, b, alpha);
                }
            }
        }
    }
}

/// Draw a 1px (or `thickness` px) clipped rectangle border.
pub fn rect_border(
    buf: &mut [u32],
    width: usize,
    height: usize,
    x: i32,
    y: i32,
    w: i32,
    h: i32,
    thickness: i32,
    color: u32,
) {
    let t = thickness.max(1);
    rect(buf, width, height, x, y, w, t, color);
    rect(buf, width, height, x, y + h - t, w, t, color);
    rect(buf, width, height, x, y, t, h, color);
    rect(buf, width, height, x + w - t, y, t, h, color);
}

pub fn hline(buf: &mut [u32], width: usize, height: usize, x: i32, y: i32, len: i32, color: u32) {
    rect(buf, width, height, x, y, len, 1, color);
}

pub fn vline(buf: &mut [u32], width: usize, height: usize, x: i32, y: i32, len: i32, color: u32) {
    rect(buf, width, height, x, y, 1, len, color);
}

/// Blit a shaped `cosmic-text` buffer into an ARGB32 frame with strict horizontal/vertical clipping.
#[allow(clippy::too_many_arguments)]
pub fn blit(
    buffer: &mut Buffer,
    fs: &mut FontSystem,
    swash: &mut SwashCache,
    buf: &mut [u32],
    width: usize,
    height: usize,
    ox: i32,
    oy: i32,
    clip_x: i32,
    ink: Color,
) {
    blit_clipped(
        buffer,
        fs,
        swash,
        buf,
        width,
        height,
        ox,
        oy,
        clip_x,
        height as i32,
        ink,
    );
}

/// Blit a shaped `cosmic-text` buffer clipped strictly to `x < clip_x` and `y < clip_y`.
#[allow(clippy::too_many_arguments)]
pub fn blit_clipped(
    buffer: &mut Buffer,
    fs: &mut FontSystem,
    swash: &mut SwashCache,
    buf: &mut [u32],
    width: usize,
    height: usize,
    ox: i32,
    oy: i32,
    clip_x: i32,
    clip_y: i32,
    ink: Color,
) {
    blit_rect_clipped(
        buffer, fs, swash, buf, width, height, ox, oy, 0, 0, clip_x, clip_y, ink,
    );
}

/// Blit a shaped `cosmic-text` buffer clipped strictly to `[clip_x0, clip_x1)` x `[clip_y0, clip_y1)`.
#[allow(clippy::too_many_arguments)]
pub fn blit_rect_clipped(
    buffer: &mut Buffer,
    fs: &mut FontSystem,
    swash: &mut SwashCache,
    buf: &mut [u32],
    width: usize,
    height: usize,
    ox: i32,
    oy: i32,
    clip_x0: i32,
    clip_y0: i32,
    clip_x1: i32,
    clip_y1: i32,
    ink: Color,
) {
    if width == 0 || height == 0 {
        return;
    }
    buffer.shape_until_scroll(fs, false);
    let min_x = clip_x0.max(0);
    let max_x = clip_x1.min(width as i32);
    let min_y = clip_y0.max(0);
    let max_y = clip_y1.min(height as i32);
    if max_y <= min_y || max_x <= min_x {
        return;
    }
    for run in buffer.layout_runs() {
        for glyph in run.glyphs {
            let physical = glyph.physical((0.0, run.line_y), 1.0);
            let ink = tone_ink(glyph.color_opt.unwrap_or(ink));
            let Some(image) = swash.get_image(fs, physical.cache_key).as_ref() else {
                continue;
            };
            let (gw, gh) = (image.placement.width as i32, image.placement.height as i32);
            let (x0, y0) = (
                physical.x + image.placement.left + ox,
                physical.y - image.placement.top + oy,
            );
            let (bytes, colored) = match image.content {
                SwashContent::Mask => (1, false),
                SwashContent::Color => (4, true),
                SwashContent::SubpixelMask => continue,
            };
            let first = (min_x - x0).max(0).min(gw);
            let last = (max_x - x0).clamp(0, gw);
            if first >= last {
                continue;
            }
            let (r, g, b) = (ink.r() as u32, ink.g() as u32, ink.b() as u32);
            for row in 0..gh {
                let py = y0 + row;
                if py < min_y || py >= max_y {
                    continue;
                }
                let row_offset = py as usize * width;
                let dst_start = row_offset + (x0 + first) as usize;
                let dst_end = (row_offset + (x0 + last) as usize).min(buf.len());
                if dst_start >= dst_end {
                    continue;
                }
                let line = &mut buf[dst_start..dst_end];
                let from = (row * gw + first) as usize * bytes;
                let avail = (dst_end - dst_start) * bytes;
                if from + avail > image.data.len() {
                    continue;
                }
                let source = &image.data[from..from + avail];
                if colored {
                    for (dst, texel) in line.iter_mut().zip(source.chunks_exact(4)) {
                        blend(
                            dst,
                            texel[0] as u32,
                            texel[1] as u32,
                            texel[2] as u32,
                            texel[3] as u32,
                        );
                    }
                } else {
                    for (dst, &alpha) in line.iter_mut().zip(source) {
                        blend(dst, r, g, b, alpha as u32);
                    }
                }
            }
        }
    }
}

/// Helper converting `0xAARRGGBB` into `cosmic_text::Color`.
#[inline]
pub fn color_from_argb(c: u32) -> Color {
    Color::rgba(
        ((c >> 16) & 0xFF) as u8,
        ((c >> 8) & 0xFF) as u8,
        (c & 0xFF) as u8,
        ((c >> 24) & 0xFF) as u8,
    )
}

/// Fast zero-allocation RGB24 -> ARGB32 blit scaled and letterboxed inside `dst_rect`.
///
/// Preserves true photographic RGB color (does not apply UI theme lightness inversion),
/// fills letterbox bars inside `dst_rect` with dark matte canvas color, and clips strictly
/// to both `dst_rect` and `0..dst_w` x `0..dst_h`.
#[allow(clippy::too_many_arguments)]
pub fn blit_rgb_scaled(
    buf: &mut [u32],
    dst_w: usize,
    dst_h: usize,
    dst_rect: [f32; 4],
    src_rgb: &[u8],
    src_w: u32,
    src_h: u32,
) {
    if dst_w == 0 || dst_h == 0 || src_w == 0 || src_h == 0 {
        return;
    }
    let sw = src_w as usize;
    let sh = src_h as usize;
    let Some(needed) = sw.checked_mul(sh).and_then(|n| n.checked_mul(3)) else {
        return;
    };
    if src_rgb.len() < needed {
        return;
    }

    let rx0 = dst_rect[0].round() as i32;
    let ry0 = dst_rect[1].round() as i32;
    let rx1 = dst_rect[2].round() as i32;
    let ry1 = dst_rect[3].round() as i32;
    let rw = rx1 - rx0;
    let rh = ry1 - ry0;
    if rw <= 0 || rh <= 0 {
        return;
    }

    let clip_x0 = rx0.max(0).min(dst_w as i32);
    let clip_y0 = ry0.max(0).min(dst_h as i32);
    let clip_x1 = rx1.max(0).min(dst_w as i32);
    let clip_y1 = ry1.max(0).min(dst_h as i32);
    if clip_x0 >= clip_x1 || clip_y0 >= clip_y1 {
        return;
    }

    // Fill letterbox matte inside clipped dst_rect
    const LETTERBOX_MATTE: u32 = 0xFF0A_0D12;
    for row in clip_y0..clip_y1 {
        let base = row as usize * dst_w;
        let s = base + clip_x0 as usize;
        let e = (base + clip_x1 as usize).min(buf.len());
        if s < e {
            buf[s..e].fill(LETTERBOX_MATTE);
        }
    }

    // Compute aspect-preserving letterboxed inner rect inside (rx0..rx1, ry0..ry1)
    let rw_u64 = rw as u64;
    let rh_u64 = rh as u64;
    let sw_u64 = src_w as u64;
    let sh_u64 = src_h as u64;
    let (fit_w, fit_h) = if rw_u64 * sh_u64 <= rh_u64 * sw_u64 {
        let fw = rw;
        let fh = (((rw_u64 * sh_u64) + (sw_u64 / 2)) / sw_u64).clamp(1, rh_u64) as i32;
        (fw, fh)
    } else {
        let fh = rh;
        let fw = (((rh_u64 * sw_u64) + (sh_u64 / 2)) / sh_u64).clamp(1, rw_u64) as i32;
        (fw, fh)
    };

    let ox = rx0 + (rw - fit_w) / 2;
    let oy = ry0 + (rh - fit_h) / 2;

    let draw_x0 = ox.max(clip_x0);
    let draw_y0 = oy.max(clip_y0);
    let draw_x1 = (ox + fit_w).min(clip_x1);
    let draw_y1 = (oy + fit_h).min(clip_y1);
    if draw_x0 >= draw_x1 || draw_y0 >= draw_y1 {
        return;
    }

    let fit_w_u = fit_w as usize;
    let fit_h_u = fit_h as usize;

    // Exact 1:1 native copy fast path (zero resampling blur when source matches viewport).
    if fit_w_u == sw && fit_h_u == sh {
        for row in draw_y0..draw_y1 {
            let sy = (row - oy) as usize;
            let src_row_off = sy * sw * 3;
            let dst_row_off = row as usize * dst_w;
            for col in draw_x0..draw_x1 {
                let dst_idx = dst_row_off + col as usize;
                if dst_idx >= buf.len() {
                    break;
                }
                let si = src_row_off + (col - ox) as usize * 3;
                let r = src_rgb[si] as u32;
                let g = src_rgb[si + 1] as u32;
                let b = src_rgb[si + 2] as u32;
                buf[dst_idx] = 0xFF00_0000 | (r << 16) | (g << 8) | b;
            }
        }
        return;
    }

    // Zero-allocation center-aligned fixed-point (16.16) bilinear scaler: eliminates
    // nearest-neighbor staircasing on downscales and blockiness on upscales.
    let max_x_fp = ((sw - 1) as i64) << 16;
    let max_y_fp = ((sh - 1) as i64) << 16;
    let two_fit_w = (fit_w_u as i64) * 2;
    let two_fit_h = (fit_h_u as i64) * 2;
    let x_step_fp = ((sw as i64) << 16) / (fit_w_u as i64);
    let dx0 = (draw_x0 - ox) as i64;
    let x_start_fp = ((2 * dx0 + 1) * (sw as i64) * 65536 - (fit_w_u as i64) * 65536) / two_fit_w;
    let row_stride = sw * 3;

    for row in draw_y0..draw_y1 {
        let dy = (row - oy) as i64;
        let y_fp = (((2 * dy + 1) * (sh as i64) * 65536 - (fit_h_u as i64) * 65536) / two_fit_h)
            .clamp(0, max_y_fp);
        let y0 = (y_fp >> 16) as usize;
        let y1 = (y0 + 1).min(sh - 1);
        let fy = ((y_fp >> 8) & 0xFF) as u32;
        let iy = 256 - fy;
        let row0_off = y0 * row_stride;
        let row1_off = y1 * row_stride;
        let dst_row_off = row as usize * dst_w;

        let mut x_fp = x_start_fp;
        for col in draw_x0..draw_x1 {
            let dst_idx = dst_row_off + col as usize;
            if dst_idx >= buf.len() {
                break;
            }
            let cx = x_fp.clamp(0, max_x_fp);
            x_fp += x_step_fp;
            let x0 = (cx >> 16) as usize;
            let x1 = (x0 + 1).min(sw - 1);
            let fx = ((cx >> 8) & 0xFF) as u32;
            let ix = 256 - fx;

            let w00 = ix * iy;
            let w10 = fx * iy;
            let w01 = ix * fy;
            let w11 = fx * fy;

            let i00 = row0_off + x0 * 3;
            let i10 = row0_off + x1 * 3;
            let i01 = row1_off + x0 * 3;
            let i11 = row1_off + x1 * 3;

            let r = (src_rgb[i00] as u32 * w00
                + src_rgb[i10] as u32 * w10
                + src_rgb[i01] as u32 * w01
                + src_rgb[i11] as u32 * w11
                + 32768)
                >> 16;
            let g = (src_rgb[i00 + 1] as u32 * w00
                + src_rgb[i10 + 1] as u32 * w10
                + src_rgb[i01 + 1] as u32 * w01
                + src_rgb[i11 + 1] as u32 * w11
                + 32768)
                >> 16;
            let b = (src_rgb[i00 + 2] as u32 * w00
                + src_rgb[i10 + 2] as u32 * w10
                + src_rgb[i01 + 2] as u32 * w01
                + src_rgb[i11 + 2] as u32 * w11
                + 32768)
                >> 16;
            buf[dst_idx] = 0xFF00_0000 | (r << 16) | (g << 8) | b;
        }
    }
}
