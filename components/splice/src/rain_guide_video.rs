//! Moving rain-streak guide video generator ported from `streaks.py` & `rain2.py`.
//!
//! Intended STRICTLY as a motion-guide input (`--guide-video`) for video generation models
//! (never composited directly into a finished film). Produces deterministic 672x384 (or
//! configured) 24fps H.264 MP4 guides from either an existing video or a repeated still image.

use crate::pipeline::find_ffmpeg_bin;
use crate::proxy::probe_video_info;
use crate::seam::SpliceError;
use serde::{Deserialize, Serialize};
use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

pub const DEFAULT_RAIN_GUIDE_WIDTH: u32 = 672;
pub const DEFAULT_RAIN_GUIDE_HEIGHT: u32 = 384;
pub const DEFAULT_RAIN_GUIDE_FPS: u32 = 24;
pub const DEFAULT_RAIN_STREAK_COUNT: usize = 520;
pub const DEFAULT_RAIN_ALPHA: f32 = 0.30;
pub const DEFAULT_RAIN_SEED: u64 = 7;

/// Standard rain-guide prompt line inserted before `summary:` (matches `rain2.py`).
pub const RAIN_GUIDE_PROMPT_LINE: &str =
    "<Video 1> is the same shot with the same falling rain. It gives the movement of the people or things and of the thin rain streaks.";

/// Inserts [`RAIN_GUIDE_PROMPT_LINE`] immediately before `summary:` in `prompt` (matching
/// `rain2.py`). Fails if `prompt` does not contain a `summary:` section marker.
pub fn inject_rain_guide_prompt(prompt: &str) -> Result<String, SpliceError> {
    if prompt.contains("the same shot with the same falling rain") {
        return Ok(prompt.to_string());
    }
    if prompt.contains("\n\nsummary:") {
        return Ok(prompt.replacen(
            "\n\nsummary:",
            &format!("\n{RAIN_GUIDE_PROMPT_LINE}\n\nsummary:"),
            1,
        ));
    }
    if prompt.contains("\nsummary:") {
        return Ok(prompt.replacen(
            "\nsummary:",
            &format!("\n{RAIN_GUIDE_PROMPT_LINE}\n\nsummary:"),
            1,
        ));
    }
    if prompt.starts_with("summary:") {
        return Ok(format!("{RAIN_GUIDE_PROMPT_LINE}\n\n{prompt}"));
    }
    Err(SpliceError::InvalidRepairRange(
        "rain guide prompt injection requires a 'summary:' marker in the prompt".to_string(),
    ))
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum RainGuideBase {
    /// Existing base video (e.g. a pre-rendered segment MP4 without rain).
    Video { path: PathBuf },
    /// Single still image repeated for `frames` frames.
    StillImage { path: PathBuf, frames: u32 },
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct RainGuideConfig {
    pub width: u32,
    pub height: u32,
    pub fps: u32,
    pub alpha: f32,
    pub count: usize,
    pub seed: u64,
}

impl Default for RainGuideConfig {
    fn default() -> Self {
        Self {
            width: DEFAULT_RAIN_GUIDE_WIDTH,
            height: DEFAULT_RAIN_GUIDE_HEIGHT,
            fps: DEFAULT_RAIN_GUIDE_FPS,
            alpha: DEFAULT_RAIN_ALPHA,
            count: DEFAULT_RAIN_STREAK_COUNT,
            seed: DEFAULT_RAIN_SEED,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RainGuideResult {
    pub out_path: PathBuf,
    pub width: u32,
    pub height: u32,
    pub frame_count: u32,
    pub streak_count: usize,
    pub seed: u64,
}

/// Deterministic SplitMix64 PRNG so identical seeds always generate identical rain streaks.
struct DetRng(u64);

impl DetRng {
    fn new(seed: u64) -> Self {
        Self(seed.wrapping_add(0x9e37_79b9_7f4a_7c15))
    }

    fn next_u64(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9e37_79b9_7f4a_7c15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
        z ^ (z >> 31)
    }

    fn uniform(&mut self, lo: f32, hi: f32) -> f32 {
        let u = ((self.next_u64() >> 40) as f32) / ((1u32 << 24) as f32);
        lo + u * (hi - lo)
    }
}

fn validate_rain_config(cfg: &RainGuideConfig) -> Result<(), SpliceError> {
    if cfg.width == 0 || cfg.height == 0 || cfg.width % 2 != 0 || cfg.height % 2 != 0 {
        return Err(SpliceError::InvalidRepairRange(format!(
            "rain guide dimensions must be positive even integers (got {}x{})",
            cfg.width, cfg.height
        )));
    }
    if cfg.fps == 0 {
        return Err(SpliceError::InvalidRepairRange("rain guide fps must be >= 1".into()));
    }
    if !cfg.alpha.is_finite() || cfg.alpha <= 0.0 || cfg.alpha > 1.0 {
        return Err(SpliceError::InvalidRepairRange(format!(
            "rain guide alpha must be in (0.0, 1.0] (got {})",
            cfg.alpha
        )));
    }
    if cfg.count == 0 {
        return Err(SpliceError::InvalidRepairRange(
            "rain guide streak count must be >= 1".into(),
        ));
    }
    Ok(())
}

fn plot_aa(layer: &mut [u8], w: i32, h: i32, x: i32, y: i32, coverage: f32) {
    if x < 0 || y < 0 || x >= w || y >= h || coverage <= 0.0 {
        return;
    }
    let idx = (y as usize) * (w as usize) + (x as usize);
    let v = (coverage.clamp(0.0, 1.0) * 255.0).round() as u8;
    if v > layer[idx] {
        layer[idx] = v;
    }
}

/// Anti-aliased line matching OpenCV `cv2.line(..., 255, 1, cv2.LINE_AA)` distance-field
/// coverage (filter half-width ~1.38px so rain streak luminance matches Python `streaks.py`).
fn draw_aa_line(layer: &mut [u8], w: i32, h: i32, x0: f32, y0: f32, x1: f32, y1: f32) {
    const AA_RADIUS: f32 = 1.38;
    let dx = x1 - x0;
    let dy = y1 - y0;
    let len_sq = dx * dx + dy * dy;
    let min_x = (x0.min(x1) - AA_RADIUS).floor() as i32;
    let max_x = (x0.max(x1) + AA_RADIUS).ceil() as i32;
    let min_y = (y0.min(y1) - AA_RADIUS).floor() as i32;
    let max_y = (y0.max(y1) + AA_RADIUS).ceil() as i32;

    let x_lo = min_x.max(0);
    let x_hi = max_x.min(w - 1);
    let y_lo = min_y.max(0);
    let y_hi = max_y.min(h - 1);
    if x_lo > x_hi || y_lo > y_hi {
        return;
    }

    for py in y_lo..=y_hi {
        let pfy = py as f32;
        for px in x_lo..=x_hi {
            let pfx = px as f32;
            let t = if len_sq > 1e-6 {
                (((pfx - x0) * dx + (pfy - y0) * dy) / len_sq).clamp(0.0, 1.0)
            } else {
                0.0
            };
            let cx = x0 + t * dx;
            let cy = y0 + t * dy;
            let dist = ((pfx - cx) * (pfx - cx) + (pfy - cy) * (pfy - cy)).sqrt();
            if dist < AA_RADIUS {
                plot_aa(layer, w, h, px, py, 1.0 - dist / AA_RADIUS);
            }
        }
    }
}

/// Applies deterministic slanting rain streaks in-place onto packed RGB24 frames (`n * h * w * 3`).
/// Exact parameter ranges match `streaks.py::rain()`:
/// - `x in [-60, width)`, `y in [-40, height + 36)`, `L in [22, 46)`, `v in [28, 44)`, slope `0.16`,
///   tint `215`, alpha `cfg.alpha`.
pub fn apply_rain_streaks_rgb24(
    frames_rgb: &mut [u8],
    frame_count: usize,
    cfg: &RainGuideConfig,
) -> Result<(), SpliceError> {
    validate_rain_config(cfg)?;
    let w = cfg.width as usize;
    let h = cfg.height as usize;
    let frame_bytes = w * h * 3;
    if frames_rgb.len() != frame_count * frame_bytes {
        return Err(SpliceError::InvalidRepairRange(format!(
            "rain frame buffer length {} != {} frames * {} bytes",
            frames_rgb.len(),
            frame_count,
            frame_bytes
        )));
    }
    let mut rng = DetRng::new(cfg.seed);
    let mut sx = Vec::with_capacity(cfg.count);
    let mut sy = Vec::with_capacity(cfg.count);
    let mut sl = Vec::with_capacity(cfg.count);
    let mut sv = Vec::with_capacity(cfg.count);
    for _ in 0..cfg.count {
        sx.push(rng.uniform(-60.0, cfg.width as f32));
        sy.push(rng.uniform(-40.0, (cfg.height + 36) as f32));
        sl.push(rng.uniform(22.0, 46.0));
        sv.push(rng.uniform(28.0, 44.0));
    }

    let wrap_y = (cfg.height + 96) as f32; // 480 for h=384
    let wrap_x = (cfg.width + 60) as f32; // 732 for w=672
    let mut layer = vec![0u8; w * h];
    let wi = cfg.width as i32;
    let hi = cfg.height as i32;

    for k in 0..frame_count {
        layer.fill(0);
        let kf = k as f32;
        for i in 0..cfg.count {
            let yy = (sy[i] + sv[i] * kf + 50.0).rem_euclid(wrap_y) - 50.0;
            let xx = (sx[i] + sv[i] * kf * 0.16 + 60.0).rem_euclid(wrap_x) - 60.0;
            draw_aa_line(&mut layer, wi, hi, xx, yy, xx + sl[i] * 0.16, yy + sl[i]);
        }
        let fslice = &mut frames_rgb[k * frame_bytes..(k + 1) * frame_bytes];
        for (px_idx, &lv) in layer.iter().enumerate() {
            if lv == 0 {
                continue;
            }
            let a = (lv as f32 / 255.0) * cfg.alpha;
            let inv = 1.0 - a;
            let off = px_idx * 3;
            fslice[off] = ((fslice[off] as f32) * inv + 215.0 * a).clamp(0.0, 255.0) as u8;
            fslice[off + 1] = ((fslice[off + 1] as f32) * inv + 215.0 * a).clamp(0.0, 255.0) as u8;
            fslice[off + 2] = ((fslice[off + 2] as f32) * inv + 215.0 * a).clamp(0.0, 255.0) as u8;
        }
    }
    Ok(())
}

fn ffmpeg_err(msg: String) -> SpliceError {
    SpliceError::FfmpegFailed {
        program: "ffmpeg".to_string(),
        status: None,
        stderr: msg,
    }
}

fn decode_scaled_rgb24(ffmpeg: &Path, input: &Path, w: u32, h: u32) -> Result<Vec<u8>, SpliceError> {
    if !input.is_file() {
        return Err(SpliceError::InvalidRepairRange(format!(
            "rain guide base file not found: {}",
            input.display()
        )));
    }
    let out = Command::new(ffmpeg)
        .args([
            "-v",
            "error",
            "-i",
            &input.to_string_lossy(),
            "-vf",
            &format!("scale={w}:{h}"),
            "-f",
            "rawvideo",
            "-pix_fmt",
            "rgb24",
            "-",
        ])
        .output()
        .map_err(|e| ffmpeg_err(format!("ffmpeg decode {}: {e}", input.display())))?;
    if !out.status.success() {
        let stderr = String::from_utf8_lossy(&out.stderr);
        return Err(ffmpeg_err(format!(
            "ffmpeg decode {} failed: {stderr}",
            input.display()
        )));
    }
    Ok(out.stdout)
}

/// Generates a rain-streak guide MP4 (`streaks.py::rain()`) from a base video or repeated still
/// image. Writes atomically via a temporary file and verifies output frame count via `ffprobe`.
pub fn generate_rain_guide_mp4(
    base: &RainGuideBase,
    out_path: &Path,
    cfg: &RainGuideConfig,
) -> Result<RainGuideResult, SpliceError> {
    validate_rain_config(cfg)?;
    let ffmpeg = find_ffmpeg_bin()?;
    let frame_bytes = (cfg.width as usize) * (cfg.height as usize) * 3;

    let (mut rgb_buf, frame_count) = match base {
        RainGuideBase::Video { path } => {
            let raw = decode_scaled_rgb24(&ffmpeg, path, cfg.width, cfg.height)?;
            if raw.is_empty() || raw.len() % frame_bytes != 0 {
                return Err(SpliceError::InvalidRepairRange(format!(
                    "decoded base video '{}' byte length {} is not a multiple of {}x{} rgb24 frame",
                    path.display(),
                    raw.len(),
                    cfg.width,
                    cfg.height
                )));
            }
            let n = raw.len() / frame_bytes;
            (raw, n)
        }
        RainGuideBase::StillImage { path, frames } => {
            if *frames == 0 {
                return Err(SpliceError::InvalidRepairRange(
                    "rain guide still-image frames must be >= 1".into(),
                ));
            }
            let one = decode_scaled_rgb24(&ffmpeg, path, cfg.width, cfg.height)?;
            if one.len() < frame_bytes {
                return Err(SpliceError::InvalidRepairRange(format!(
                    "decoded base image '{}' produced {} bytes (< {frame_bytes})",
                    path.display(),
                    one.len()
                )));
            }
            let single = &one[..frame_bytes];
            let n = *frames as usize;
            let mut repeated = Vec::with_capacity(n * frame_bytes);
            for _ in 0..n {
                repeated.extend_from_slice(single);
            }
            (repeated, n)
        }
    };

    apply_rain_streaks_rgb24(&mut rgb_buf, frame_count, cfg)?;

    if let Some(parent) = out_path.parent() {
        fs::create_dir_all(parent).map_err(|source| SpliceError::Io {
            path: parent.display().to_string(),
            source,
        })?;
    }
    let tmp_path = out_path.with_extension(format!("tmp_{}.mp4", std::process::id()));
    let mut child = Command::new(&ffmpeg)
        .args([
            "-v",
            "error",
            "-y",
            "-f",
            "rawvideo",
            "-pix_fmt",
            "rgb24",
            "-s",
            &format!("{}x{}", cfg.width, cfg.height),
            "-r",
            &cfg.fps.to_string(),
            "-i",
            "-",
            "-c:v",
            "libx264",
            "-crf",
            "12",
            "-pix_fmt",
            "yuv420p",
            &tmp_path.to_string_lossy(),
        ])
        .stdin(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|e| ffmpeg_err(format!("spawn ffmpeg encode: {e}")))?;

    if let Some(mut stdin) = child.stdin.take() {
        stdin
            .write_all(&rgb_buf)
            .map_err(|e| ffmpeg_err(format!("pipe rgb24 to ffmpeg: {e}")))?;
    }
    let output = child
        .wait_with_output()
        .map_err(|e| ffmpeg_err(format!("wait ffmpeg encode: {e}")))?;
    if !output.status.success() {
        let _ = fs::remove_file(&tmp_path);
        let stderr = String::from_utf8_lossy(&output.stderr);
        return Err(ffmpeg_err(format!(
            "ffmpeg rain guide encode failed: {stderr}"
        )));
    }

    let info = probe_video_info(&ffmpeg, &tmp_path)?;
    if info.frame_count != frame_count as u32 {
        let _ = fs::remove_file(&tmp_path);
        return Err(ffmpeg_err(format!(
            "rain guide frame count mismatch: expected {frame_count}, got {}",
            info.frame_count
        )));
    }
    fs::rename(&tmp_path, out_path).map_err(|source| SpliceError::Io {
        path: out_path.display().to_string(),
        source,
    })?;

    Ok(RainGuideResult {
        out_path: out_path.to_path_buf(),
        width: info.width,
        height: info.height,
        frame_count: info.frame_count,
        streak_count: cfg.count,
        seed: cfg.seed,
    })
}
