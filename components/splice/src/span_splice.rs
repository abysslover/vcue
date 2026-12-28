//! Repair-span-only PNG ledger extractor and 2-branch full-shot candidate splicer.
//!
//! v0.0.4 contract:
//! - PNG ledger frames are extracted ONLY for the repair span and entry/exit overlap zones
//!   (never dumping an entire shot to PNG).
//! - Repair candidates are assembled as complete full-shot BT.709 MP4s so GUI compare/adopt/undo
//!   only switches `selected_take_id`.

use crate::ffmpeg_pipe::{check_cancelled, run_command_cancellable};
use crate::pipeline::read_process_rss_kib;
use crate::png_io::{list_ledger_pngs, read_rgb_png, write_rgb_png};
use crate::proxy::probe_video_info_cancellable;
use crate::seam::{
    apply_rgb_gain_bias, blend_seam_frame, ColorGainBias, RgbFrame, SeamOverlapAccumulator,
    SeamVerification, SpliceError, MAX_OVERLAP_FRAMES, MIN_OVERLAP_FRAMES, MIN_SEAM_PSNR_DB,
};
use serde::{Deserialize, Serialize};
use std::fs::{self, File};
use std::io::{Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::AtomicBool;

/// Repair splice topology branch:
/// - `KeepAfter`: repairs `[before_frame .. after_frame)` and keeps untouched suffix `[after_frame .. total_shot_frames)`.
/// - `RegenerateToCut`: repairs `[before_frame .. total_shot_frames)` to the end of the shot with entry seam only.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "mode", rename_all = "snake_case")]
pub enum SpliceBranch {
    KeepAfter { after_frame: u32 },
    RegenerateToCut,
}

/// Request to build an already-spliced full-shot repair candidate MP4 using a repair-span-only PNG ledger.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SpanSpliceRequest {
    pub base_video: PathBuf,
    pub bridge_video: PathBuf,
    pub work_dir: PathBuf,
    pub out_video: PathBuf,
    pub fps: u32,
    pub total_shot_frames: u32,
    pub before_frame: u32,
    pub branch: SpliceBranch,
    pub overlap_frames: usize,
    /// When `true`, builds and returns the candidate MP4 even if seam verification fails,
    /// allowing GUI side-by-side comparison with an honest FAIL badge.
    pub allow_failed_seam_for_comparison: bool,
}

/// Verified result of [`splice_repair_candidate_mp4`].
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SpanSpliceResult {
    pub out_video: PathBuf,
    pub out_frame_count: u32,
    pub entry_seam: SeamVerification,
    pub exit_seam: Option<SeamVerification>,
    pub ledger_png_count: usize,
    pub rss_kib: u64,
}

fn run_ffmpeg(
    ffmpeg_bin: &Path,
    args: &[String],
    cancel: Option<&AtomicBool>,
) -> Result<(), SpliceError> {
    let mut cmd = Command::new(ffmpeg_bin);
    cmd.args(args);
    let output = run_command_cancellable(&mut cmd, cancel)?;
    if !output.status.success() {
        return Err(SpliceError::FfmpegFailed {
            program: ffmpeg_bin.display().to_string(),
            status: output.status.code(),
            stderr: String::from_utf8_lossy(&output.stderr).trim().to_string(),
        });
    }
    Ok(())
}

fn reset_dir(dir: &Path) -> Result<(), SpliceError> {
    if dir.exists() {
        let _ = fs::remove_dir_all(dir);
    }
    fs::create_dir_all(dir).map_err(|source| SpliceError::Io {
        path: dir.display().to_string(),
        source,
    })
}

struct TempFileGuard(PathBuf);

impl Drop for TempFileGuard {
    fn drop(&mut self) {
        let _ = fs::remove_file(&self.0);
    }
}

/// Extract ONLY frames `[start_frame .. start_frame + count)` from `input_video` as packed
/// BT.709 RGB24 raw video into a transient file via external `ffmpeg`, returning frame count.
fn extract_exact_frame_range_raw_rgb24(
    ffmpeg_bin: &Path,
    input_video: &Path,
    out_raw: &Path,
    start_frame: u32,
    count: u32,
    frame_bytes: usize,
    cancel: Option<&AtomicBool>,
) -> Result<usize, SpliceError> {
    check_cancelled(cancel)?;
    let end_frame = start_frame.saturating_add(count);
    let args = vec![
        "-y".to_string(),
        "-v".to_string(),
        "error".to_string(),
        "-threads".to_string(),
        "1".to_string(),
        "-i".to_string(),
        input_video.to_string_lossy().into_owned(),
        "-vf".to_string(),
        format!(
            "trim=start_frame={start_frame}:end_frame={end_frame},setpts=PTS-STARTPTS,setparams=color_primaries=bt709:color_trc=bt709:colorspace=bt709"
        ),
        "-fps_mode".to_string(),
        "passthrough".to_string(),
        "-frames:v".to_string(),
        count.to_string(),
        "-f".to_string(),
        "rawvideo".to_string(),
        "-pix_fmt".to_string(),
        "rgb24".to_string(),
        out_raw.to_string_lossy().into_owned(),
    ];
    run_ffmpeg(ffmpeg_bin, &args, cancel)?;
    let len = fs::metadata(out_raw)
        .map_err(|source| SpliceError::Io {
            path: out_raw.display().to_string(),
            source,
        })?
        .len() as usize;
    Ok(if frame_bytes == 0 { 0 } else { len / frame_bytes })
}

struct RawRgb24Reader {
    file: File,
    path: String,
    width: u32,
    height: u32,
    frame_bytes: usize,
}

impl RawRgb24Reader {
    fn open(path: &Path, width: u32, height: u32) -> Result<Self, SpliceError> {
        let file = File::open(path).map_err(|source| SpliceError::Io {
            path: path.display().to_string(),
            source,
        })?;
        Ok(Self {
            file,
            path: path.display().to_string(),
            width,
            height,
            frame_bytes: (width as usize) * (height as usize) * 3,
        })
    }

    fn read_frame(&mut self, idx: u32) -> Result<RgbFrame, SpliceError> {
        let mut pixels = vec![0u8; self.frame_bytes];
        let offset = (idx as u64) * (self.frame_bytes as u64);
        self.file
            .seek(SeekFrom::Start(offset))
            .and_then(|_| self.file.read_exact(&mut pixels))
            .map_err(|source| SpliceError::Io {
                path: self.path.clone(),
                source,
            })?;
        Ok(RgbFrame {
            width: self.width,
            height: self.height,
            pixels,
        })
    }
}

fn lerp_gain_bias(a: ColorGainBias, b: ColorGainBias, t: f32) -> ColorGainBias {
    let t = t.clamp(0.0, 1.0);
    ColorGainBias {
        gain: [
            a.gain[0] * (1.0 - t) + b.gain[0] * t,
            a.gain[1] * (1.0 - t) + b.gain[1] * t,
            a.gain[2] * (1.0 - t) + b.gain[2] * t,
        ],
        bias: [
            a.bias[0] * (1.0 - t) + b.bias[0] * t,
            a.bias[1] * (1.0 - t) + b.bias[1] * t,
            a.bias[2] * (1.0 - t) + b.bias[2] * t,
        ],
    }
}

fn check_seam_gate(
    seam_name: &str,
    ver: &SeamVerification,
    allow_failed: bool,
) -> Result<(), SpliceError> {
    if !ver.passed && !allow_failed {
        return Err(SpliceError::SeamVerificationFailed {
            seam: seam_name.to_string(),
            psnr_db: ver.min_overlap_psnr_db,
            min_required_db: MIN_SEAM_PSNR_DB,
            motion_divergence: ver.max_motion_divergence,
            luma_drift: ver.max_luma_drift,
        });
    }
    Ok(())
}

fn blend_entry_overlap(
    base_entry: &mut RawRgb24Reader,
    bridge: &mut RawRgb24Reader,
    ledger_dir: &Path,
    overlap: usize,
    allow_failed: bool,
    cancel: Option<&AtomicBool>,
) -> Result<SeamVerification, SpliceError> {
    check_cancelled(cancel)?;
    // 1. Verify full entry overlap across all `overlap` frames first (O(2-frame) RAM).
    let ver = {
        let b0 = base_entry.read_frame(0)?;
        let br0 = bridge.read_frame(0)?;
        let mut acc = SeamOverlapAccumulator::new(&b0, &br0, overlap)?;
        drop(b0);
        drop(br0);
        for i in 1..overlap {
            check_cancelled(cancel)?;
            let bf = base_entry.read_frame(i as u32)?;
            let brf = bridge.read_frame(i as u32)?;
            acc.push_frame(&bf, &brf)?;
        }
        acc.finish()
    };
    check_seam_gate("entry", &ver, allow_failed)?;

    // 2. Write blended entry overlap PNGs into the repair-span ledger.
    let gb = ver.gain_bias;
    for i in 0..overlap {
        check_cancelled(cancel)?;
        let bf = base_entry.read_frame(i as u32)?;
        let brf = bridge.read_frame(i as u32)?;
        let blended = blend_seam_frame(&bf, &brf, &gb, i, overlap)?;
        write_rgb_png(&ledger_dir.join(format!("frame_{i:06}.png")), &blended)?;
    }
    Ok(ver)
}

#[allow(clippy::too_many_arguments)]
fn verify_and_blend_exit_overlap(
    base_exit: &mut RawRgb24Reader,
    bridge: &mut RawRgb24Reader,
    ledger_dir: &Path,
    span_len: usize,
    overlap: usize,
    entry_gb: ColorGainBias,
    allow_failed: bool,
    cancel: Option<&AtomicBool>,
) -> Result<SeamVerification, SpliceError> {
    check_cancelled(cancel)?;
    // 1. Verify full exit overlap anchored at the final span frame (`span_len - 1`).
    let exit_ver = {
        let base_end = base_exit.read_frame((overlap - 1) as u32)?;
        let br_end = bridge.read_frame((span_len - 1) as u32)?;
        let mut acc = SeamOverlapAccumulator::new(&base_end, &br_end, overlap)?;
        drop(base_end);
        drop(br_end);
        for rev_i in 1..overlap {
            check_cancelled(cancel)?;
            let base_idx = (overlap - 1 - rev_i) as u32;
            let br_idx = (span_len - 1 - rev_i) as u32;
            let bf = base_exit.read_frame(base_idx)?;
            let brf = bridge.read_frame(br_idx)?;
            acc.push_frame(&bf, &brf)?;
        }
        acc.finish()
    };
    check_seam_gate("exit", &exit_ver, allow_failed)?;

    // 2. Color-match interior bridge frames between entry and exit overlaps.
    let exit_start = span_len.saturating_sub(overlap);
    if exit_start > overlap {
        let mid_count = exit_start - overlap;
        for m in 0..mid_count {
            check_cancelled(cancel)?;
            let rel = overlap + m;
            let t = (m as f32 + 0.5) / (mid_count as f32);
            let gb = lerp_gain_bias(entry_gb, exit_ver.gain_bias, t);
            let br = bridge.read_frame(rel as u32)?;
            let matched = apply_rgb_gain_bias(&br, &gb);
            write_rgb_png(&ledger_dir.join(format!("frame_{rel:06}.png")), &matched)?;
        }
    }

    // 3. Blend exit overlap fading smoothly from color-matched bridge back into base_exit.
    for rev_i in 0..overlap {
        check_cancelled(cancel)?;
        let rel = span_len - 1 - rev_i;
        let base_f = base_exit.read_frame((overlap - 1 - rev_i) as u32)?;
        let (src_bridge, gb) = if rel < overlap {
            // Short span where entry and exit overlaps intersect: fade existing entry blend.
            let existing = read_rgb_png(&ledger_dir.join(format!("frame_{rel:06}.png")))?;
            (existing, ColorGainBias::identity())
        } else {
            (bridge.read_frame(rel as u32)?, exit_ver.gain_bias)
        };
        let blended = blend_seam_frame(&base_f, &src_bridge, &gb, rev_i, overlap)?;
        write_rgb_png(&ledger_dir.join(format!("frame_{rel:06}.png")), &blended)?;
    }

    Ok(exit_ver)
}

#[allow(clippy::too_many_arguments)]
fn assemble_spliced_full_shot_mp4(
    ffmpeg_bin: &Path,
    base_video: &Path,
    ledger_dir: &Path,
    out_video: &Path,
    fps: u32,
    base_in_frame: u32,
    before_frame: u32,
    span_len: u32,
    suffix_range: Option<(u32, u32)>,
    expected_total_frames: u32,
    cancel: Option<&AtomicBool>,
) -> Result<(), SpliceError> {
    check_cancelled(cancel)?;
    if let Some(parent) = out_video.parent() {
        if !parent.as_os_str().is_empty() {
            fs::create_dir_all(parent).map_err(|source| SpliceError::Io {
                path: parent.display().to_string(),
                source,
            })?;
        }
    }

    let rate = fps.max(1);
    let has_prefix = before_frame > 0;
    let pre_start = base_in_frame;
    let pre_end = base_in_frame.saturating_add(before_frame);
    let suffix = suffix_range
        .filter(|(s, e)| e > s)
        .map(|(s, e)| (base_in_frame.saturating_add(s), base_in_frame.saturating_add(e)));
    let has_suffix = suffix.is_some();
    let norm = format!(
        "setpts=N/({rate}*TB),setsar=1,format=yuv420p,setparams=color_primaries=bt709:color_trc=bt709:colorspace=bt709"
    );

    let filter_complex = match (has_prefix, suffix) {
        (true, Some((suf_s, suf_e))) => format!(
            "[0:v]trim=start_frame={pre_start}:end_frame={pre_end},{norm}[pre];\
             [1:v]trim=start_frame=0:end_frame={span_len},{norm}[mid];\
             [2:v]trim=start_frame={suf_s}:end_frame={suf_e},{norm}[post];\
             [pre][mid][post]concat=n=3:v=1:a=0[vout]"
        ),
        (true, None) => format!(
            "[0:v]trim=start_frame={pre_start}:end_frame={pre_end},{norm}[pre];\
             [1:v]trim=start_frame=0:end_frame={span_len},{norm}[mid];\
             [pre][mid]concat=n=2:v=1:a=0[vout]"
        ),
        (false, Some((suf_s, suf_e))) => format!(
            "[1:v]trim=start_frame=0:end_frame={span_len},{norm}[mid];\
             [0:v]trim=start_frame={suf_s}:end_frame={suf_e},{norm}[post];\
             [mid][post]concat=n=2:v=1:a=0[vout]"
        ),
        (false, None) => format!(
            "[1:v]trim=start_frame=0:end_frame={span_len},{norm}[vout]"
        ),
    };

    let ledger_pattern = ledger_dir.join("frame_%06d.png");
    let mut args = vec![
        "-y".to_string(),
        "-v".to_string(),
        "error".to_string(),
        "-threads".to_string(),
        "1".to_string(),
        "-i".to_string(),
        base_video.to_string_lossy().into_owned(),
        "-threads".to_string(),
        "1".to_string(),
        "-framerate".to_string(),
        rate.to_string(),
        "-start_number".to_string(),
        "0".to_string(),
        "-i".to_string(),
        ledger_pattern.to_string_lossy().into_owned(),
    ];
    if has_prefix && has_suffix {
        args.extend([
            "-threads".to_string(),
            "1".to_string(),
            "-i".to_string(),
            base_video.to_string_lossy().into_owned(),
        ]);
    }
    args.extend([
        "-filter_complex".to_string(),
        filter_complex,
        "-map".to_string(),
        "[vout]".to_string(),
        "-map".to_string(),
        "0:a?".to_string(),
        "-c:v".to_string(),
        "libx264".to_string(),
        "-threads".to_string(),
        "1".to_string(),
        "-preset".to_string(),
        "ultrafast".to_string(),
        "-crf".to_string(),
        "18".to_string(),
        "-pix_fmt".to_string(),
        "yuv420p".to_string(),
        "-r".to_string(),
        rate.to_string(),
        "-fps_mode".to_string(),
        "cfr".to_string(),
        "-frames:v".to_string(),
        expected_total_frames.to_string(),
        "-color_primaries".to_string(),
        "bt709".to_string(),
        "-color_trc".to_string(),
        "bt709".to_string(),
        "-colorspace".to_string(),
        "bt709".to_string(),
        "-c:a".to_string(),
        "copy".to_string(),
        "-movflags".to_string(),
        "+faststart".to_string(),
    ]);
    if !has_suffix {
        args.push("-shortest".to_string());
    }
    args.push(out_video.to_string_lossy().into_owned());

    let res = run_ffmpeg(ffmpeg_bin, &args, cancel);
    if matches!(res, Err(SpliceError::Cancelled)) {
        let _ = fs::remove_file(out_video);
    }
    res
}

/// Build an already-spliced full-shot repair candidate MP4 using a repair-span-only PNG ledger:
/// 1. Extracts PNGs from `base_video` ONLY for `[before_frame .. before_frame + overlap)` and,
///    for `KeepAfter { after_frame }`, `[after_frame - overlap .. after_frame)`.
/// 2. Extracts PNGs from `bridge_video` for the repair span (trimming any excess grid frames).
/// 3. Runs full-overlap seam verification & blending on entry seam (and exit seam for `KeepAfter`).
/// 4. Assembles the full-shot BT.709 MP4 via external `ffmpeg` concat of untouched prefix +
///    spliced repair span + optional untouched suffix, preserving exact frame count.
pub fn splice_repair_candidate_mp4(
    ffmpeg_bin: &Path,
    req: &SpanSpliceRequest,
) -> Result<SpanSpliceResult, SpliceError> {
    splice_repair_candidate_mp4_with_options(ffmpeg_bin, req, 0, None)
}

/// Cancellable variant of [`splice_repair_candidate_mp4`], aborting immediately and killing any
/// running `ffmpeg` child process when `cancel` is signalled.
pub fn splice_repair_candidate_mp4_cancellable(
    ffmpeg_bin: &Path,
    req: &SpanSpliceRequest,
    cancel: Option<&AtomicBool>,
) -> Result<SpanSpliceResult, SpliceError> {
    splice_repair_candidate_mp4_with_options(ffmpeg_bin, req, 0, cancel)
}

/// Full-featured variant of [`splice_repair_candidate_mp4`] supporting both a non-zero
/// `base_in_frame` offset on `req.base_video` and real child-process cancellation via `cancel`.
pub fn splice_repair_candidate_mp4_with_options(
    ffmpeg_bin: &Path,
    req: &SpanSpliceRequest,
    base_in_frame: u32,
    cancel: Option<&AtomicBool>,
) -> Result<SpanSpliceResult, SpliceError> {
    check_cancelled(cancel)?;
    if !(MIN_OVERLAP_FRAMES..=MAX_OVERLAP_FRAMES).contains(&req.overlap_frames) {
        return Err(SpliceError::InvalidOverlap(req.overlap_frames));
    }
    if !req.base_video.is_file() {
        return Err(SpliceError::Io {
            path: req.base_video.display().to_string(),
            source: std::io::Error::new(std::io::ErrorKind::NotFound, "base_video not found"),
        });
    }
    if !req.bridge_video.is_file() {
        return Err(SpliceError::Io {
            path: req.bridge_video.display().to_string(),
            source: std::io::Error::new(std::io::ErrorKind::NotFound, "bridge_video not found"),
        });
    }
    if req.total_shot_frames == 0 {
        return Err(SpliceError::InvalidRepairRange(
            "total_shot_frames must be > 0".to_string(),
        ));
    }

    let overlap = req.overlap_frames;
    let overlap_u32 = overlap as u32;
    let fps = req.fps.max(1);

    let (requested_span_len, suffix_range, is_keep_after) = match req.branch {
        SpliceBranch::KeepAfter { after_frame } => {
            if req.before_frame >= after_frame || after_frame > req.total_shot_frames {
                return Err(SpliceError::InvalidRepairRange(format!(
                    "KeepAfter requires before_frame ({}) < after_frame ({}) <= total_shot_frames ({})",
                    req.before_frame, after_frame, req.total_shot_frames
                )));
            }
            let span_len = after_frame - req.before_frame;
            if span_len < overlap_u32 {
                return Err(SpliceError::InsufficientFrames {
                    overlap,
                    tail: span_len as usize,
                    head: span_len as usize,
                });
            }
            let suffix = if after_frame < req.total_shot_frames {
                Some((after_frame, req.total_shot_frames))
            } else {
                None
            };
            (span_len, suffix, true)
        }
        SpliceBranch::RegenerateToCut => {
            if req.before_frame >= req.total_shot_frames {
                return Err(SpliceError::InvalidRepairRange(format!(
                    "RegenerateToCut requires before_frame ({}) < total_shot_frames ({})",
                    req.before_frame, req.total_shot_frames
                )));
            }
            let max_span = req.total_shot_frames - req.before_frame;
            if max_span < overlap_u32 {
                return Err(SpliceError::InsufficientFrames {
                    overlap,
                    tail: max_span as usize,
                    head: max_span as usize,
                });
            }
            (max_span, None, false)
        }
    };

    let base_info = probe_video_info_cancellable(ffmpeg_bin, &req.base_video, cancel)?;
    let bridge_info = probe_video_info_cancellable(ffmpeg_bin, &req.bridge_video, cancel)?;
    check_cancelled(cancel)?;
    if base_info.width != bridge_info.width || base_info.height != bridge_info.height {
        return Err(SpliceError::DimensionMismatch {
            w0: base_info.width,
            h0: base_info.height,
            w1: bridge_info.width,
            h1: bridge_info.height,
        });
    }
    let width = base_info.width;
    let height = base_info.height;
    let frame_bytes = (width as usize) * (height as usize) * 3;

    let ledger_dir = req.work_dir.join("repair_ledger");
    reset_dir(&ledger_dir)?;
    let base_entry_raw = TempFileGuard(ledger_dir.join("_base_entry.rgb24"));
    let base_exit_raw = TempFileGuard(ledger_dir.join("_base_exit.rgb24"));
    let bridge_raw = TempFileGuard(ledger_dir.join("_bridge_raw.rgb24"));

    // 1. Extract ONLY base entry overlap [base_in_frame + before_frame .. + overlap)
    let entry_count = extract_exact_frame_range_raw_rgb24(
        ffmpeg_bin,
        &req.base_video,
        &base_entry_raw.0,
        base_in_frame.saturating_add(req.before_frame),
        overlap_u32,
        frame_bytes,
        cancel,
    )?;
    if entry_count < overlap {
        return Err(SpliceError::InsufficientFrames {
            overlap,
            tail: entry_count,
            head: overlap,
        });
    }

    // 2. Extract bridge span (trims any excess latent grid frames cleanly to requested_span_len)
    let bridge_count = extract_exact_frame_range_raw_rgb24(
        ffmpeg_bin,
        &req.bridge_video,
        &bridge_raw.0,
        0,
        requested_span_len,
        frame_bytes,
        cancel,
    )?;
    let actual_span_len = bridge_count as u32;
    if is_keep_after && actual_span_len < requested_span_len {
        return Err(SpliceError::InsufficientFrames {
            overlap: requested_span_len as usize,
            tail: req.total_shot_frames as usize,
            head: bridge_count,
        });
    }
    if actual_span_len < overlap_u32 {
        return Err(SpliceError::InsufficientFrames {
            overlap,
            tail: requested_span_len as usize,
            head: bridge_count,
        });
    }

    check_cancelled(cancel)?;
    let mut base_entry_reader = RawRgb24Reader::open(&base_entry_raw.0, width, height)?;
    let mut bridge_reader = RawRgb24Reader::open(&bridge_raw.0, width, height)?;

    // 3. Entry seam verification + fade (checks gate before writing any ledger PNGs)
    let entry_seam = blend_entry_overlap(
        &mut base_entry_reader,
        &mut bridge_reader,
        &ledger_dir,
        overlap,
        req.allow_failed_seam_for_comparison,
        cancel,
    )?;
    drop(base_entry_reader);
    drop(base_entry_raw);

    // 4. Branch completion: KeepAfter (middle + exit seam) vs RegenerateToCut (color-matched tail)
    let exit_seam = if let SpliceBranch::KeepAfter { after_frame } = req.branch {
        let exit_start = base_in_frame.saturating_add(after_frame - overlap_u32);
        let exit_count = extract_exact_frame_range_raw_rgb24(
            ffmpeg_bin,
            &req.base_video,
            &base_exit_raw.0,
            exit_start,
            overlap_u32,
            frame_bytes,
            cancel,
        )?;
        if exit_count < overlap {
            return Err(SpliceError::InsufficientFrames {
                overlap,
                tail: exit_count,
                head: overlap,
            });
        }
        let mut base_exit_reader = RawRgb24Reader::open(&base_exit_raw.0, width, height)?;
        let exit_ver = verify_and_blend_exit_overlap(
            &mut base_exit_reader,
            &mut bridge_reader,
            &ledger_dir,
            actual_span_len as usize,
            overlap,
            entry_seam.gain_bias,
            req.allow_failed_seam_for_comparison,
            cancel,
        )?;
        Some(exit_ver)
    } else {
        for rel in overlap..(actual_span_len as usize) {
            check_cancelled(cancel)?;
            let br = bridge_reader.read_frame(rel as u32)?;
            let matched = apply_rgb_gain_bias(&br, &entry_seam.gain_bias);
            write_rgb_png(&ledger_dir.join(format!("frame_{rel:06}.png")), &matched)?;
        }
        None
    };

    // Release transient scratch files so repair_ledger holds ONLY the spliced span PNGs.
    drop(bridge_reader);
    drop(base_exit_raw);
    drop(bridge_raw);

    check_cancelled(cancel)?;
    let ledger_png_count = list_ledger_pngs(&ledger_dir)?.len();
    let expected_total_frames = match suffix_range {
        Some((suf_s, suf_e)) => req.before_frame + actual_span_len + (suf_e - suf_s),
        None => req.before_frame + actual_span_len,
    };

    // 5. Frame-accurate external ffmpeg concat of prefix + repaired span + optional suffix
    assemble_spliced_full_shot_mp4(
        ffmpeg_bin,
        &req.base_video,
        &ledger_dir,
        &req.out_video,
        fps,
        base_in_frame,
        req.before_frame,
        actual_span_len,
        suffix_range,
        expected_total_frames,
        cancel,
    )?;

    let probed = probe_video_info_cancellable(ffmpeg_bin, &req.out_video, cancel)?;
    if is_keep_after && probed.frame_count != req.total_shot_frames {
        return Err(SpliceError::FfmpegFailed {
            program: ffmpeg_bin.display().to_string(),
            status: Some(0),
            stderr: format!(
                "KeepAfter frame count mismatch: expected {}, got {}",
                req.total_shot_frames, probed.frame_count
            ),
        });
    }

    Ok(SpanSpliceResult {
        out_video: req.out_video.clone(),
        out_frame_count: probed.frame_count,
        entry_seam,
        exit_seam,
        ledger_png_count,
        rss_kib: read_process_rss_kib(),
    })
}
