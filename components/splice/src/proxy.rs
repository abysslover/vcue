//! Real 672x384 external `ffmpeg` proxy decoder, short bounded ring buffer,
//! visual anchor candidate extractor, and continuous playback RSS profiler.
//!
//! Strictly external-process only: never decodes video codecs inside Rust and
//! never retains full videos in memory.

use crate::ffmpeg_pipe::{check_cancelled, run_command_cancellable};
use crate::pipeline::read_process_rss_kib;
use crate::proxy_decoder::stream_proxy_frames_cancellable;
use crate::ring_buffer::FrameRingBuffer;
use crate::seam::{RgbFrame, SpliceError};
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::AtomicBool;
use std::sync::{Mutex, OnceLock};
use std::time::UNIX_EPOCH;

pub use crate::proxy_decoder::{
    kill_tracked_process_group, ProxyDecoder, ProxyFrame, StreamingProxyDecoder,
    STREAM_MAX_FORWARD_DRAIN_FRAMES,
};

/// Standard proxy preview width for lightweight GUI scrubbing/playback.
pub const PROXY_WIDTH: u32 = 672;

/// Standard proxy preview height for lightweight GUI scrubbing/playback.
pub const PROXY_HEIGHT: u32 = 384;

/// Maximum HD preview width for crisp native playback (exact 1:1 match for 1344x768 takes).
pub const HD_PREVIEW_MAX_WIDTH: u32 = 1344;

/// Maximum HD preview height for crisp native playback (exact 1:1 match for 1344x768 takes).
pub const HD_PREVIEW_MAX_HEIGHT: u32 = 768;

/// Resolve optimal preview decode dimensions for a source video of `(src_w, src_h)`.
/// - Sources `<= 672x384` (Draft / synthetic tests) keep `(PROXY_WIDTH, PROXY_HEIGHT)`.
/// - Higher-resolution sources (e.g. `1344x768`, `1280x720`, `1920x1080`) preserve native
///   aspect ratio up to `1344x768` (even dimensions `>= 2`), giving exact 1:1 decoding for
///   `1344x768` takes with zero downscale blur.
pub fn preview_dimensions_for_source(src_w: u32, src_h: u32) -> (u32, u32) {
    if src_w == 0 || src_h == 0 || (src_w <= PROXY_WIDTH && src_h <= PROXY_HEIGHT) {
        return (PROXY_WIDTH, PROXY_HEIGHT);
    }
    let max_w = HD_PREVIEW_MAX_WIDTH as u64;
    let max_h = HD_PREVIEW_MAX_HEIGHT as u64;
    let sw = src_w as u64;
    let sh = src_h as u64;
    let (w, h) = if sw <= max_w && sh <= max_h {
        (sw, sh)
    } else if sw * max_h >= sh * max_w {
        let h = ((sh * max_w) + (sw / 2)) / sw;
        (max_w, h)
    } else {
        let w = ((sw * max_h) + (sh / 2)) / sh;
        (w, max_h)
    };
    (((w as u32) & !1).max(2), ((h as u32) & !1).max(2))
}

fn video_dim_cache() -> &'static Mutex<HashMap<(PathBuf, u64, u64), (u32, u32)>> {
    static CACHE: OnceLock<Mutex<HashMap<(PathBuf, u64, u64), (u32, u32)>>> = OnceLock::new();
    CACHE.get_or_init(|| Mutex::new(HashMap::new()))
}

fn file_mtime_len(path: &Path) -> Option<(u64, u64)> {
    let meta = fs::metadata(path).ok()?;
    let mtime = meta
        .modified()
        .ok()
        .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
        .map(|d| d.as_nanos() as u64)
        .unwrap_or(0);
    Some((mtime, meta.len()))
}

/// Non-spawning cache lookup for a video's native `(width, height)`.
/// Returns `Some((w, h))` only if `probe_video_dimensions_cached` already probed this
/// `(path, mtime, len)` — never spawns `ffprobe` on a cache miss.
pub(crate) fn cached_video_dimensions_only(video_path: &Path) -> Option<(u32, u32)> {
    let (mtime, len) = file_mtime_len(video_path)?;
    let key = (video_path.to_path_buf(), mtime, len);
    video_dim_cache().lock().ok()?.get(&key).copied()
}

/// Fast cached probe of a video's native `(width, height)` via lightweight `ffprobe`.
/// Cached by `(path, mtime_nanos, file_len)` so repeated calls take `< 0.01ms` with zero spawns.
pub fn probe_video_dimensions_cached(video_path: &Path) -> Option<(u32, u32)> {
    let (mtime, len) = file_mtime_len(video_path)?;
    let key = (video_path.to_path_buf(), mtime, len);
    if let Ok(guard) = video_dim_cache().lock() {
        if let Some(&dims) = guard.get(&key) {
            return Some(dims);
        }
    }
    let ffmpeg = crate::pipeline::find_ffmpeg_bin().ok()?;
    let ffprobe = find_sibling_ffprobe(&ffmpeg)?;
    let out = Command::new(&ffprobe)
        .args([
            "-v",
            "error",
            "-select_streams",
            "v:0",
            "-show_entries",
            "stream=width,height",
            "-of",
            "csv=p=0:s=x",
        ])
        .arg(video_path)
        .output()
        .ok()?;
    if !out.status.success() {
        return None;
    }
    let text = String::from_utf8_lossy(&out.stdout);
    let line = text.lines().next()?.trim();
    let (ws, hs) = line.split_once('x')?;
    let w = ws.trim().parse::<u32>().ok()?;
    let h = hs.trim().parse::<u32>().ok()?;
    if w == 0 || h == 0 {
        return None;
    }
    if let Ok(mut guard) = video_dim_cache().lock() {
        if guard.len() >= 256 {
            guard.clear();
        }
        guard.insert(key, (w, h));
    }
    Some((w, h))
}

/// Resolve optimal preview decode dimensions `(w, h)` for `video_path` using the cached probe.
pub fn resolve_preview_dimensions_for_video(video_path: &Path) -> (u32, u32) {
    probe_video_dimensions_cached(video_path)
        .map(|(w, h)| preview_dimensions_for_source(w, h))
        .unwrap_or((PROXY_WIDTH, PROXY_HEIGHT))
}

/// Default short ring buffer length for proxy playback (~18.6 MiB at 672x384 RGB24).
pub const DEFAULT_PROXY_RING_FRAMES: usize = 24;

/// Hard upper byte ceiling for proxy playback ring buffers (24 MiB).
pub const DEFAULT_PROXY_RING_MAX_BYTES: usize = 24 * 1024 * 1024;

const MAX_PLAYBACK_RSS_KIB: u64 = 100 * 1024;

/// Video stream metadata probed via external `ffprobe` / `ffmpeg`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ProxyVideoInfo {
    pub width: u32,
    pub height: u32,
    pub fps: f64,
    pub frame_count: u32,
}

/// Bounded window of decoded proxy RGB24 frames streamed from external `ffmpeg`.
#[derive(Debug, Clone)]
pub struct ProxyFrameWindow {
    pub ring: FrameRingBuffer,
    /// Inclusive first frame index requested.
    pub start_frame: u32,
    /// Exclusive upper frame index (`start_frame + decoded_frames`).
    pub end_frame: u32,
    pub video_path: PathBuf,
    pub fps: u32,
}

/// Visual candidate frame before or after a defect for user anchor selection.
/// The app only recommends (`recommended: true`) and never auto-locks.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AnchorCandidateFrame {
    pub frame_index: u32,
    pub frame: RgbFrame,
    pub recommended: bool,
}

/// Measured RSS and ring-buffer telemetry from continuous proxy playback simulation.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PlaybackRssReport {
    pub video_path: PathBuf,
    pub proxy_width: u32,
    pub proxy_height: u32,
    pub ring_frames: usize,
    pub windows_decoded: usize,
    pub frames_decoded: u32,
    pub peak_ring_bytes: usize,
    pub peak_rss_kib: u64,
    pub hwm_rss_kib: u64,
    pub within_100_mib_budget: bool,
}

/// Read process high-water mark (`VmHWM`) in KiB from `/proc/self/status`.
pub fn read_process_hwm_kib() -> u64 {
    let Ok(text) = fs::read_to_string("/proc/self/status") else {
        return 0;
    };
    for line in text.lines() {
        if let Some(rest) = line.strip_prefix("VmHWM:") {
            if let Some(tok) = rest.split_whitespace().next() {
                if let Ok(v) = tok.parse::<u64>() {
                    return v;
                }
            }
        }
    }
    0
}

fn parse_rational_fps(raw: &str) -> Option<f64> {
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed == "0/0" || trimmed == "N/A" {
        return None;
    }
    if let Some((num_s, den_s)) = trimmed.split_once('/') {
        let num: f64 = num_s.trim().parse().ok()?;
        let den: f64 = den_s.trim().parse().ok()?;
        if num > 0.0 && den > 0.0 {
            return Some(num / den);
        }
        return None;
    }
    let v: f64 = trimmed.parse().ok()?;
    if v > 0.0 && v.is_finite() {
        Some(v)
    } else {
        None
    }
}

fn find_sibling_ffprobe(ffmpeg_bin: &Path) -> Option<PathBuf> {
    let candidate = ffmpeg_bin.with_file_name("ffprobe");
    if candidate.is_file() {
        return Some(candidate);
    }
    None
}

fn parse_ffprobe_u32(v: &serde_json::Value) -> Option<u32> {
    if let Some(n) = v.as_u64() {
        return u32::try_from(n).ok();
    }
    if let Some(s) = v.as_str() {
        let t = s.trim();
        if !t.is_empty() && t != "N/A" {
            return t.parse::<u32>().ok();
        }
    }
    None
}

fn parse_ffprobe_f64(v: &serde_json::Value) -> Option<f64> {
    if let Some(n) = v.as_f64() {
        return (n > 0.0 && n.is_finite()).then_some(n);
    }
    if let Some(s) = v.as_str() {
        let t = s.trim();
        if !t.is_empty() && t != "N/A" {
            if let Ok(n) = t.parse::<f64>() {
                if n > 0.0 && n.is_finite() {
                    return Some(n);
                }
            }
        }
    }
    None
}

fn probe_with_ffprobe(
    ffprobe_bin: &Path,
    video_path: &Path,
    cancel: Option<&AtomicBool>,
) -> Result<ProxyVideoInfo, SpliceError> {
    let mut cmd = Command::new(ffprobe_bin);
    cmd.args([
        "-v",
        "error",
        "-select_streams",
        "v:0",
        "-show_entries",
        "stream=width,height,r_frame_rate,avg_frame_rate,nb_frames,duration",
        "-show_entries",
        "format=duration",
        "-of",
        "json",
    ])
    .arg(video_path);
    let output = run_command_cancellable(&mut cmd, cancel)?;
    if !output.status.success() {
        return Err(SpliceError::FfmpegFailed {
            program: ffprobe_bin.display().to_string(),
            status: output.status.code(),
            stderr: String::from_utf8_lossy(&output.stderr).trim().to_string(),
        });
    }
    let val: serde_json::Value =
        serde_json::from_slice(&output.stdout).map_err(|e| SpliceError::FfmpegFailed {
            program: ffprobe_bin.display().to_string(),
            status: output.status.code(),
            stderr: format!("invalid ffprobe JSON: {e}"),
        })?;
    let stream = val
        .get("streams")
        .and_then(|s| s.as_array())
        .and_then(|a| a.first())
        .ok_or_else(|| SpliceError::FfmpegFailed {
            program: ffprobe_bin.display().to_string(),
            status: output.status.code(),
            stderr: "ffprobe returned no video streams".to_string(),
        })?;

    let width = stream
        .get("width")
        .and_then(parse_ffprobe_u32)
        .ok_or_else(|| SpliceError::FfmpegFailed {
            program: ffprobe_bin.display().to_string(),
            status: output.status.code(),
            stderr: "ffprobe missing stream width".to_string(),
        })?;
    let height = stream
        .get("height")
        .and_then(parse_ffprobe_u32)
        .ok_or_else(|| SpliceError::FfmpegFailed {
            program: ffprobe_bin.display().to_string(),
            status: output.status.code(),
            stderr: "ffprobe missing stream height".to_string(),
        })?;
    let fps = stream
        .get("avg_frame_rate")
        .and_then(|v| v.as_str())
        .and_then(parse_rational_fps)
        .or_else(|| {
            stream
                .get("r_frame_rate")
                .and_then(|v| v.as_str())
                .and_then(parse_rational_fps)
        })
        .unwrap_or(24.0);

    let mut frame_count = stream
        .get("nb_frames")
        .and_then(parse_ffprobe_u32)
        .unwrap_or(0);

    if frame_count == 0 {
        check_cancelled(cancel)?;
        // Exact packet count fallback for containers without nb_frames header.
        let mut pkt_cmd = Command::new(ffprobe_bin);
        pkt_cmd
            .args([
                "-v",
                "error",
                "-select_streams",
                "v:0",
                "-count_packets",
                "-show_entries",
                "stream=nb_read_packets",
                "-of",
                "default=nw=1:nk=1",
            ])
            .arg(video_path);
        match run_command_cancellable(&mut pkt_cmd, cancel) {
            Ok(pkt_out) if pkt_out.status.success() => {
                if let Ok(parsed) = String::from_utf8_lossy(&pkt_out.stdout)
                    .trim()
                    .parse::<u32>()
                {
                    frame_count = parsed;
                }
            }
            Err(SpliceError::Cancelled) => return Err(SpliceError::Cancelled),
            _ => {}
        }
    }
    if frame_count == 0 {
        let dur = stream
            .get("duration")
            .and_then(parse_ffprobe_f64)
            .or_else(|| {
                val.get("format")
                    .and_then(|f| f.get("duration"))
                    .and_then(parse_ffprobe_f64)
            })
            .unwrap_or(0.0);
        frame_count = (dur * fps).round().max(0.0) as u32;
    }

    Ok(ProxyVideoInfo {
        width,
        height,
        fps,
        frame_count,
    })
}

fn parse_hms_duration(hms: &str) -> Option<f64> {
    let mut parts = hms.trim().split(':');
    let h: f64 = parts.next()?.parse().ok()?;
    let m: f64 = parts.next()?.parse().ok()?;
    let s: f64 = parts.next()?.parse().ok()?;
    Some(h * 3600.0 + m * 60.0 + s)
}

fn probe_with_ffmpeg_stderr(
    ffmpeg_bin: &Path,
    video_path: &Path,
    cancel: Option<&AtomicBool>,
) -> Result<ProxyVideoInfo, SpliceError> {
    let mut cmd = Command::new(ffmpeg_bin);
    cmd.args(["-hide_banner", "-i"]).arg(video_path);
    let output = run_command_cancellable(&mut cmd, cancel)?;
    let stderr = String::from_utf8_lossy(&output.stderr);

    let mut width = 0u32;
    let mut height = 0u32;
    let mut fps = 0.0f64;
    let mut duration_sec = 0.0f64;

    for line in stderr.lines() {
        let trimmed = line.trim();
        if let Some(rest) = trimmed.strip_prefix("Duration:") {
            if let Some(dur_tok) = rest.split(',').next() {
                if let Some(sec) = parse_hms_duration(dur_tok) {
                    duration_sec = sec;
                }
            }
        }
        if trimmed.contains("Video:") {
            for field in trimmed.split(',') {
                let f = field.trim();
                if width == 0 {
                    if let Some(dim_tok) = f.split_whitespace().next() {
                        if let Some((ws, hs)) = dim_tok.split_once('x') {
                            if let (Ok(w), Ok(h)) = (ws.parse::<u32>(), hs.parse::<u32>()) {
                                if w >= 16 && h >= 16 {
                                    width = w;
                                    height = h;
                                }
                            }
                        }
                    }
                }
                if fps == 0.0 {
                    if let Some(num_tok) = f.strip_suffix(" fps") {
                        if let Ok(v) = num_tok.trim().parse::<f64>() {
                            if v > 0.0 {
                                fps = v;
                            }
                        }
                    }
                }
            }
        }
    }

    if width == 0 || height == 0 {
        return Err(SpliceError::FfmpegFailed {
            program: ffmpeg_bin.display().to_string(),
            status: output.status.code(),
            stderr: format!("failed to parse video metadata from ffmpeg -i: {}", stderr.trim()),
        });
    }
    if fps <= 0.0 {
        fps = 24.0;
    }
    let frame_count = (duration_sec * fps).round().max(0.0) as u32;
    Ok(ProxyVideoInfo {
        width,
        height,
        fps,
        frame_count,
    })
}

/// Probe video dimensions, frame rate, and exact frame count via external `ffprobe`
/// (preferred when located next to `ffmpeg_bin`) or `ffmpeg -i` stderr fallback.
pub fn probe_video_info(ffmpeg_bin: &Path, video_path: &Path) -> Result<ProxyVideoInfo, SpliceError> {
    probe_video_info_cancellable(ffmpeg_bin, video_path, None)
}

/// Cancellable variant of [`probe_video_info`].
pub fn probe_video_info_cancellable(
    ffmpeg_bin: &Path,
    video_path: &Path,
    cancel: Option<&AtomicBool>,
) -> Result<ProxyVideoInfo, SpliceError> {
    check_cancelled(cancel)?;
    if !video_path.is_file() {
        return Err(SpliceError::Io {
            path: video_path.display().to_string(),
            source: std::io::Error::new(std::io::ErrorKind::NotFound, "video file not found"),
        });
    }
    if let Some(ffprobe_bin) = find_sibling_ffprobe(ffmpeg_bin) {
        return probe_with_ffprobe(&ffprobe_bin, video_path, cancel);
    }
    probe_with_ffmpeg_stderr(ffmpeg_bin, video_path, cancel)
}

/// Decode a bounded window of `count` proxy RGB24 frames starting at `start_frame` directly
/// from external `ffmpeg` stdout into a bounded [`FrameRingBuffer`] (`<= 24 MiB`, zero temp PNGs).
#[allow(clippy::too_many_arguments)]
pub fn decode_proxy_window(
    ffmpeg_bin: &Path,
    video_path: &Path,
    fps: u32,
    start_frame: u32,
    count: u32,
    proxy_w: u32,
    proxy_h: u32,
    max_bytes: usize,
) -> Result<ProxyFrameWindow, SpliceError> {
    decode_proxy_window_with_in_frame(
        ffmpeg_bin,
        video_path,
        fps,
        0,
        start_frame,
        count,
        proxy_w,
        proxy_h,
        max_bytes,
        None,
    )
}

/// Decode a bounded window of `count` take-relative proxy RGB24 frames starting at `start_frame`
/// from source frames `[in_frame + start_frame, in_frame + start_frame + count)` using
/// frame-accurate `ffmpeg` `trim=start_frame=S:end_frame=E,setpts=PTS-STARTPTS`, with optional
/// child-process cancellation.
#[allow(clippy::too_many_arguments)]
pub fn decode_proxy_window_with_in_frame(
    ffmpeg_bin: &Path,
    video_path: &Path,
    fps: u32,
    in_frame: u32,
    start_frame: u32,
    count: u32,
    proxy_w: u32,
    proxy_h: u32,
    max_bytes: usize,
    cancel: Option<&AtomicBool>,
) -> Result<ProxyFrameWindow, SpliceError> {
    check_cancelled(cancel)?;
    if !video_path.is_file() {
        return Err(SpliceError::Io {
            path: video_path.display().to_string(),
            source: std::io::Error::new(std::io::ErrorKind::NotFound, "video file not found"),
        });
    }
    let rate = fps.max(1);
    let effective_max_bytes = max_bytes.min(DEFAULT_PROXY_RING_MAX_BYTES);
    let ring_capacity = (count as usize).clamp(1, DEFAULT_PROXY_RING_FRAMES);
    let mut ring = FrameRingBuffer::new(ring_capacity, effective_max_bytes);

    if count == 0 {
        return Ok(ProxyFrameWindow {
            ring,
            start_frame,
            end_frame: start_frame,
            video_path: video_path.to_path_buf(),
            fps: rate,
        });
    }

    let decoded = stream_proxy_frames_cancellable(
        ffmpeg_bin,
        video_path,
        in_frame,
        start_frame,
        count,
        proxy_w,
        proxy_h,
        cancel,
        |take_frame_idx, frame| {
            ring.push(take_frame_idx, frame);
        },
    )?;

    Ok(ProxyFrameWindow {
        ring,
        start_frame,
        end_frame: start_frame.saturating_add(decoded),
        video_path: video_path.to_path_buf(),
        fps: rate,
    })
}

fn pick_evenly_spaced_indices(lo: u32, hi: u32, max_candidates: usize) -> Vec<u32> {
    if hi <= lo || max_candidates == 0 {
        return Vec::new();
    }
    let avail = (hi - lo) as usize;
    if avail <= max_candidates {
        return (lo..hi).collect();
    }
    let span = (avail - 1) as u32;
    let denom = (max_candidates - 1) as u32;
    let mut out = Vec::with_capacity(max_candidates);
    for k in 0..max_candidates as u32 {
        out.push(lo + (k * span) / denom);
    }
    out
}

/// Extract up to 5 evenly-spaced visual candidate frames BEFORE `defect_start`
/// (`[defect_start.saturating_sub(24)..defect_start]`) and up to 5 AFTER `defect_end`
/// (`[defect_end..(defect_end + 24).min(total_frames)]`), marking one recommended candidate
/// on each non-empty side (the app only recommends and never auto-locks).
#[allow(clippy::too_many_arguments)]
pub fn extract_anchor_candidates(
    ffmpeg_bin: &Path,
    video_path: &Path,
    fps: u32,
    defect_start: u32,
    defect_end: u32,
    total_frames: u32,
    thumb_w: u32,
    thumb_h: u32,
) -> Result<(Vec<AnchorCandidateFrame>, Vec<AnchorCandidateFrame>), SpliceError> {
    extract_anchor_candidates_with_in_frame(
        ffmpeg_bin,
        video_path,
        fps,
        0,
        defect_start,
        defect_end,
        total_frames,
        thumb_w,
        thumb_h,
    )
}

/// Extract anchor thumbnail candidates while offsetting source frame reads by `in_frame`.
///
/// Returned `AnchorCandidateFrame.frame_index` values remain take-relative (`0..total_frames`),
/// while pixel content is extracted frame-accurately from `[in_frame + idx]`.
#[allow(clippy::too_many_arguments)]
pub fn extract_anchor_candidates_with_in_frame(
    ffmpeg_bin: &Path,
    video_path: &Path,
    fps: u32,
    in_frame: u32,
    defect_start: u32,
    defect_end: u32,
    total_frames: u32,
    thumb_w: u32,
    thumb_h: u32,
) -> Result<(Vec<AnchorCandidateFrame>, Vec<AnchorCandidateFrame>), SpliceError> {
    let before_lo = defect_start.saturating_sub(24).min(total_frames);
    let before_hi = defect_start.min(total_frames);
    let before_indices = pick_evenly_spaced_indices(before_lo, before_hi, 5);

    let after_lo = defect_end.min(total_frames);
    let after_hi = defect_end.saturating_add(24).min(total_frames);
    let after_indices = pick_evenly_spaced_indices(after_lo, after_hi, 5);

    let mut before_out = Vec::with_capacity(before_indices.len());
    if !before_indices.is_empty() {
        let win = decode_proxy_window_with_in_frame(
            ffmpeg_bin,
            video_path,
            fps,
            in_frame,
            before_lo,
            before_hi - before_lo,
            thumb_w,
            thumb_h,
            DEFAULT_PROXY_RING_MAX_BYTES,
            None,
        )?;
        // Recommend clean frame slightly before defect edge (second-to-last if >= 2 candidates).
        let rec_pos = if before_indices.len() >= 2 {
            before_indices.len() - 2
        } else {
            0
        };
        for (i, &idx) in before_indices.iter().enumerate() {
            if let Some(frame) = win.ring.get(idx) {
                before_out.push(AnchorCandidateFrame {
                    frame_index: idx,
                    frame: frame.clone(),
                    recommended: i == rec_pos,
                });
            }
        }
    }

    let mut after_out = Vec::with_capacity(after_indices.len());
    if !after_indices.is_empty() {
        let win = decode_proxy_window_with_in_frame(
            ffmpeg_bin,
            video_path,
            fps,
            in_frame,
            after_lo,
            after_hi - after_lo,
            thumb_w,
            thumb_h,
            DEFAULT_PROXY_RING_MAX_BYTES,
            None,
        )?;
        // Recommend clean frame slightly after defect edge (second candidate if >= 2 candidates).
        let rec_pos = if after_indices.len() >= 2 { 1 } else { 0 };
        for (i, &idx) in after_indices.iter().enumerate() {
            if let Some(frame) = win.ring.get(idx) {
                after_out.push(AnchorCandidateFrame {
                    frame_index: idx,
                    frame: frame.clone(),
                    recommended: i == rec_pos,
                });
            }
        }
    }

    Ok((before_out, after_out))
}

/// Stream continuously through `0..total_frames` in rolling 24-frame `672x384` proxy windows
/// using a single persistent [`StreamingProxyDecoder`], measuring core process `VmRSS` / `VmHWM`
/// and peak ring-buffer bytes to confirm `<= 100 MiB`.
pub fn measure_playback_rss_profile(
    ffmpeg_bin: &Path,
    video_path: &Path,
    fps: u32,
    total_frames: u32,
) -> Result<PlaybackRssReport, SpliceError> {
    let chunk = DEFAULT_PROXY_RING_FRAMES as u32;
    let mut streamer = StreamingProxyDecoder::new(ffmpeg_bin);
    let mut cursor = 0u32;
    let mut windows_decoded = 0usize;
    let mut frames_decoded = 0u32;
    let mut peak_ring_bytes = 0usize;
    let mut peak_rss_kib = read_process_rss_kib();
    let mut hwm_rss_kib = read_process_hwm_kib();

    while cursor < total_frames {
        let count = (total_frames - cursor).min(chunk);
        let frames = streamer.decode_window(
            video_path,
            total_frames,
            0,
            cursor,
            count,
            PROXY_WIDTH,
            PROXY_HEIGHT,
        )?;
        let mut ring = FrameRingBuffer::new(DEFAULT_PROXY_RING_FRAMES, DEFAULT_PROXY_RING_MAX_BYTES);
        let got = frames.len() as u32;
        for pf in frames {
            ring.push(pf.frame_index, pf.into_rgb_frame());
        }
        let win = ProxyFrameWindow {
            ring,
            start_frame: cursor,
            end_frame: cursor.saturating_add(got),
            video_path: video_path.to_path_buf(),
            fps: fps.max(1),
        };
        peak_ring_bytes = peak_ring_bytes.max(win.ring.peak_bytes());
        peak_rss_kib = peak_rss_kib.max(read_process_rss_kib());
        hwm_rss_kib = hwm_rss_kib.max(read_process_hwm_kib());
        windows_decoded += 1;
        frames_decoded = frames_decoded.saturating_add(got);
        drop(win);
        if got == 0 {
            break;
        }
        cursor = cursor.saturating_add(count);
    }
    streamer.kill_and_close();

    Ok(PlaybackRssReport {
        video_path: video_path.to_path_buf(),
        proxy_width: PROXY_WIDTH,
        proxy_height: PROXY_HEIGHT,
        ring_frames: DEFAULT_PROXY_RING_FRAMES,
        windows_decoded,
        frames_decoded,
        peak_ring_bytes,
        peak_rss_kib,
        hwm_rss_kib,
        within_100_mib_budget: peak_rss_kib <= MAX_PLAYBACK_RSS_KIB,
    })
}
