//! Deterministic CPU synthetic media generator for VCUE visual stages.
//!
//! Generates real playable BT.709 MP4s and lossless RGB8 PNGs on CPU with O(1) RAM:
//! - 4-view character reference sheets (`front`, `left`, `right`, `back`)
//! - Keyframe preview PNGs
//! - Animated Draft / Standard / Highlight shot MP4s streamed frame-by-frame to `ffmpeg`
//! - Seamless repair bridge MP4s anchored to real base-video overlap frames

use crate::pipeline::find_ffmpeg_bin;
use crate::png_io::write_rgb_png;
use crate::proxy::probe_video_info;
use crate::seam::{RgbFrame, SpliceError};
use crate::synth_render::{
    apply_rgb_luts, build_micro_seed_luts, render_keep_after_interior, render_sheet_view_into,
    render_shot_frame_into, SheetView,
};
use serde::{Deserialize, Serialize};
use std::fs::{self, File};
use std::io::{Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicU64, Ordering};

pub use crate::synth_render::accent_rgb_from_seed;

/// Convenience result alias for splice and synthetic media operations.
pub type SpliceResult<T> = Result<T, SpliceError>;

const SHEET_VIEW_SIZE: u32 = 256;

static TEMP_SEQ: AtomicU64 = AtomicU64::new(0);

/// Visual quality / presentation tier for deterministic CPU synthetic media.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SynthTierStyle {
    Draft,
    Standard,
    Highlight,
}

/// Complete specification for deterministic synthetic shot MP4 rendering.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SynthVisualSpec {
    pub width: u32,
    pub height: u32,
    pub fps: u32,
    pub frames: u32,
    pub seed: u64,
    pub tier_style: SynthTierStyle,
    pub label: String,
    pub accent_rgb: [u8; 3],
}

impl SynthVisualSpec {
    pub fn new(
        width: u32,
        height: u32,
        fps: u32,
        frames: u32,
        seed: u64,
        tier_style: SynthTierStyle,
        label: impl Into<String>,
    ) -> Self {
        Self {
            width,
            height,
            fps,
            frames,
            seed,
            tier_style,
            label: label.into(),
            accent_rgb: accent_rgb_from_seed(seed),
        }
    }

    pub fn with_accent_rgb(mut self, accent_rgb: [u8; 3]) -> Self {
        self.accent_rgb = accent_rgb;
        self
    }
}

/// Output paths of a 4-view character reference sheet.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SynthSheetPaths {
    pub front: PathBuf,
    pub left: PathBuf,
    pub right: PathBuf,
    pub back: PathBuf,
}

/// Synthesize 4 real, visually distinct PNG character sheet views
/// (`{stem}_front.png`, `_left.png`, `_right.png`, `_back.png`, 256x256 RGB8).
pub fn synthesize_four_view_sheet_pngs(
    out_dir: &Path,
    stem: &str,
    seed: u64,
    tier_style: SynthTierStyle,
) -> SpliceResult<SynthSheetPaths> {
    if stem.trim().is_empty() {
        return Err(SpliceError::InvalidRepairRange(
            "four-view sheet stem must not be empty".to_string(),
        ));
    }
    fs::create_dir_all(out_dir).map_err(|source| SpliceError::Io {
        path: out_dir.display().to_string(),
        source,
    })?;

    let paths = SynthSheetPaths {
        front: out_dir.join(format!("{stem}_front.png")),
        left: out_dir.join(format!("{stem}_left.png")),
        right: out_dir.join(format!("{stem}_right.png")),
        back: out_dir.join(format!("{stem}_back.png")),
    };

    let mut frame = RgbFrame::filled(SHEET_VIEW_SIZE, SHEET_VIEW_SIZE, [0, 0, 0]);
    for (view, path) in [
        (SheetView::Front, &paths.front),
        (SheetView::Left, &paths.left),
        (SheetView::Right, &paths.right),
        (SheetView::Back, &paths.back),
    ] {
        render_sheet_view_into(&mut frame, view, seed, tier_style);
        write_rgb_png(path, &frame)?;
    }

    Ok(paths)
}

/// Synthesize a deterministic keyframe PNG at `width x height` matching the shot renderer.
pub fn synthesize_keyframe_png(
    out_png: &Path,
    width: u32,
    height: u32,
    seed: u64,
    tier_style: SynthTierStyle,
) -> SpliceResult<()> {
    if width < 16 || height < 16 {
        return Err(SpliceError::InvalidRepairRange(format!(
            "keyframe dimensions must be >= 16x16, got {width}x{height}"
        )));
    }
    let spec = SynthVisualSpec::new(width, height, 24, 1, seed, tier_style, "");
    let mut frame = RgbFrame::filled(width, height, [0, 0, 0]);
    render_shot_frame_into(&mut frame, &spec, 0);
    write_rgb_png(out_png, &frame)
}

fn spawn_bt709_rawvideo_encoder(
    ffmpeg_bin: &Path,
    out_mp4: &Path,
    width: u32,
    height: u32,
    fps: u32,
    crf: u8,
) -> SpliceResult<std::process::Child> {
    if let Some(parent) = out_mp4.parent() {
        if !parent.as_os_str().is_empty() {
            fs::create_dir_all(parent).map_err(|source| SpliceError::Io {
                path: parent.display().to_string(),
                source,
            })?;
        }
    }
    let size_arg = format!("{width}x{height}");
    let fps_arg = fps.max(1).to_string();
    let crf_arg = crf.to_string();
    let args = [
        "-y",
        "-v",
        "error",
        "-f",
        "rawvideo",
        "-pix_fmt",
        "rgb24",
        "-s",
        &size_arg,
        "-r",
        &fps_arg,
        "-i",
        "pipe:0",
        "-vf",
        "scale=out_color_matrix=bt709:out_range=tv,setparams=color_primaries=bt709:color_trc=bt709:colorspace=bt709",
        "-c:v",
        "libx264",
        "-preset",
        "ultrafast",
        "-threads",
        "1",
        "-crf",
        &crf_arg,
        "-pix_fmt",
        "yuv420p",
        "-colorspace",
        "bt709",
        "-color_primaries",
        "bt709",
        "-color_trc",
        "bt709",
        "-movflags",
        "+faststart",
    ];
    Command::new(ffmpeg_bin)
        .args(args)
        .arg(out_mp4)
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|source| SpliceError::Io {
            path: ffmpeg_bin.display().to_string(),
            source,
        })
}

fn finish_encoder(
    ffmpeg_bin: &Path,
    child: std::process::Child,
    out_mp4: &Path,
    write_err: Option<std::io::Error>,
) -> SpliceResult<()> {
    let output = child.wait_with_output().map_err(|source| SpliceError::Io {
        path: ffmpeg_bin.display().to_string(),
        source,
    })?;
    if !output.status.success() {
        return Err(SpliceError::FfmpegFailed {
            program: ffmpeg_bin.display().to_string(),
            status: output.status.code(),
            stderr: String::from_utf8_lossy(&output.stderr).trim().to_string(),
        });
    }
    if let Some(source) = write_err {
        return Err(SpliceError::Io {
            path: out_mp4.display().to_string(),
            source,
        });
    }
    let meta = fs::metadata(out_mp4).map_err(|source| SpliceError::Io {
        path: out_mp4.display().to_string(),
        source,
    })?;
    if meta.len() == 0 {
        return Err(SpliceError::FfmpegFailed {
            program: ffmpeg_bin.display().to_string(),
            status: Some(0),
            stderr: "synthesized MP4 is 0 bytes".to_string(),
        });
    }
    Ok(())
}

/// Synthesize a playable BT.709 H.264 MP4 shot by streaming one RGB24 frame at a time
/// into external `ffmpeg` (`-threads 1 -preset ultrafast`, constant O(1) RAM).
pub fn synthesize_shot_mp4(out_mp4: &Path, spec: &SynthVisualSpec) -> SpliceResult<()> {
    if spec.width < 16 || spec.height < 16 || spec.width % 2 != 0 || spec.height % 2 != 0 {
        return Err(SpliceError::InvalidRepairRange(format!(
            "shot dimensions must be even and >= 16x16, got {}x{}",
            spec.width, spec.height
        )));
    }
    if spec.fps == 0 || spec.frames == 0 {
        return Err(SpliceError::InvalidRepairRange(format!(
            "shot fps ({}) and frames ({}) must be > 0",
            spec.fps, spec.frames
        )));
    }

    let ffmpeg_bin = find_ffmpeg_bin()?;
    let crf = match spec.tier_style {
        SynthTierStyle::Draft => 23,
        SynthTierStyle::Standard => 18,
        SynthTierStyle::Highlight => 16,
    };
    let mut child =
        spawn_bt709_rawvideo_encoder(&ffmpeg_bin, out_mp4, spec.width, spec.height, spec.fps, crf)?;
    let mut stdin = child.stdin.take().ok_or_else(|| SpliceError::FfmpegFailed {
        program: ffmpeg_bin.display().to_string(),
        status: None,
        stderr: "failed to open ffmpeg stdin pipe".to_string(),
    })?;

    let mut frame = RgbFrame::filled(spec.width, spec.height, [0, 0, 0]);
    let mut write_err = None;
    for idx in 0..spec.frames {
        render_shot_frame_into(&mut frame, spec, idx);
        if let Err(e) = stdin.write_all(&frame.pixels) {
            write_err = Some(e);
            break;
        }
    }
    drop(stdin);
    finish_encoder(&ffmpeg_bin, child, out_mp4, write_err)
}

struct TempFileGuard(PathBuf);

impl Drop for TempFileGuard {
    fn drop(&mut self) {
        let _ = fs::remove_file(&self.0);
    }
}

fn unique_temp_raw_path(tag: &str) -> PathBuf {
    let base = std::env::var_os("TMPDIR")
        .map(PathBuf::from)
        .unwrap_or_else(std::env::temp_dir);
    let pid = std::process::id();
    let seq = TEMP_SEQ.fetch_add(1, Ordering::Relaxed);
    base.join(format!("vcue_synth_{tag}_{pid}_{seq}.rgb24"))
}

fn extract_exact_span_raw_rgb24(
    ffmpeg_bin: &Path,
    base_mp4: &Path,
    start_frame: u32,
    count: u32,
    out_raw: &Path,
) -> SpliceResult<()> {
    let end_frame = start_frame.saturating_add(count);
    let vf = format!(
        "trim=start_frame={start_frame}:end_frame={end_frame},setpts=PTS-STARTPTS,setparams=color_primaries=bt709:color_trc=bt709:colorspace=bt709"
    );
    let output = Command::new(ffmpeg_bin)
        .args(["-y", "-v", "error", "-threads", "1", "-i"])
        .arg(base_mp4)
        .args([
            "-vf",
            &vf,
            "-fps_mode",
            "passthrough",
            "-frames:v",
            &count.to_string(),
            "-f",
            "rawvideo",
            "-pix_fmt",
            "rgb24",
        ])
        .arg(out_raw)
        .output()
        .map_err(|source| SpliceError::Io {
            path: ffmpeg_bin.display().to_string(),
            source,
        })?;
    if !output.status.success() {
        return Err(SpliceError::FfmpegFailed {
            program: ffmpeg_bin.display().to_string(),
            status: output.status.code(),
            stderr: String::from_utf8_lossy(&output.stderr).trim().to_string(),
        });
    }
    Ok(())
}

fn read_raw_frame_at(file: &mut File, frame_idx: u32, buf: &mut [u8]) -> SpliceResult<()> {
    let offset = (frame_idx as u64) * (buf.len() as u64);
    file.seek(SeekFrom::Start(offset))
        .and_then(|_| file.read_exact(buf))
        .map_err(|source| SpliceError::Io {
            path: "raw_span_frame".to_string(),
            source,
        })
}

/// Synthesize a real smooth repair bridge MP4 anchored to `base_mp4`:
/// - Leading `overlap_frames` match `base_mp4[before_frame .. before_frame + overlap_frames)`.
/// - When `after_frame = Some(af)` (`KeepAfter`), trailing overlap at `[span - overlap_frames .. span)`
///   matches `base_mp4[af - overlap_frames .. af)` while interior frames smoothly morph with
///   deterministic per-`seed` and per-`tier_style` variation.
/// - When `after_frame = None` (`RegenerateToCut`), frames after the leading overlap smoothly
///   transition from `base_mp4` into a deterministic procedural continuation.
#[allow(clippy::too_many_arguments)]
pub fn synthesize_repair_bridge_mp4(
    base_mp4: &Path,
    before_frame: u32,
    after_frame: Option<u32>,
    repair_frames: u32,
    overlap_frames: u32,
    seed: u64,
    tier_style: SynthTierStyle,
    out_mp4: &Path,
) -> SpliceResult<()> {
    if !base_mp4.is_file() {
        return Err(SpliceError::Io {
            path: base_mp4.display().to_string(),
            source: std::io::Error::new(std::io::ErrorKind::NotFound, "base_mp4 not found"),
        });
    }
    if overlap_frames == 0 || repair_frames < overlap_frames {
        return Err(SpliceError::InsufficientFrames {
            overlap: overlap_frames as usize,
            tail: repair_frames as usize,
            head: overlap_frames as usize,
        });
    }

    let ffmpeg_bin = find_ffmpeg_bin()?;
    let info = probe_video_info(&ffmpeg_bin, base_mp4)?;
    let width = info.width;
    let height = info.height;
    let fps = info.fps.round().max(1.0) as u32;
    if before_frame.saturating_add(overlap_frames) > info.frame_count {
        return Err(SpliceError::InvalidRepairRange(format!(
            "before_frame ({before_frame}) + overlap_frames ({overlap_frames}) exceeds base frame_count ({})",
            info.frame_count
        )));
    }

    let keep_after_span = if let Some(af) = after_frame {
        if af <= before_frame || af > info.frame_count || af < overlap_frames {
            return Err(SpliceError::InvalidRepairRange(format!(
                "invalid KeepAfter anchor after_frame={af} for before_frame={before_frame}, total={}",
                info.frame_count
            )));
        }
        let span = af - before_frame;
        if span < overlap_frames {
            return Err(SpliceError::InsufficientFrames {
                overlap: overlap_frames as usize,
                tail: span as usize,
                head: overlap_frames as usize,
            });
        }
        Some((af, span))
    } else {
        None
    };

    let frame_bytes = (width as usize) * (height as usize) * 3;
    let luts = build_micro_seed_luts(seed);

    // 1. Decode ONLY entry overlap [before_frame .. before_frame + overlap_frames) sequentially.
    let entry_guard = TempFileGuard(unique_temp_raw_path("entry"));
    extract_exact_span_raw_rgb24(
        &ffmpeg_bin,
        base_mp4,
        before_frame,
        overlap_frames,
        &entry_guard.0,
    )?;
    let entry_len = fs::metadata(&entry_guard.0)
        .map_err(|source| SpliceError::Io {
            path: entry_guard.0.display().to_string(),
            source,
        })?
        .len();
    if entry_len < (overlap_frames as u64) * (frame_bytes as u64) {
        return Err(SpliceError::InsufficientFrames {
            overlap: overlap_frames as usize,
            tail: (entry_len as usize) / frame_bytes.max(1),
            head: overlap_frames as usize,
        });
    }

    // 2. Decode ONLY exit overlap [af - overlap_frames .. af) sequentially (KeepAfter).
    let exit_guard = if let Some((af, _)) = keep_after_span {
        let guard = TempFileGuard(unique_temp_raw_path("exit"));
        extract_exact_span_raw_rgb24(
            &ffmpeg_bin,
            base_mp4,
            af - overlap_frames,
            overlap_frames,
            &guard.0,
        )?;
        let exit_len = fs::metadata(&guard.0)
            .map_err(|source| SpliceError::Io {
                path: guard.0.display().to_string(),
                source,
            })?
            .len();
        if exit_len < (overlap_frames as u64) * (frame_bytes as u64) {
            return Err(SpliceError::InsufficientFrames {
                overlap: overlap_frames as usize,
                tail: (exit_len as usize) / frame_bytes.max(1),
                head: overlap_frames as usize,
            });
        }
        Some(guard)
    } else {
        None
    };

    // 3. Load only 1-2 boundary anchor frames in RAM, then stream-encode with one ffmpeg child.
    let mut entry_file = File::open(&entry_guard.0).map_err(|source| SpliceError::Io {
        path: entry_guard.0.display().to_string(),
        source,
    })?;
    let mut entry_end = vec![0u8; frame_bytes];
    read_raw_frame_at(&mut entry_file, overlap_frames - 1, &mut entry_end)?;
    apply_rgb_luts(&mut entry_end, &luts);

    let mut exit_file = match &exit_guard {
        Some(g) => Some(File::open(&g.0).map_err(|source| SpliceError::Io {
            path: g.0.display().to_string(),
            source,
        })?),
        None => None,
    };
    let exit_start = if let Some(ref mut ef) = exit_file {
        let mut buf = vec![0u8; frame_bytes];
        read_raw_frame_at(ef, 0, &mut buf)?;
        apply_rgb_luts(&mut buf, &luts);
        Some(buf)
    } else {
        None
    };

    let mut child =
        spawn_bt709_rawvideo_encoder(&ffmpeg_bin, out_mp4, width, height, fps, 14)?;
    let mut stdin = child.stdin.take().ok_or_else(|| SpliceError::FfmpegFailed {
        program: ffmpeg_bin.display().to_string(),
        status: None,
        stderr: "failed to open ffmpeg stdin pipe".to_string(),
    })?;

    let mut frame_buf = vec![0u8; frame_bytes];
    let mut proc_frame = if keep_after_span.is_none() {
        Some(RgbFrame::filled(width, height, [0, 0, 0]))
    } else {
        None
    };
    let proc_spec = SynthVisualSpec::new(width, height, fps, repair_frames, seed, tier_style, "");

    let (exit_start_idx, exit_end_idx) = match keep_after_span {
        Some((_, span)) => {
            let end_idx = if repair_frames >= span { span } else { repair_frames };
            (end_idx.saturating_sub(overlap_frames), end_idx)
        }
        None => (repair_frames, repair_frames),
    };

    let mut write_err = None;
    for i in 0..repair_frames {
        if i < overlap_frames {
            read_raw_frame_at(&mut entry_file, i, &mut frame_buf)?;
            apply_rgb_luts(&mut frame_buf, &luts);
        } else if let (Some(ref mut ef), Some(ref ex_start)) = (&mut exit_file, &exit_start) {
            if i < exit_start_idx {
                let interior_len = exit_start_idx - overlap_frames;
                let u = (i - overlap_frames + 1) as f32 / (interior_len + 1) as f32;
                render_keep_after_interior(
                    &mut frame_buf,
                    &entry_end,
                    ex_start,
                    width,
                    height,
                    u,
                    seed,
                    tier_style,
                );
            } else if i < exit_end_idx {
                read_raw_frame_at(ef, i - exit_start_idx, &mut frame_buf)?;
                apply_rgb_luts(&mut frame_buf, &luts);
            } else {
                read_raw_frame_at(ef, overlap_frames - 1, &mut frame_buf)?;
                apply_rgb_luts(&mut frame_buf, &luts);
            }
        } else if let Some(ref mut pf) = proc_frame {
            let rel = i - overlap_frames;
            let r = ((rel + 1) as f32 / 12.0).clamp(0.0, 1.0);
            let s = ((r * r * (3.0 - 2.0 * r)) * 256.0) as u32;
            let inv_s = 256 - s;
            render_shot_frame_into(pf, &proc_spec, before_frame.saturating_add(i));
            for k in 0..frame_bytes {
                frame_buf[k] = ((entry_end[k] as u32 * inv_s + pf.pixels[k] as u32 * s) >> 8) as u8;
            }
        }

        if let Err(e) = stdin.write_all(&frame_buf) {
            write_err = Some(e);
            break;
        }
    }

    drop(stdin);
    finish_encoder(&ffmpeg_bin, child, out_mp4, write_err)
}
