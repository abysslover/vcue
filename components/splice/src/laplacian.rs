use crate::seam::{apply_rgb_gain_bias, ColorGainBias, RgbFrame, SpliceError};
use serde::{Deserialize, Serialize};
use vcue_model::RoiBox;

/// Width of the exterior annular color-matching ring around the ROI mask (12 pixels).
pub const DONUT_RING_PX: i32 = 12;

/// Single-channel 8-bit ROI mask (`0` = strictly pixel-locked background, `1..=255` = ROI blend weight).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RoiMask {
    pub width: u32,
    pub height: u32,
    pub alpha: Vec<u8>,
}

impl RoiMask {
    pub fn new(width: u32, height: u32, alpha: Vec<u8>) -> Result<Self, SpliceError> {
        let expected = (width as usize) * (height as usize);
        if alpha.len() != expected {
            return Err(SpliceError::InvalidFrameBuffer {
                width,
                height,
                expected,
                actual: alpha.len(),
            });
        }
        Ok(Self {
            width,
            height,
            alpha,
        })
    }

    #[inline]
    pub fn get(&self, x: u32, y: u32) -> u8 {
        self.alpha[(y * self.width + x) as usize]
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PixelLockReport {
    pub total_pixels: usize,
    pub locked_pixels: usize,
    pub locked_changed_pixels: usize,
    pub donut_ring_pixels: usize,
    pub donut_gain_bias: ColorGainBias,
    pub passed: bool,
}

#[derive(Debug, Clone)]
pub struct RoiCompositeResult {
    pub frame: RgbFrame,
    pub report: PixelLockReport,
}

/// Fit per-channel RGB gain & bias between `patch` and `base` strictly on the 12px exterior
/// donut ring (pixels where `mask == 0` within Euclidean distance `1..=DONUT_RING_PX` of any `mask > 0` pixel).
pub fn fit_donut_ring_gain_bias(
    base: &RgbFrame,
    patch: &RgbFrame,
    mask: &RoiMask,
    ring_px: i32,
) -> Result<(ColorGainBias, usize), SpliceError> {
    if base.width != patch.width
        || base.height != patch.height
        || base.width != mask.width
        || base.height != mask.height
    {
        return Err(SpliceError::DimensionMismatch {
            w0: base.width,
            h0: base.height,
            w1: patch.width,
            h1: patch.height,
        });
    }
    let w = base.width as i32;
    let h = base.height as i32;
    let r = ring_px.max(1);

    // Find tight bounding box of mask > 0 to keep donut scan fast
    let mut min_x = w;
    let mut min_y = h;
    let mut max_x = -1i32;
    let mut max_y = -1i32;
    for y in 0..h {
        let row = (y * w) as usize;
        for x in 0..w {
            if mask.alpha[row + x as usize] > 0 {
                min_x = min_x.min(x);
                min_y = min_y.min(y);
                max_x = max_x.max(x);
                max_y = max_y.max(y);
            }
        }
    }
    if max_x < min_x {
        return Ok((ColorGainBias::identity(), 0));
    }

    let sx0 = (min_x - r).max(0);
    let sy0 = (min_y - r).max(0);
    let sx1 = (max_x + r).min(w - 1);
    let sy1 = (max_y + r).min(h - 1);

    // Exact separable O(1)-per-pixel box dilation via sliding window counts.
    let mut h_dilated = vec![false; (w * h) as usize];
    for y in sy0..=sy1 {
        let row = (y * w) as usize;
        let mut active = 0i32;
        let mut init_hi = (sx0 + r).min(w - 1);
        let init_lo = (sx0 - r).max(0);
        for xx in init_lo..=init_hi {
            if mask.alpha[row + xx as usize] > 0 {
                active += 1;
            }
        }
        for x in sx0..=sx1 {
            h_dilated[row + x as usize] = active > 0;
            let drop_x = x - r;
            if drop_x >= 0 && mask.alpha[row + drop_x as usize] > 0 {
                active -= 1;
            }
            init_hi = x + r + 1;
            if init_hi < w && mask.alpha[row + init_hi as usize] > 0 {
                active += 1;
            }
        }
    }

    let mut count = 0usize;
    let mut sum_p = [0u64; 3];
    let mut sum_b = [0u64; 3];
    let mut sq_p = [0u64; 3];
    let mut sq_b = [0u64; 3];
    let pp = &patch.pixels;
    let bp = &base.pixels;
    for x in sx0..=sx1 {
        let mut active = 0i32;
        let init_lo = (sy0 - r).max(0);
        let init_hi = (sy0 + r).min(h - 1);
        for yy in init_lo..=init_hi {
            if h_dilated[(yy * w + x) as usize] {
                active += 1;
            }
        }
        for y in sy0..=sy1 {
            let idx = (y * w + x) as usize;
            if active > 0 && mask.alpha[idx] == 0 {
                count += 1;
                let p3 = idx * 3;
                let pr = pp[p3] as u64;
                let pg = pp[p3 + 1] as u64;
                let pb = pp[p3 + 2] as u64;
                let br = bp[p3] as u64;
                let bg = bp[p3 + 1] as u64;
                let bb = bp[p3 + 2] as u64;
                sum_p[0] += pr;
                sum_p[1] += pg;
                sum_p[2] += pb;
                sum_b[0] += br;
                sum_b[1] += bg;
                sum_b[2] += bb;
                sq_p[0] += pr * pr;
                sq_p[1] += pg * pg;
                sq_p[2] += pb * pb;
                sq_b[0] += br * br;
                sq_b[1] += bg * bg;
                sq_b[2] += bb * bb;
            }
            let drop_y = y - r;
            if drop_y >= 0 && h_dilated[(drop_y * w + x) as usize] {
                active -= 1;
            }
            let add_y = y + r + 1;
            if add_y < h && h_dilated[(add_y * w + x) as usize] {
                active += 1;
            }
        }
    }

    if count == 0 {
        return Ok((ColorGainBias::identity(), 0));
    }
    let nf = count as f64;
    let mut gain = [1.0f32; 3];
    let mut bias = [0.0f32; 3];
    for c in 0..3 {
        let mean_p = sum_p[c] as f64 / nf;
        let mean_b = sum_b[c] as f64 / nf;
        let var_p = (sq_p[c] as f64 / nf - mean_p * mean_p).max(0.0);
        let var_b = (sq_b[c] as f64 / nf - mean_b * mean_b).max(0.0);
        let std_p = var_p.sqrt();
        let std_b = var_b.sqrt();
        let g = if std_p > 1.0 {
            (std_b / std_p).clamp(0.5, 2.0)
        } else {
            1.0
        };
        let b = mean_b - g * mean_p;
        gain[c] = g as f32;
        bias[c] = b as f32;
    }

    Ok((ColorGainBias { gain, bias }, count))
}

#[derive(Clone)]
struct FloatPlane {
    w: usize,
    h: usize,
    data: Vec<f32>,
}

impl FloatPlane {
    fn blur5(&self) -> Self {
        let w = self.w;
        let h = self.h;
        let d = &self.data;
        let mut tmp = vec![0.0f32; w * h];
        let w_max = w.saturating_sub(1);
        for y in 0..h {
            let row = y * w;
            for x in 0..w.min(2) {
                let x0 = x.saturating_sub(2);
                let x1 = x.saturating_sub(1);
                let x3 = (x + 1).min(w_max);
                let x4 = (x + 2).min(w_max);
                tmp[row + x] = (d[row + x0]
                    + 4.0 * d[row + x1]
                    + 6.0 * d[row + x]
                    + 4.0 * d[row + x3]
                    + d[row + x4])
                    * 0.0625;
            }
            if w > 4 {
                let mut x = 2;
                let end = w - 2;
                while x < end {
                    let i = row + x;
                    tmp[i] = (d[i - 2] + 4.0 * d[i - 1] + 6.0 * d[i] + 4.0 * d[i + 1] + d[i + 2])
                        * 0.0625;
                    x += 1;
                }
            }
            for x in w.saturating_sub(2).max(2)..w {
                let x0 = x.saturating_sub(2);
                let x1 = x.saturating_sub(1);
                let x3 = (x + 1).min(w_max);
                let x4 = (x + 2).min(w_max);
                tmp[row + x] = (d[row + x0]
                    + 4.0 * d[row + x1]
                    + 6.0 * d[row + x]
                    + 4.0 * d[row + x3]
                    + d[row + x4])
                    * 0.0625;
            }
        }
        let mut out = vec![0.0f32; w * h];
        let h_max = h.saturating_sub(1);
        for y in 0..h {
            let r0 = y.saturating_sub(2) * w;
            let r1 = y.saturating_sub(1) * w;
            let r2 = y * w;
            let r3 = (y + 1).min(h_max) * w;
            let r4 = (y + 2).min(h_max) * w;
            let mut x = 0;
            while x < w {
                out[r2 + x] = (tmp[r0 + x]
                    + 4.0 * tmp[r1 + x]
                    + 6.0 * tmp[r2 + x]
                    + 4.0 * tmp[r3 + x]
                    + tmp[r4 + x])
                    * 0.0625;
                x += 1;
            }
        }
        Self { w, h, data: out }
    }

    fn downsample(&self) -> Self {
        let blurred = self.blur5();
        let nw = (self.w + 1) / 2;
        let nh = (self.h + 1) / 2;
        let mut out = vec![0.0f32; nw * nh];
        for y in 0..nh {
            let sy = (y * 2).min(self.h - 1);
            for x in 0..nw {
                let sx = (x * 2).min(self.w - 1);
                out[y * nw + x] = blurred.data[sy * self.w + sx];
            }
        }
        Self {
            w: nw,
            h: nh,
            data: out,
        }
    }

    fn upsample(&self, dst_w: usize, dst_h: usize) -> Self {
        let mut out = vec![0.0f32; dst_w * dst_h];
        for y in 0..dst_h {
            let fy = (y as f32) * 0.5;
            let y0 = (fy.floor() as usize).min(self.h - 1);
            let y1 = (y0 + 1).min(self.h - 1);
            let wy = fy - y0 as f32;
            for x in 0..dst_w {
                let fx = (x as f32) * 0.5;
                let x0 = (fx.floor() as usize).min(self.w - 1);
                let x1 = (x0 + 1).min(self.w - 1);
                let wx = fx - x0 as f32;
                let p00 = self.data[y0 * self.w + x0];
                let p10 = self.data[y0 * self.w + x1];
                let p01 = self.data[y1 * self.w + x0];
                let p11 = self.data[y1 * self.w + x1];
                let top = p00 * (1.0 - wx) + p10 * wx;
                let bot = p01 * (1.0 - wx) + p11 * wx;
                out[y * dst_w + x] = top * (1.0 - wy) + bot * wy;
            }
        }
        Self {
            w: dst_w,
            h: dst_h,
            data: out,
        }
    }
}

fn build_gaussian_pyramid(base: FloatPlane, levels: usize) -> Vec<FloatPlane> {
    let mut pyr = vec![base];
    for _ in 1..levels {
        let last = pyr.last().unwrap();
        if last.w <= 2 || last.h <= 2 {
            break;
        }
        pyr.push(last.downsample());
    }
    pyr
}

fn build_laplacian_pyramid(gauss: &[FloatPlane]) -> Vec<FloatPlane> {
    let mut lap = Vec::with_capacity(gauss.len());
    for i in 0..(gauss.len() - 1) {
        let up = gauss[i + 1].upsample(gauss[i].w, gauss[i].h);
        let data: Vec<f32> = gauss[i]
            .data
            .iter()
            .zip(up.data.iter())
            .map(|(a, b)| a - b)
            .collect();
        lap.push(FloatPlane {
            w: gauss[i].w,
            h: gauss[i].h,
            data,
        });
    }
    lap.push(gauss.last().unwrap().clone());
    lap
}

fn collapse_laplacian_pyramid(lap: &[FloatPlane]) -> FloatPlane {
    let mut cur = lap.last().unwrap().clone();
    for i in (0..(lap.len() - 1)).rev() {
        let up = cur.upsample(lap[i].w, lap[i].h);
        let data: Vec<f32> = lap[i]
            .data
            .iter()
            .zip(up.data.iter())
            .map(|(l, u)| l + u)
            .collect();
        cur = FloatPlane {
            w: lap[i].w,
            h: lap[i].h,
            data,
        };
    }
    cur
}

/// Multi-band Laplacian pyramid ROI crop composite with 12px exterior donut color match
/// and strict bit-exact `mask == 0` pixel-lock.
pub fn composite_roi_laplacian(
    base: &RgbFrame,
    patch: &RgbFrame,
    mask: &RoiMask,
    levels: usize,
) -> Result<RoiCompositeResult, SpliceError> {
    let (donut_gb, donut_pixels) = fit_donut_ring_gain_bias(base, patch, mask, DONUT_RING_PX)?;
    let matched_patch = apply_rgb_gain_bias(patch, &donut_gb);

    let w = base.width as usize;
    let h = base.height as usize;
    let n = w * h;
    let levels = levels.clamp(2, 6);

    let mask_plane = FloatPlane {
        w,
        h,
        data: mask.alpha.iter().map(|&v| v as f32 / 255.0).collect(),
    };
    let mask_pyr = build_gaussian_pyramid(mask_plane, levels);

    let mut out_pixels = base.pixels.clone();
    for ch in 0..3 {
        let base_plane = FloatPlane {
            w,
            h,
            data: (0..n).map(|i| base.pixels[i * 3 + ch] as f32).collect(),
        };
        let patch_plane = FloatPlane {
            w,
            h,
            data: (0..n)
                .map(|i| matched_patch.pixels[i * 3 + ch] as f32)
                .collect(),
        };
        let g_base = build_gaussian_pyramid(base_plane, mask_pyr.len());
        let g_patch = build_gaussian_pyramid(patch_plane, mask_pyr.len());
        let l_base = build_laplacian_pyramid(&g_base);
        let l_patch = build_laplacian_pyramid(&g_patch);

        let mut l_blend = Vec::with_capacity(mask_pyr.len());
        for lvl in 0..mask_pyr.len() {
            let m = &mask_pyr[lvl];
            let lb = &l_base[lvl];
            let lp = &l_patch[lvl];
            let data: Vec<f32> = (0..m.data.len())
                .map(|k| lp.data[k] * m.data[k] + lb.data[k] * (1.0 - m.data[k]))
                .collect();
            l_blend.push(FloatPlane {
                w: m.w,
                h: m.h,
                data,
            });
        }
        let collapsed = collapse_laplacian_pyramid(&l_blend);
        for i in 0..n {
            // Strict mask == 0 bit-exact pixel lock!
            if mask.alpha[i] == 0 {
                out_pixels[i * 3 + ch] = base.pixels[i * 3 + ch];
            } else {
                out_pixels[i * 3 + ch] = collapsed.data[i].round().clamp(0.0, 255.0) as u8;
            }
        }
    }

    let frame = RgbFrame {
        width: base.width,
        height: base.height,
        pixels: out_pixels,
    };
    let report = verify_pixel_lock(base, &frame, mask, donut_pixels, donut_gb)?;
    Ok(RoiCompositeResult { frame, report })
}

/// Verify that EVERY pixel where `mask == 0` is bit-for-bit identical between `base` and `composited`.
pub fn verify_pixel_lock(
    base: &RgbFrame,
    composited: &RgbFrame,
    mask: &RoiMask,
    donut_ring_pixels: usize,
    donut_gain_bias: ColorGainBias,
) -> Result<PixelLockReport, SpliceError> {
    if base.width != composited.width
        || base.height != composited.height
        || base.width != mask.width
        || base.height != mask.height
    {
        return Err(SpliceError::DimensionMismatch {
            w0: base.width,
            h0: base.height,
            w1: composited.width,
            h1: composited.height,
        });
    }
    let total_pixels = (base.width as usize) * (base.height as usize);
    let mut locked_pixels = 0usize;
    let mut locked_changed_pixels = 0usize;
    for i in 0..total_pixels {
        if mask.alpha[i] == 0 {
            locked_pixels += 1;
            let b3 = i * 3;
            if base.pixels[b3] != composited.pixels[b3]
                || base.pixels[b3 + 1] != composited.pixels[b3 + 1]
                || base.pixels[b3 + 2] != composited.pixels[b3 + 2]
            {
                locked_changed_pixels += 1;
            }
        }
    }
    Ok(PixelLockReport {
        total_pixels,
        locked_pixels,
        locked_changed_pixels,
        donut_ring_pixels,
        donut_gain_bias,
        passed: locked_changed_pixels == 0,
    })
}

/// Alias for [`composite_roi_laplacian`]: multi-band Laplacian pyramid ROI composite
/// with 12px donut color matching and strict bit-exact `mask == 0` pixel-lock.
pub fn composite_roi_multiband(
    base: &RgbFrame,
    patch: &RgbFrame,
    mask: &RoiMask,
    levels: usize,
) -> Result<RoiCompositeResult, SpliceError> {
    composite_roi_laplacian(base, patch, mask, levels)
}

/// Build a feathered [`RoiMask`] from a [`RoiBox`] where every pixel outside the box
/// is strictly `0` (pixel-locked) and interior pixels ramp smoothly to `255`.
pub fn feathered_mask_from_roi_box(
    width: u32,
    height: u32,
    roi: RoiBox,
    feather_px: u32,
) -> RoiMask {
    let mut alpha = vec![0u8; (width as usize) * (height as usize)];
    if width == 0 || height == 0 || roi.width == 0 || roi.height == 0 {
        return RoiMask {
            width,
            height,
            alpha,
        };
    }
    let x0 = roi.x.min(width);
    let y0 = roi.y.min(height);
    let x1 = roi.x.saturating_add(roi.width).min(width);
    let y1 = roi.y.saturating_add(roi.height).min(height);
    if x1 <= x0 || y1 <= y0 {
        return RoiMask {
            width,
            height,
            alpha,
        };
    }
    let feather = feather_px.max(1);
    for y in y0..y1 {
        let dy = (y - y0).min(y1 - 1 - y);
        let row = (y * width) as usize;
        for x in x0..x1 {
            let dx = (x - x0).min(x1 - 1 - x);
            let dist = dx.min(dy);
            let a = if dist >= feather {
                255u8
            } else {
                (((dist + 1) as f32 / (feather + 1) as f32) * 255.0)
                    .round()
                    .clamp(1.0, 255.0) as u8
            };
            alpha[row + x as usize] = a;
        }
    }
    RoiMask {
        width,
        height,
        alpha,
    }
}
