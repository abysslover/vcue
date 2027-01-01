//! Pure-Rust frame-difference `MAE` seam jump/pop detector and silent-span `first+last`
//! bridge planner/stitcher for multi-segment video assembly.

use crate::png_io::read_rgb_png;
use crate::proxy::probe_video_info;
use crate::seam::{RgbFrame, SpliceError};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::fs::{self, File};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicU64, Ordering};
use vcue_grid::snap_up;
use vcue_model::LatentGrid;

pub const DEFAULT_MAE_JUMP_THRESHOLD: f64 = 18.0;
pub const DEFAULT_BRIDGE_FRAMES: u32 = 22;
static TMP_FRAME_SEQ: AtomicU64 = AtomicU64::new(1);

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SeamJumpEvent {
    pub frame_before: usize,
    pub frame_after: usize,
    pub mae: f64,
    pub threshold: f64,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct BoundaryMaeReport {
    pub boundary_index: usize,
    pub seg_a_path: String,
    pub seg_b_path: String,
    pub seg_a_last_frame: u32,
    pub seg_b_first_frame: u32,
    pub mae: f64,
    pub threshold: f64,
    pub is_jump: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BridgeSegmentSpec {
    pub label: String,
    pub video_path: String,
    pub frame_count: u32,
    pub fps: u32,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SilentWindow {
    pub start_frame: u32,
    pub end_frame: u32,
    #[serde(default)]
    pub reason: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SilentBridgeSpan {
    pub boundary_index: usize,
    pub seg_a_label: String,
    pub seg_b_label: String,
    pub seg_a_path: String,
    pub seg_b_path: String,
    pub seg_a_trim_end: u32,
    pub seg_b_trim_start: u32,
    pub anchor_first_frame: u32,
    pub anchor_last_frame: u32,
    pub anchor_first_png: String,
    pub anchor_last_png: String,
    pub requested_bridge_frames: u32,
    pub grid_bridge_frames: u32,
    pub grid: String,
    pub reason: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mae: Option<f64>,
    pub silent_wav_required: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BridgeStitchResult {
    pub out_path: PathBuf,
    pub frame_count: u32,
    pub width: u32,
    pub height: u32,
    pub bridges_applied: Vec<usize>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub silent_wav_path: Option<PathBuf>,
}

/// Computes exact mean absolute RGB pixel difference in `0.0..=255.0`.
pub fn compute_frame_mae(a: &RgbFrame, b: &RgbFrame) -> Result<f64, SpliceError> {
    if a.width != b.width || a.height != b.height {
        return Err(SpliceError::DimensionMismatch {
            w0: a.width,
            h0: a.height,
            w1: b.width,
            h1: b.height,
        });
    }
    if a.pixels.is_empty() {
        return Ok(0.0);
    }
    let sum: u64 = a
        .pixels
        .iter()
        .zip(b.pixels.iter())
        .map(|(&pa, &pb)| pa.abs_diff(pb) as u64)
        .sum();
    Ok(sum as f64 / a.pixels.len() as f64)
}

/// Detects adjacent frame pairs whose RGB MAE exceeds `threshold`.
pub fn detect_seam_mae_jumps(frames: &[RgbFrame], threshold: f64) -> Vec<SeamJumpEvent> {
    let mut jumps = Vec::new();
    for idx in 0..frames.len().saturating_sub(1) {
        if let Ok(mae) = compute_frame_mae(&frames[idx], &frames[idx + 1]) {
            if mae > threshold {
                jumps.push(SeamJumpEvent {
                    frame_before: idx,
                    frame_after: idx + 1,
                    mae,
                    threshold,
                });
            }
        }
    }
    jumps
}

/// Extracts exact 0-based frame `frame_idx` from `video_mp4` to `out_png` via external `ffmpeg`.
pub fn extract_video_frame_to_png(
    ffmpeg_bin: &Path,
    video_mp4: &Path,
    frame_idx: u32,
    out_png: &Path,
) -> Result<(), SpliceError> {
    if let Some(parent) = out_png.parent() {
        fs::create_dir_all(parent).map_err(|source| SpliceError::Io {
            path: parent.display().to_string(),
            source,
        })?;
    }
    let output = Command::new(ffmpeg_bin)
        .args([
            "-v",
            "error",
            "-y",
            "-i",
            &video_mp4.to_string_lossy(),
            "-vf",
            &format!("select=eq(n\\,{frame_idx})"),
            "-frames:v",
            "1",
            &out_png.to_string_lossy(),
        ])
        .output()
        .map_err(|source| SpliceError::Io {
            path: ffmpeg_bin.display().to_string(),
            source,
        })?;
    if !output.status.success() || !out_png.is_file() {
        return Err(SpliceError::FfmpegFailed {
            program: ffmpeg_bin.display().to_string(),
            status: output.status.code(),
            stderr: String::from_utf8_lossy(&output.stderr).to_string(),
        });
    }
    Ok(())
}

/// Extracts the last frame of `seg_a_mp4` and the first frame of `seg_b_mp4` via `ffmpeg`
/// and computes exact RGB `MAE` and jump classification against `threshold`.
pub fn detect_video_boundary_mae(
    ffmpeg_bin: &Path,
    seg_a_mp4: &Path,
    seg_b_mp4: &Path,
    threshold: f64,
) -> Result<BoundaryMaeReport, SpliceError> {
    let info_a = probe_video_info(ffmpeg_bin, seg_a_mp4)?;
    let last_idx = info_a.frame_count.saturating_sub(1);
    let seq = TMP_FRAME_SEQ.fetch_add(1, Ordering::Relaxed);
    let base = std::env::temp_dir().join(format!("vcue_mae_{}_{seq}", std::process::id()));
    let _ = fs::create_dir_all(&base);
    let png_a = base.join("a_last.png");
    let png_b = base.join("b_first.png");

    let res = (|| {
        extract_video_frame_to_png(ffmpeg_bin, seg_a_mp4, last_idx, &png_a)?;
        extract_video_frame_to_png(ffmpeg_bin, seg_b_mp4, 0, &png_b)?;
        let frame_a = read_rgb_png(&png_a)?;
        let frame_b = read_rgb_png(&png_b)?;
        let mae = compute_frame_mae(&frame_a, &frame_b)?;
        Ok(BoundaryMaeReport {
            boundary_index: 0,
            seg_a_path: seg_a_mp4.to_string_lossy().to_string(),
            seg_b_path: seg_b_mp4.to_string_lossy().to_string(),
            seg_a_last_frame: last_idx,
            seg_b_first_frame: 0,
            mae,
            threshold,
            is_jump: mae > threshold,
        })
    })();
    let _ = fs::remove_dir_all(&base);
    res
}

fn grid_label(grid: LatentGrid) -> &'static str {
    match grid {
        LatentGrid::H3 => "h3",
        LatentGrid::Wan => "wan",
    }
}

/// Plans `first+last` bridge jobs for flagged MAE jump boundaries and/or silent windows.
/// Bridge lengths are snapped upward onto the requested `LatentGrid` (`H3`: `5+17k`, `Wan`: `4k+1`).
pub fn plan_silent_first_last_bridges(
    segments: &[BridgeSegmentSpec],
    jump_reports: &[BoundaryMaeReport],
    silent_windows: &[SilentWindow],
    anchor_dir: &str,
    grid: LatentGrid,
    default_bridge_frames: u32,
) -> Vec<SilentBridgeSpan> {
    if segments.len() < 2 {
        return Vec::new();
    }
    let clean_anchor_dir = anchor_dir.trim_end_matches('/');
    let grid_frames = snap_up(default_bridge_frames.max(5), grid);
    let mut spans = Vec::new();
    let mut timeline_cursor = 0u32;

    for idx in 0..segments.len() - 1 {
        let seg_a = &segments[idx];
        let seg_b = &segments[idx + 1];
        timeline_cursor = timeline_cursor.saturating_add(seg_a.frame_count);

        let jump_rep = jump_reports
            .iter()
            .find(|r| r.boundary_index == idx && r.is_jump);
        let silent_hit = silent_windows.iter().find(|w| {
            let b = timeline_cursor;
            w.start_frame <= b.saturating_add(1) && w.end_frame >= b.saturating_sub(1)
        });

        if jump_rep.is_none() && silent_hit.is_none() {
            continue;
        }

        let reason = match (jump_rep, silent_hit) {
            (Some(j), Some(s)) => {
                format!(
                    "mae_jump({:.2}>{:.2}) + silent_window({}..{} {})",
                    j.mae, j.threshold, s.start_frame, s.end_frame, s.reason
                )
                .trim()
                .to_string()
            }
            (Some(j), None) => format!("mae_jump({:.2}>{:.2})", j.mae, j.threshold),
            (None, Some(s)) => {
                format!("silent_window({}..{} {})", s.start_frame, s.end_frame, s.reason)
                    .trim()
                    .to_string()
            }
            (None, None) => unreachable!(),
        };

        spans.push(SilentBridgeSpan {
            boundary_index: idx,
            seg_a_label: seg_a.label.clone(),
            seg_b_label: seg_b.label.clone(),
            seg_a_path: seg_a.video_path.clone(),
            seg_b_path: seg_b.video_path.clone(),
            seg_a_trim_end: seg_a.frame_count.saturating_sub(1).max(1),
            seg_b_trim_start: u32::from(seg_b.frame_count > 1),
            anchor_first_frame: seg_a.frame_count.saturating_sub(1),
            anchor_last_frame: 0,
            anchor_first_png: format!("{clean_anchor_dir}/bridge_{idx:02}_first.png"),
            anchor_last_png: format!("{clean_anchor_dir}/bridge_{idx:02}_last.png"),
            requested_bridge_frames: default_bridge_frames,
            grid_bridge_frames: grid_frames,
            grid: grid_label(grid).to_string(),
            reason,
            mae: jump_rep.map(|j| j.mae),
            silent_wav_required: true,
        });
    }
    spans
}

/// Extracts `anchor_first.png` (tail of seg A) and `anchor_last.png` (head of seg B)
/// for every planned [`SilentBridgeSpan`].
pub fn emit_bridge_anchor_pngs(
    ffmpeg_bin: &Path,
    spans: &[SilentBridgeSpan],
) -> Result<Vec<PathBuf>, SpliceError> {
    let mut created = Vec::with_capacity(spans.len() * 2);
    for span in spans {
        let first_png = PathBuf::from(&span.anchor_first_png);
        let last_png = PathBuf::from(&span.anchor_last_png);
        extract_video_frame_to_png(
            ffmpeg_bin,
            Path::new(&span.seg_a_path),
            span.anchor_first_frame,
            &first_png,
        )?;
        extract_video_frame_to_png(
            ffmpeg_bin,
            Path::new(&span.seg_b_path),
            span.anchor_last_frame,
            &last_png,
        )?;
        created.push(first_png);
        created.push(last_png);
    }
    Ok(created)
}

/// Writes an all-zero stereo 48kHz PCM16 digital-silence WAV covering `total_frames` at `fps`.
pub fn write_silent_pcm16_wav(
    out_wav: &Path,
    total_frames: u32,
    fps: u32,
    sample_rate: u32,
) -> Result<(), SpliceError> {
    let sr = sample_rate.max(8_000);
    let ch = 2u16;
    let secs = (total_frames.max(1) as f64) / (fps.max(1) as f64);
    let sample_frames = (secs * sr as f64).round().max(1.0) as usize;
    let data_bytes = sample_frames * (ch as usize) * 2;
    if let Some(parent) = out_wav.parent() {
        fs::create_dir_all(parent).map_err(|source| SpliceError::Io {
            path: parent.display().to_string(),
            source,
        })?;
    }
    let mut f = File::create(out_wav).map_err(|source| SpliceError::Io {
        path: out_wav.display().to_string(),
        source,
    })?;
    let mut hdr = [0u8; 44];
    hdr[0..4].copy_from_slice(b"RIFF");
    hdr[4..8].copy_from_slice(&(36u32 + data_bytes as u32).to_le_bytes());
    hdr[8..12].copy_from_slice(b"WAVE");
    hdr[12..16].copy_from_slice(b"fmt ");
    hdr[16..20].copy_from_slice(&16u32.to_le_bytes());
    hdr[20..22].copy_from_slice(&1u16.to_le_bytes());
    hdr[22..24].copy_from_slice(&ch.to_le_bytes());
    hdr[24..28].copy_from_slice(&sr.to_le_bytes());
    hdr[28..32].copy_from_slice(&(sr * ch as u32 * 2).to_le_bytes());
    hdr[32..34].copy_from_slice(&(ch * 2).to_le_bytes());
    hdr[34..36].copy_from_slice(&16u16.to_le_bytes());
    hdr[36..40].copy_from_slice(b"data");
    hdr[40..44].copy_from_slice(&(data_bytes as u32).to_le_bytes());
    f.write_all(&hdr).map_err(|source| SpliceError::Io {
        path: out_wav.display().to_string(),
        source,
    })?;
    let zeros = vec![0u8; 8192];
    let mut rem = data_bytes;
    while rem > 0 {
        let chunk = rem.min(zeros.len());
        f.write_all(&zeros[..chunk]).map_err(|source| SpliceError::Io {
            path: out_wav.display().to_string(),
            source,
        })?;
        rem -= chunk;
    }
    Ok(())
}

/// Stitches `[seg_0_trimmed, bridge_0?, seg_1_trimmed, ...]` via `ffmpeg`, optionally padding
/// and muxing a silent stereo 48kHz WAV track.
pub fn stitch_segments_with_bridges(
    ffmpeg_bin: &Path,
    segments: &[BridgeSegmentSpec],
    bridges: &[(usize, PathBuf)],
    out_mp4: &Path,
    silent_wav_out: Option<&Path>,
) -> Result<BridgeStitchResult, SpliceError> {
    if segments.is_empty() {
        return Err(SpliceError::InvalidRepairRange(
            "stitch_segments_with_bridges requires at least one segment".to_string(),
        ));
    }
    let bridge_map: BTreeMap<usize, &PathBuf> = bridges.iter().map(|(i, p)| (*i, p)).collect();
    let fps = segments[0].fps.max(1);
    let mut input_paths: Vec<PathBuf> = Vec::new();
    let mut filter_parts: Vec<String> = Vec::new();
    let mut concat_labels: Vec<String> = Vec::new();
    let mut total_frames = 0u32;
    let mut bridges_applied = Vec::new();

    for (idx, seg) in segments.iter().enumerate() {
        let trim_start = if idx > 0 && bridge_map.contains_key(&(idx - 1)) && seg.frame_count > 1 {
            1
        } else {
            0
        };
        let trim_end = if bridge_map.contains_key(&idx) && seg.frame_count > 1 {
            seg.frame_count - 1
        } else {
            seg.frame_count
        };
        let in_idx = input_paths.len();
        input_paths.push(PathBuf::from(&seg.video_path));
        filter_parts.push(format!(
            "[{in_idx}:v]trim=start_frame={trim_start}:end_frame={trim_end},setpts=N/{fps}/TB[v{in_idx}]"
        ));
        concat_labels.push(format!("[v{in_idx}]"));
        total_frames = total_frames.saturating_add(trim_end.saturating_sub(trim_start));

        if let Some(b_path) = bridge_map.get(&idx) {
            let b_info = probe_video_info(ffmpeg_bin, b_path)?;
            let b_idx = input_paths.len();
            input_paths.push((*b_path).clone());
            filter_parts.push(format!(
                "[{b_idx}:v]setpts=N/{fps}/TB[v{b_idx}]"
            ));
            concat_labels.push(format!("[v{b_idx}]"));
            total_frames = total_frames.saturating_add(b_info.frame_count);
            bridges_applied.push(idx);
        }
    }

    let silent_wav_written = if let Some(wav_path) = silent_wav_out {
        write_silent_pcm16_wav(wav_path, total_frames, fps, 48_000)?;
        Some(wav_path.to_path_buf())
    } else {
        None
    };

    if let Some(parent) = out_mp4.parent() {
        fs::create_dir_all(parent).map_err(|source| SpliceError::Io {
            path: parent.display().to_string(),
            source,
        })?;
    }
    let filter_complex = format!(
        "{};{}concat=n={}:v=1[v]",
        filter_parts.join(";"),
        concat_labels.join(""),
        concat_labels.len()
    );

    let mut cmd = Command::new(ffmpeg_bin);
    cmd.args(["-v", "error", "-y"]);
    for p in &input_paths {
        cmd.arg("-i").arg(p);
    }
    if let Some(ref wav_path) = silent_wav_written {
        let a_idx = input_paths.len();
        cmd.arg("-i").arg(wav_path);
        cmd.args([
            "-filter_complex",
            &filter_complex,
            "-map",
            "[v]",
            "-map",
            &format!("{a_idx}:a"),
            "-c:a",
            "aac",
            "-shortest",
        ]);
    } else {
        cmd.args(["-filter_complex", &filter_complex, "-map", "[v]"]);
    }
    let out = cmd
        .args([
            "-r",
            &fps.to_string(),
            "-c:v",
            "libx264",
            "-crf",
            "12",
            "-pix_fmt",
            "yuv420p",
            &out_mp4.to_string_lossy(),
        ])
        .output()
        .map_err(|source| SpliceError::Io {
            path: ffmpeg_bin.display().to_string(),
            source,
        })?;
    if !out.status.success() || !out_mp4.is_file() {
        return Err(SpliceError::FfmpegFailed {
            program: ffmpeg_bin.display().to_string(),
            status: out.status.code(),
            stderr: String::from_utf8_lossy(&out.stderr).to_string(),
        });
    }
    let probed = probe_video_info(ffmpeg_bin, out_mp4)?;
    Ok(BridgeStitchResult {
        out_path: out_mp4.to_path_buf(),
        frame_count: probed.frame_count,
        width: probed.width,
        height: probed.height,
        bridges_applied,
        silent_wav_path: silent_wav_written,
    })
}
