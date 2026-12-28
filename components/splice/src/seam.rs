use serde::{Deserialize, Serialize};
use thiserror::Error;

/// Default overlap window for Genesis one-take seam fading (15-24 frames, supporting H3 22f = 17+5).
pub const MIN_OVERLAP_FRAMES: usize = 15;
pub const DEFAULT_OVERLAP_FRAMES: usize = 16;
pub const MAX_OVERLAP_FRAMES: usize = 24;

/// Minimum boundary/overlap PSNR (dB) required to pass seam verification.
pub const MIN_SEAM_PSNR_DB: f64 = 38.0;

/// Maximum allowed frame-to-frame temporal motion delta divergence (0..255 scale) across an overlap.
pub const MAX_SEAM_MOTION_DIVERGENCE: f64 = 6.0;

/// Maximum allowed mean BT.709 luma drift (0..255 scale) across an overlap after gain/bias matching.
pub const MAX_SEAM_LUMA_DRIFT: f64 = 4.0;

const MAX_FINITE_PSNR_FOR_MEAN_DB: f64 = 99.0;

#[derive(Debug, Error)]
pub enum SpliceError {
    #[error("frame buffer length mismatch: expected {expected} bytes for {width}x{height} RGB8, got {actual}")]
    InvalidFrameBuffer {
        width: u32,
        height: u32,
        expected: usize,
        actual: usize,
    },
    #[error("dimension mismatch: base {w0}x{h0} vs other {w1}x{h1}")]
    DimensionMismatch { w0: u32, h0: u32, w1: u32, h1: u32 },
    #[error("overlap_frames {0} outside valid 15..=24 range")]
    InvalidOverlap(usize),
    #[error("insufficient frames for overlap {overlap}: tail={tail}, head={head}")]
    InsufficientFrames {
        overlap: usize,
        tail: usize,
        head: usize,
    },
    #[error("invalid repair range: {0}")]
    InvalidRepairRange(String),
    #[error("I/O error at {path}: {source}")]
    Io {
        path: String,
        #[source]
        source: std::io::Error,
    },
    #[error("PNG decode error at {path}: {detail}")]
    PngDecode { path: String, detail: String },
    #[error("PNG encode error at {path}: {detail}")]
    PngEncode { path: String, detail: String },
    #[error("external ffmpeg binary not found: {0}")]
    FfmpegNotFound(String),
    #[error("external ffmpeg failed ({program}, exit={status:?}): {stderr}")]
    FfmpegFailed {
        program: String,
        status: Option<i32>,
        stderr: String,
    },
    #[error("missing PNG ledger frame {frame_index} in {dir}")]
    MissingLedgerFrame { dir: String, frame_index: u32 },
    #[error("seam verification failed at {seam}: min_psnr={psnr_db:.2} dB (min {min_required_db:.2} dB), motion_divergence={motion_divergence:.2}, luma_drift={luma_drift:.2}")]
    SeamVerificationFailed {
        seam: String,
        psnr_db: f64,
        min_required_db: f64,
        motion_divergence: f64,
        luma_drift: f64,
    },
    #[error("ROI pixel-lock violation on frame {frame_index}: {changed_pixels} locked pixel(s) changed")]
    PixelLockViolation {
        frame_index: u32,
        changed_pixels: usize,
    },
    #[error("operation cancelled")]
    Cancelled,
}

/// Lossless BT.709 RGB8 frame stored in packed `[R, G, B, ...]` order.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RgbFrame {
    pub width: u32,
    pub height: u32,
    pub pixels: Vec<u8>,
}

impl RgbFrame {
    pub fn new(width: u32, height: u32, pixels: Vec<u8>) -> Result<Self, SpliceError> {
        let expected = (width as usize) * (height as usize) * 3;
        if pixels.len() != expected {
            return Err(SpliceError::InvalidFrameBuffer {
                width,
                height,
                expected,
                actual: pixels.len(),
            });
        }
        Ok(Self {
            width,
            height,
            pixels,
        })
    }

    pub fn filled(width: u32, height: u32, rgb: [u8; 3]) -> Self {
        let n = (width as usize) * (height as usize);
        let mut pixels = Vec::with_capacity(n * 3);
        for _ in 0..n {
            pixels.extend_from_slice(&rgb);
        }
        Self {
            width,
            height,
            pixels,
        }
    }

    #[inline]
    pub fn get_rgb(&self, x: u32, y: u32) -> [u8; 3] {
        let idx = ((y * self.width + x) as usize) * 3;
        [self.pixels[idx], self.pixels[idx + 1], self.pixels[idx + 2]]
    }

    #[inline]
    pub fn set_rgb(&mut self, x: u32, y: u32, rgb: [u8; 3]) {
        let idx = ((y * self.width + x) as usize) * 3;
        self.pixels[idx] = rgb[0];
        self.pixels[idx + 1] = rgb[1];
        self.pixels[idx + 2] = rgb[2];
    }
}

/// Per-channel RGB linear gain and bias transform (`dst_c = gain_c * src_c + bias_c`).
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct ColorGainBias {
    pub gain: [f32; 3],
    pub bias: [f32; 3],
}

impl ColorGainBias {
    pub fn identity() -> Self {
        Self {
            gain: [1.0, 1.0, 1.0],
            bias: [0.0, 0.0, 0.0],
        }
    }

    #[inline]
    pub fn apply_pixel(&self, rgb: [u8; 3]) -> [u8; 3] {
        [
            (rgb[0] as f32 * self.gain[0] + self.bias[0]).round().clamp(0.0, 255.0) as u8,
            (rgb[1] as f32 * self.gain[1] + self.bias[1]).round().clamp(0.0, 255.0) as u8,
            (rgb[2] as f32 * self.gain[2] + self.bias[2]).round().clamp(0.0, 255.0) as u8,
        ]
    }

    pub(crate) fn to_luts(&self) -> [[u8; 256]; 3] {
        let mut luts = [[0u8; 256]; 3];
        for c in 0..3 {
            let g = self.gain[c];
            let b = self.bias[c];
            for v in 0..256 {
                luts[c][v] = (v as f32 * g + b).round().clamp(0.0, 255.0) as u8;
            }
        }
        luts
    }
}

/// Fit per-channel mean/std linear gain and bias mapping `src` color distribution onto `target`.
pub fn fit_rgb_gain_bias(src: &RgbFrame, target: &RgbFrame) -> Result<ColorGainBias, SpliceError> {
    if src.width != target.width || src.height != target.height {
        return Err(SpliceError::DimensionMismatch {
            w0: src.width,
            h0: src.height,
            w1: target.width,
            h1: target.height,
        });
    }
    let n = (src.width as usize) * (src.height as usize);
    if n == 0 {
        return Ok(ColorGainBias::identity());
    }
    let sp = &src.pixels;
    let tp = &target.pixels;
    let len = n * 3;
    let mut sum_s = [0u64; 3];
    let mut sum_t = [0u64; 3];
    let mut sq_s = [0u64; 3];
    let mut sq_t = [0u64; 3];
    let mut i = 0usize;
    while i < len {
        let sr = sp[i] as u64;
        let sg = sp[i + 1] as u64;
        let sb = sp[i + 2] as u64;
        let tr = tp[i] as u64;
        let tg = tp[i + 1] as u64;
        let tb = tp[i + 2] as u64;
        sum_s[0] += sr;
        sum_s[1] += sg;
        sum_s[2] += sb;
        sum_t[0] += tr;
        sum_t[1] += tg;
        sum_t[2] += tb;
        sq_s[0] += sr * sr;
        sq_s[1] += sg * sg;
        sq_s[2] += sb * sb;
        sq_t[0] += tr * tr;
        sq_t[1] += tg * tg;
        sq_t[2] += tb * tb;
        i += 3;
    }

    let nf = n as f64;
    let mut gain = [1.0f32; 3];
    let mut bias = [0.0f32; 3];
    for c in 0..3 {
        let mean_s = sum_s[c] as f64 / nf;
        let mean_t = sum_t[c] as f64 / nf;
        let var_s = (sq_s[c] as f64 / nf - mean_s * mean_s).max(0.0);
        let var_t = (sq_t[c] as f64 / nf - mean_t * mean_t).max(0.0);
        let std_s = var_s.sqrt();
        let std_t = var_t.sqrt();
        let g = if std_s > 1.0 {
            (std_t / std_s).clamp(0.5, 2.0)
        } else {
            1.0
        };
        let b = mean_t - g * mean_s;
        gain[c] = g as f32;
        bias[c] = b as f32;
    }
    Ok(ColorGainBias { gain, bias })
}

/// Apply RGB gain/bias transform to a frame.
pub fn apply_rgb_gain_bias(frame: &RgbFrame, gb: &ColorGainBias) -> RgbFrame {
    let [lr, lg, lb] = gb.to_luts();
    let src = &frame.pixels;
    let len = src.len();
    let mut out = vec![0u8; len];
    let mut i = 0usize;
    while i + 2 < len {
        out[i] = lr[src[i] as usize];
        out[i + 1] = lg[src[i + 1] as usize];
        out[i + 2] = lb[src[i + 2] as usize];
        i += 3;
    }
    RgbFrame {
        width: frame.width,
        height: frame.height,
        pixels: out,
    }
}

/// Compute PSNR in decibels between two identical-size RGB8 frames (`f64::INFINITY` if identical).
pub fn compute_psnr_db(a: &RgbFrame, b: &RgbFrame) -> Result<f64, SpliceError> {
    if a.width != b.width || a.height != b.height {
        return Err(SpliceError::DimensionMismatch {
            w0: a.width,
            h0: a.height,
            w1: b.width,
            h1: b.height,
        });
    }
    let len = a.pixels.len();
    if len == 0 {
        return Ok(f64::INFINITY);
    }
    let ap = &a.pixels;
    let bp = &b.pixels;
    let mut sse = 0u64;
    let mut i = 0usize;
    while i < len {
        let d = ap[i] as i32 - bp[i] as i32;
        sse += (d * d) as u64;
        i += 1;
    }
    let mse = sse as f64 / len as f64;
    if mse <= 1e-12 {
        Ok(f64::INFINITY)
    } else {
        Ok(10.0 * ((255.0 * 255.0) / mse).log10())
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SeamVerification {
    pub overlap_frames: usize,
    pub gain_bias: ColorGainBias,
    pub raw_boundary_psnr_db: f64,
    /// Worst (minimum) matched PSNR across all verified overlap frames (`== min_overlap_psnr_db`).
    pub matched_boundary_psnr_db: f64,
    pub min_required_psnr_db: f64,
    /// Minimum matched PSNR (dB) across ALL `overlap_frames` frames.
    pub min_overlap_psnr_db: f64,
    /// Mean matched PSNR (dB) across ALL `overlap_frames` frames (infinite values clamped to 99.0 dB).
    pub mean_overlap_psnr_db: f64,
    /// Maximum frame-to-frame temporal delta mismatch across `1..overlap_frames` (0..255 scale).
    pub max_motion_divergence: f64,
    /// Maximum mean BT.709 brightness difference across `0..overlap_frames` after gain/bias matching.
    pub max_luma_drift: f64,
    pub passed: bool,
}

#[derive(Debug, Clone)]
pub struct SeamBlendResult {
    pub blended_frames: Vec<RgbFrame>,
    pub verification: SeamVerification,
}

#[inline]
fn finite_psnr_for_mean(psnr_db: f64) -> f64 {
    if psnr_db.is_finite() {
        psnr_db.min(MAX_FINITE_PSNR_FOR_MEAN_DB)
    } else {
        MAX_FINITE_PSNR_FOR_MEAN_DB
    }
}

#[inline]
fn psnr_from_sse(sse: u64, byte_count: usize) -> f64 {
    if byte_count == 0 {
        return f64::INFINITY;
    }
    let mse = sse as f64 / byte_count as f64;
    if mse <= 1e-12 {
        f64::INFINITY
    } else {
        10.0 * ((255.0 * 255.0) / mse).log10()
    }
}

#[inline]
fn luma_drift_from_sums(sum_o: [u64; 3], sum_m: [u64; 3], pixel_count: usize) -> f64 {
    if pixel_count == 0 {
        return 0.0;
    }
    let nf = pixel_count as f64;
    let lo = (0.2126 * sum_o[0] as f64 + 0.7152 * sum_o[1] as f64 + 0.0722 * sum_o[2] as f64) / nf;
    let lm = (0.2126 * sum_m[0] as f64 + 0.7152 * sum_m[1] as f64 + 0.0722 * sum_m[2] as f64) / nf;
    (lo - lm).abs()
}

/// Streaming O(2-frame) accumulator for full-overlap seam verification across all `overlap_frames`.
#[derive(Debug, Clone)]
pub struct SeamOverlapAccumulator {
    overlap_frames: usize,
    gain_bias: ColorGainBias,
    lut: [[u8; 256]; 3],
    raw_boundary_psnr_db: f64,
    min_overlap_psnr_db: f64,
    sum_finite_psnr_db: f64,
    max_motion_divergence: f64,
    max_luma_drift: f64,
    frame_count: usize,
    prev_outgoing: RgbFrame,
    prev_matched: RgbFrame,
}

impl SeamOverlapAccumulator {
    /// Initialize from the overlap anchor frame pair (frame 0 of the overlap).
    pub fn new(
        outgoing_anchor: &RgbFrame,
        incoming_anchor: &RgbFrame,
        overlap_frames: usize,
    ) -> Result<Self, SpliceError> {
        if !(MIN_OVERLAP_FRAMES..=MAX_OVERLAP_FRAMES).contains(&overlap_frames) {
            return Err(SpliceError::InvalidOverlap(overlap_frames));
        }
        let raw_psnr = compute_psnr_db(outgoing_anchor, incoming_anchor)?;
        let gb = fit_rgb_gain_bias(incoming_anchor, outgoing_anchor)?;
        let lut = gb.to_luts();
        let [lr, lg, lb] = lut;
        let op = &outgoing_anchor.pixels;
        let ip = &incoming_anchor.pixels;
        let len = op.len();
        let mut matched_pixels = vec![0u8; len];
        let mut sse = 0u64;
        let mut sum_o = [0u64; 3];
        let mut sum_m = [0u64; 3];
        let mut i = 0usize;
        while i + 2 < len {
            let or = op[i];
            let og = op[i + 1];
            let ob = op[i + 2];
            let mr = lr[ip[i] as usize];
            let mg = lg[ip[i + 1] as usize];
            let mb = lb[ip[i + 2] as usize];
            matched_pixels[i] = mr;
            matched_pixels[i + 1] = mg;
            matched_pixels[i + 2] = mb;
            let dr = or as i32 - mr as i32;
            let dg = og as i32 - mg as i32;
            let db = ob as i32 - mb as i32;
            sse += (dr * dr + dg * dg + db * db) as u64;
            sum_o[0] += or as u64;
            sum_o[1] += og as u64;
            sum_o[2] += ob as u64;
            sum_m[0] += mr as u64;
            sum_m[1] += mg as u64;
            sum_m[2] += mb as u64;
            i += 3;
        }
        let psnr0 = psnr_from_sse(sse, len);
        let luma0 = luma_drift_from_sums(sum_o, sum_m, len / 3);
        let matched0 = RgbFrame {
            width: incoming_anchor.width,
            height: incoming_anchor.height,
            pixels: matched_pixels,
        };
        Ok(Self {
            overlap_frames,
            gain_bias: gb,
            lut,
            raw_boundary_psnr_db: raw_psnr,
            min_overlap_psnr_db: psnr0,
            sum_finite_psnr_db: finite_psnr_for_mean(psnr0),
            max_motion_divergence: 0.0,
            max_luma_drift: luma0,
            frame_count: 1,
            prev_outgoing: outgoing_anchor.clone(),
            prev_matched: matched0,
        })
    }

    pub fn gain_bias(&self) -> ColorGainBias {
        self.gain_bias
    }

    /// Accumulate subsequent overlap frame pair `i` (`1..overlap_frames`).
    pub fn push_frame(
        &mut self,
        outgoing: &RgbFrame,
        incoming: &RgbFrame,
    ) -> Result<(), SpliceError> {
        if outgoing.width != incoming.width || outgoing.height != incoming.height {
            return Err(SpliceError::DimensionMismatch {
                w0: outgoing.width,
                h0: outgoing.height,
                w1: incoming.width,
                h1: incoming.height,
            });
        }
        if self.prev_outgoing.width != outgoing.width
            || self.prev_outgoing.height != outgoing.height
        {
            return Err(SpliceError::DimensionMismatch {
                w0: self.prev_outgoing.width,
                h0: self.prev_outgoing.height,
                w1: outgoing.width,
                h1: outgoing.height,
            });
        }

        let op = &outgoing.pixels;
        let ip = &incoming.pixels;
        let pop = &mut self.prev_outgoing.pixels;
        let pmp = &mut self.prev_matched.pixels;
        let [lr, lg, lb] = self.lut;
        let len = op.len();
        let mut sse = 0u64;
        let mut sum_o = [0u64; 3];
        let mut sum_m = [0u64; 3];
        let mut sum_motion = 0u64;
        let mut i = 0usize;
        while i + 2 < len {
            let or = op[i];
            let og = op[i + 1];
            let ob = op[i + 2];
            let mr = lr[ip[i] as usize];
            let mg = lg[ip[i + 1] as usize];
            let mb = lb[ip[i + 2] as usize];

            let dr = or as i32 - mr as i32;
            let dg = og as i32 - mg as i32;
            let db = ob as i32 - mb as i32;
            sse += (dr * dr + dg * dg + db * db) as u64;

            sum_o[0] += or as u64;
            sum_o[1] += og as u64;
            sum_o[2] += ob as u64;
            sum_m[0] += mr as u64;
            sum_m[1] += mg as u64;
            sum_m[2] += mb as u64;

            let m_r = (or as i32 - pop[i] as i32) - (mr as i32 - pmp[i] as i32);
            let m_g = (og as i32 - pop[i + 1] as i32) - (mg as i32 - pmp[i + 1] as i32);
            let m_b = (ob as i32 - pop[i + 2] as i32) - (mb as i32 - pmp[i + 2] as i32);
            sum_motion += (m_r.unsigned_abs() + m_g.unsigned_abs() + m_b.unsigned_abs()) as u64;

            pop[i] = or;
            pop[i + 1] = og;
            pop[i + 2] = ob;
            pmp[i] = mr;
            pmp[i + 1] = mg;
            pmp[i + 2] = mb;
            i += 3;
        }

        let psnr = psnr_from_sse(sse, len);
        if psnr < self.min_overlap_psnr_db {
            self.min_overlap_psnr_db = psnr;
        }
        self.sum_finite_psnr_db += finite_psnr_for_mean(psnr);
        let luma_drift = luma_drift_from_sums(sum_o, sum_m, len / 3);
        if luma_drift > self.max_luma_drift {
            self.max_luma_drift = luma_drift;
        }
        let motion_div = if len == 0 {
            0.0
        } else {
            sum_motion as f64 / len as f64
        };
        if motion_div > self.max_motion_divergence {
            self.max_motion_divergence = motion_div;
        }
        self.frame_count += 1;
        Ok(())
    }

    /// Finalize full-overlap [`SeamVerification`].
    pub fn finish(self) -> SeamVerification {
        let mean_overlap_psnr_db = self.sum_finite_psnr_db / self.frame_count.max(1) as f64;
        let matched_boundary_psnr_db = self.min_overlap_psnr_db;
        let passed = self.min_overlap_psnr_db >= MIN_SEAM_PSNR_DB
            && self.max_motion_divergence <= MAX_SEAM_MOTION_DIVERGENCE
            && self.max_luma_drift <= MAX_SEAM_LUMA_DRIFT;
        SeamVerification {
            overlap_frames: self.overlap_frames,
            gain_bias: self.gain_bias,
            raw_boundary_psnr_db: self.raw_boundary_psnr_db,
            matched_boundary_psnr_db,
            min_required_psnr_db: MIN_SEAM_PSNR_DB,
            min_overlap_psnr_db: self.min_overlap_psnr_db,
            mean_overlap_psnr_db,
            max_motion_divergence: self.max_motion_divergence,
            max_luma_drift: self.max_luma_drift,
            passed,
        }
    }
}

/// Fit RGB gain/bias on a single seam boundary anchor pair and verify PSNR >= 38.0 dB
/// and luma drift <= 4.0. For full multi-frame overlap verification, use [`verify_seam_overlap`].
pub fn verify_seam_boundary(
    outgoing_anchor: &RgbFrame,
    incoming_anchor: &RgbFrame,
    overlap_frames: usize,
) -> Result<SeamVerification, SpliceError> {
    let acc = SeamOverlapAccumulator::new(outgoing_anchor, incoming_anchor, overlap_frames)?;
    Ok(acc.finish())
}

/// Verify ALL `overlap_frames` frames across an outgoing tail and incoming head:
/// fits RGB gain/bias on frame 0, then checks per-frame matched PSNR, temporal motion delta
/// divergence (`<= MAX_SEAM_MOTION_DIVERGENCE`), and mean BT.709 luma drift (`<= MAX_SEAM_LUMA_DRIFT`).
pub fn verify_seam_overlap(
    outgoing_tail: &[RgbFrame],
    incoming_head: &[RgbFrame],
    overlap_frames: usize,
) -> Result<SeamVerification, SpliceError> {
    if !(MIN_OVERLAP_FRAMES..=MAX_OVERLAP_FRAMES).contains(&overlap_frames) {
        return Err(SpliceError::InvalidOverlap(overlap_frames));
    }
    if outgoing_tail.len() < overlap_frames || incoming_head.len() < overlap_frames {
        return Err(SpliceError::InsufficientFrames {
            overlap: overlap_frames,
            tail: outgoing_tail.len(),
            head: incoming_head.len(),
        });
    }
    let tail_slice = &outgoing_tail[outgoing_tail.len() - overlap_frames..];
    let head_slice = &incoming_head[..overlap_frames];

    let mut acc = SeamOverlapAccumulator::new(&tail_slice[0], &head_slice[0], overlap_frames)?;
    for i in 1..overlap_frames {
        acc.push_frame(&tail_slice[i], &head_slice[i])?;
    }
    Ok(acc.finish())
}

/// Blend a single frame at `step_index` (`0..overlap_frames`) across a seam overlap
/// using pre-fitted RGB gain/bias and a C1 raised-cosine smoothstep fade.
pub fn blend_seam_frame(
    outgoing: &RgbFrame,
    incoming: &RgbFrame,
    gb: &ColorGainBias,
    step_index: usize,
    overlap_frames: usize,
) -> Result<RgbFrame, SpliceError> {
    if !(MIN_OVERLAP_FRAMES..=MAX_OVERLAP_FRAMES).contains(&overlap_frames) {
        return Err(SpliceError::InvalidOverlap(overlap_frames));
    }
    if outgoing.width != incoming.width || outgoing.height != incoming.height {
        return Err(SpliceError::DimensionMismatch {
            w0: outgoing.width,
            h0: outgoing.height,
            w1: incoming.width,
            h1: incoming.height,
        });
    }
    let t = (step_index as f64 + 0.5) / overlap_frames as f64;
    let w = 0.5 * (1.0 - (std::f64::consts::PI * t).cos());
    let inv_w = 1.0 - w;
    let gb_luts = gb.to_luts();
    let mut out_lut = [0u32; 256];
    let mut in_luts = [[0u32; 256]; 3];
    for v in 0..256 {
        out_lut[v] = (v as f64 * inv_w * 65536.0).round() as u32;
        in_luts[0][v] = (gb_luts[0][v] as f64 * w * 65536.0).round() as u32;
        in_luts[1][v] = (gb_luts[1][v] as f64 * w * 65536.0).round() as u32;
        in_luts[2][v] = (gb_luts[2][v] as f64 * w * 65536.0).round() as u32;
    }
    let [ir, ig, ib] = in_luts;
    let op = &outgoing.pixels;
    let ip = &incoming.pixels;
    let len = op.len();
    let mut pixels = vec![0u8; len];
    let mut i = 0usize;
    while i + 2 < len {
        pixels[i] = ((out_lut[op[i] as usize] + ir[ip[i] as usize] + 32768) >> 16) as u8;
        pixels[i + 1] = ((out_lut[op[i + 1] as usize] + ig[ip[i + 1] as usize] + 32768) >> 16) as u8;
        pixels[i + 2] = ((out_lut[op[i + 2] as usize] + ib[ip[i + 2] as usize] + 32768) >> 16) as u8;
        i += 3;
    }
    Ok(RgbFrame {
        width: outgoing.width,
        height: outgoing.height,
        pixels,
    })
}

/// Perform 15-24f overlap RGB Gain/Bias Seam-Fade between the tail of an outgoing take
/// and the head of an incoming bridge take, verifying boundary PSNR >= 38 dB.
pub fn blend_seam_overlap(
    outgoing_tail: &[RgbFrame],
    incoming_head: &[RgbFrame],
    overlap_frames: usize,
) -> Result<SeamBlendResult, SpliceError> {
    if !(MIN_OVERLAP_FRAMES..=MAX_OVERLAP_FRAMES).contains(&overlap_frames) {
        return Err(SpliceError::InvalidOverlap(overlap_frames));
    }
    if outgoing_tail.len() < overlap_frames || incoming_head.len() < overlap_frames {
        return Err(SpliceError::InsufficientFrames {
            overlap: overlap_frames,
            tail: outgoing_tail.len(),
            head: incoming_head.len(),
        });
    }

    let tail_slice = &outgoing_tail[outgoing_tail.len() - overlap_frames..];
    let head_slice = &incoming_head[..overlap_frames];

    let verification = verify_seam_overlap(tail_slice, head_slice, overlap_frames)?;
    let mut blended = Vec::with_capacity(overlap_frames);
    for i in 0..overlap_frames {
        blended.push(blend_seam_frame(
            &tail_slice[i],
            &head_slice[i],
            &verification.gain_bias,
            i,
            overlap_frames,
        )?);
    }

    Ok(SeamBlendResult {
        blended_frames: blended,
        verification,
    })
}

/// Alias for [`blend_seam_overlap`]: perform 15-24f RGB Gain/Bias Seam-Fade across an overlap zone.
pub fn seam_fade_sequence(
    outgoing_tail: &[RgbFrame],
    incoming_head: &[RgbFrame],
    overlap_frames: usize,
) -> Result<SeamBlendResult, SpliceError> {
    blend_seam_overlap(outgoing_tail, incoming_head, overlap_frames)
}
