use crate::ffmpeg_pipe::{
    build_assemble_bt709_ledger_cmd, build_extract_bt709_png_ledger_cmd,
};
use crate::laplacian::{composite_roi_multiband, feathered_mask_from_roi_box, RoiMask};
pub use crate::png_io::{list_ledger_pngs, read_rgb_png, write_rgb_png};
use crate::repair::OneTakeRepairPlan;
use crate::ring_buffer::{
    resolve_ledger_frame_path, FrameRingBuffer, DEFAULT_RING_MAX_BYTES,
};
use crate::seam::{
    apply_rgb_gain_bias, blend_seam_frame, seam_fade_sequence, ColorGainBias, RgbFrame,
    SeamOverlapAccumulator, SpliceError, MAX_OVERLAP_FRAMES, MIN_OVERLAP_FRAMES, MIN_SEAM_PSNR_DB,
};
use serde::{Deserialize, Serialize};
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

const BATCH_SEAM_MAX_BYTES: usize = 12 * 1024 * 1024;

/// Locate an external `ffmpeg` binary cleanly (never running codecs inside Rust):
/// 1. `VCUE_FFMPEG` environment variable
/// 2. `$HOME/bin/ffmpeg`
/// 3. `ffmpeg` on `PATH`
pub fn find_ffmpeg_bin() -> Result<PathBuf, SpliceError> {
    if let Some(env_bin) = std::env::var_os("VCUE_FFMPEG") {
        let candidate = PathBuf::from(env_bin);
        if candidate.is_file() {
            return Ok(candidate);
        }
    }
    if let Some(home_dir) = std::env::var_os("HOME") {
        let candidate = PathBuf::from(home_dir).join("bin").join("ffmpeg");
        if candidate.is_file() {
            return Ok(candidate);
        }
    }
    if let Some(path_var) = std::env::var_os("PATH") {
        for dir in std::env::split_paths(&path_var) {
            let candidate = dir.join("ffmpeg");
            if candidate.is_file() {
                return Ok(candidate);
            }
        }
    }
    Err(SpliceError::FfmpegNotFound(
        "checked VCUE_FFMPEG, $HOME/bin/ffmpeg, and PATH".to_string(),
    ))
}

/// Read current process resident set size (`VmRSS`) in KiB from `/proc/self/status`.
pub fn read_process_rss_kib() -> u64 {
    let Ok(text) = fs::read_to_string("/proc/self/status") else {
        return 0;
    };
    for line in text.lines() {
        if let Some(rest) = line.strip_prefix("VmRSS:") {
            if let Some(tok) = rest.split_whitespace().next() {
                if let Ok(v) = tok.parse::<u64>() {
                    return v;
                }
            }
        }
    }
    0
}

fn run_ffmpeg_args(ffmpeg_bin: &Path, args: &[String]) -> Result<(), SpliceError> {
    let output = Command::new(ffmpeg_bin)
        .args(args)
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

/// Extract an MP4 video into a lossless BT.709 RGB24 PNG ledger (`frame_%06d.png`)
/// via external `ffmpeg`, returning sorted frame paths.
pub fn run_extract_bt709_png_ledger(
    ffmpeg_bin: &Path,
    input_mp4: &Path,
    ledger_dir: &Path,
    fps: u32,
) -> Result<Vec<PathBuf>, SpliceError> {
    fs::create_dir_all(ledger_dir).map_err(|source| SpliceError::Io {
        path: ledger_dir.display().to_string(),
        source,
    })?;
    // Clear stale frame_*.png files if re-extracting into an existing directory.
    if let Ok(existing) = list_ledger_pngs(ledger_dir) {
        for p in existing {
            let _ = fs::remove_file(p);
        }
    }

    let pattern = ledger_dir.join("frame_%06d.png");
    let mut cmd = build_extract_bt709_png_ledger_cmd(
        &input_mp4.to_string_lossy(),
        &pattern.to_string_lossy(),
        fps,
    );
    if let Some(pos) = cmd.args.iter().position(|a| a == "-i") {
        cmd.args.insert(pos, "1".to_string());
        cmd.args.insert(pos, "-threads".to_string());
    }
    if let Some(pos) = cmd.args.iter().position(|a| a == "-pix_fmt") {
        cmd.args.insert(pos, "1".to_string());
        cmd.args.insert(pos, "-threads".to_string());
    }
    run_ffmpeg_args(ffmpeg_bin, &cmd.args)?;

    let frames = list_ledger_pngs(ledger_dir)?;
    if frames.is_empty() {
        return Err(SpliceError::MissingLedgerFrame {
            dir: ledger_dir.display().to_string(),
            frame_index: 0,
        });
    }
    Ok(frames)
}

/// Assemble a lossless BT.709 PNG ledger (and optional master audio WAV) into a BT.709 MP4
/// via external `ffmpeg`.
pub fn run_assemble_bt709_mp4(
    ffmpeg_bin: &Path,
    ledger_dir: &Path,
    audio_wav: Option<&Path>,
    output_mp4: &Path,
    fps: u32,
    crf: u8,
) -> Result<PathBuf, SpliceError> {
    if let Some(parent) = output_mp4.parent() {
        fs::create_dir_all(parent).map_err(|source| SpliceError::Io {
            path: parent.display().to_string(),
            source,
        })?;
    }

    let (pattern_name, start_number) = if ledger_dir.join("frame_000000.png").is_file() {
        ("frame_%06d.png", "0")
    } else if ledger_dir.join("frame_00000.png").is_file() {
        ("frame_%05d.png", "0")
    } else if ledger_dir.join("frame_000001.png").is_file() {
        ("frame_%06d.png", "1")
    } else if ledger_dir.join("frame_00001.png").is_file() {
        ("frame_%05d.png", "1")
    } else {
        return Err(SpliceError::MissingLedgerFrame {
            dir: ledger_dir.display().to_string(),
            frame_index: 0,
        });
    };

    let pattern = ledger_dir.join(pattern_name);
    let audio_str = audio_wav.map(|p| p.to_string_lossy().into_owned());
    let mut cmd = build_assemble_bt709_ledger_cmd(
        &pattern.to_string_lossy(),
        audio_str.as_deref(),
        &output_mp4.to_string_lossy(),
        fps,
        crf,
    );

    if let Some(pos) = cmd.args.iter().position(|a| a == "-i") {
        cmd.args.insert(pos, "1".to_string());
        cmd.args.insert(pos, "-threads".to_string());
        cmd.args.insert(pos + 2, start_number.to_string());
        cmd.args.insert(pos + 2, "-start_number".to_string());
    }
    if let Some(pos) = cmd.args.iter().position(|a| a == "libx264") {
        cmd.args.insert(pos + 1, "1".to_string());
        cmd.args.insert(pos + 1, "-threads".to_string());
        cmd.args.insert(pos + 3, "ultrafast".to_string());
        cmd.args.insert(pos + 3, "-preset".to_string());
    }

    run_ffmpeg_args(ffmpeg_bin, &cmd.args)?;
    let meta = fs::metadata(output_mp4).map_err(|source| SpliceError::Io {
        path: output_mp4.display().to_string(),
        source,
    })?;
    if meta.len() == 0 {
        return Err(SpliceError::FfmpegFailed {
            program: ffmpeg_bin.display().to_string(),
            status: Some(0),
            stderr: "assembled MP4 is 0 bytes".to_string(),
        });
    }
    Ok(output_mp4.to_path_buf())
}

/// Generate a synthetic CPU-only BT.709 test MP4 using external `ffmpeg` (`testsrc2` + `libx264`),
/// requiring zero GPU resources for E2E verification.
pub fn run_generate_synthetic_test_mp4(
    ffmpeg_bin: &Path,
    out_mp4: &Path,
    width: u32,
    height: u32,
    fps: u32,
    duration_sec: u32,
) -> Result<PathBuf, SpliceError> {
    if let Some(parent) = out_mp4.parent() {
        fs::create_dir_all(parent).map_err(|source| SpliceError::Io {
            path: parent.display().to_string(),
            source,
        })?;
    }
    let w = width.max(16);
    let h = height.max(16);
    let rate = fps.max(1);
    let dur = duration_sec.max(1);
    let args = vec![
        "-y".to_string(),
        "-v".to_string(),
        "error".to_string(),
        "-f".to_string(),
        "lavfi".to_string(),
        "-i".to_string(),
        format!("testsrc2=size={}x{}:rate={}:duration={}", w, h, rate, dur),
        "-vf".to_string(),
        "setparams=color_primaries=bt709:color_trc=bt709:colorspace=bt709".to_string(),
        "-c:v".to_string(),
        "libx264".to_string(),
        "-threads".to_string(),
        "1".to_string(),
        "-preset".to_string(),
        "ultrafast".to_string(),
        "-crf".to_string(),
        "16".to_string(),
        "-pix_fmt".to_string(),
        "yuv420p".to_string(),
        "-color_primaries".to_string(),
        "bt709".to_string(),
        "-color_trc".to_string(),
        "bt709".to_string(),
        "-colorspace".to_string(),
        "bt709".to_string(),
        "-movflags".to_string(),
        "+faststart".to_string(),
        out_mp4.to_string_lossy().into_owned(),
    ];
    run_ffmpeg_args(ffmpeg_bin, &args)?;
    Ok(out_mp4.to_path_buf())
}

/// Source of bridge take frames for [`execute_one_take_repair_on_ledger`].
#[derive(Debug, Clone)]
pub enum BridgeSource {
    /// Pre-extracted BT.709 PNG ledger directory for the bridge one-take.
    PngLedgerDir(PathBuf),
    /// Bridge MP4 file to extract into BT.709 PNG frames via external `ffmpeg`.
    Mp4Video {
        mp4_path: PathBuf,
        extract_dir: PathBuf,
    },
}

/// Configuration for executing a Genesis One-Take Frame-Anchored Repair E2E on disk.
#[derive(Debug, Clone)]
pub struct RepairExecutionConfig {
    pub ffmpeg_bin: PathBuf,
    pub source_ledger_dir: PathBuf,
    pub bridge_source: BridgeSource,
    pub output_ledger_dir: PathBuf,
    pub output_mp4: PathBuf,
    pub audio_wav: Option<PathBuf>,
    pub fps: u32,
    pub crf: u8,
    pub ring_max_bytes: usize,
    pub enforce_min_seam_psnr: bool,
}

impl RepairExecutionConfig {
    pub fn with_defaults(
        ffmpeg_bin: PathBuf,
        source_ledger_dir: PathBuf,
        bridge_source: BridgeSource,
        output_ledger_dir: PathBuf,
        output_mp4: PathBuf,
    ) -> Self {
        Self {
            ffmpeg_bin,
            source_ledger_dir,
            bridge_source,
            output_ledger_dir,
            output_mp4,
            audio_wav: None,
            fps: 24,
            crf: 18,
            ring_max_bytes: DEFAULT_RING_MAX_BYTES,
            enforce_min_seam_psnr: true,
        }
    }
}

/// Measured outputs and verification metrics from [`execute_one_take_repair_on_ledger`].
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ExecutedRepairResult {
    pub prior_clean_frame: u32,
    pub next_keyframe: u32,
    pub overlap_frames: usize,
    pub ring_buffer_peak_bytes: usize,
    pub entry_seam_psnr_db: f64,
    pub exit_seam_psnr_db: f64,
    pub seam_psnr_db: f64,
    pub roi_pixel_lock_verified: bool,
    pub prior_clean_anchor_png: PathBuf,
    pub next_keyframe_anchor_png: PathBuf,
    pub output_ledger_dir: PathBuf,
    pub output_frame_count: usize,
    pub output_mp4: PathBuf,
    pub rss_kib: u64,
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

fn maybe_apply_roi(
    src: &RgbFrame,
    repaired: RgbFrame,
    roi_mask: Option<&RoiMask>,
    frame_index: u32,
) -> Result<RgbFrame, SpliceError> {
    let Some(mask) = roi_mask else {
        return Ok(repaired);
    };
    let res = composite_roi_multiband(src, &repaired, mask, 4)?;
    if !res.report.passed || res.report.locked_changed_pixels != 0 {
        return Err(SpliceError::PixelLockViolation {
            frame_index,
            changed_pixels: res.report.locked_changed_pixels,
        });
    }
    Ok(res.frame)
}

fn copy_ledger_frame(src: &Path, dst: &Path) -> Result<(), SpliceError> {
    fs::copy(src, dst).map_err(|source| SpliceError::Io {
        path: dst.display().to_string(),
        source,
    })?;
    Ok(())
}

/// Execute a Genesis One-Take Frame-Anchored Repair E2E on a BT.709 PNG ledger:
/// 1. Resolve bridge frames (PNG ledger dir or extract bridge MP4 via external `ffmpeg`).
/// 2. Load a bounded [`FrameRingBuffer`] around `prior_clean_frame` and verify/export anchor PNG.
/// 3. Verify/export `next_keyframe` anchor PNG via bounded [`FrameRingBuffer`].
/// 4. Splice the repair span `[prior_clean_frame..=next_keyframe]` with 15-17f overlap
///    RGB Gain/Bias Seam-Fade at entry and exit seams (and optional Laplacian ROI composite
///    with bit-exact `mask == 0` pixel lock).
/// 5. Verify seam PSNR `>= 38.0 dB` (when `enforce_min_seam_psnr` is set) and assemble
///    the final BT.709 MP4 via external `ffmpeg`.
pub fn execute_one_take_repair_on_ledger(
    plan: &OneTakeRepairPlan,
    cfg: &RepairExecutionConfig,
) -> Result<ExecutedRepairResult, SpliceError> {
    let prior_clean = plan.repair_record.prior_clean_frame;
    let next_kf = plan.repair_record.next_keyframe;
    let overlap = plan.repair_record.overlap_frames as usize;

    if !(MIN_OVERLAP_FRAMES..=MAX_OVERLAP_FRAMES).contains(&overlap) {
        return Err(SpliceError::InvalidOverlap(overlap));
    }
    if next_kf <= prior_clean {
        return Err(SpliceError::InvalidRepairRange(format!(
            "next_keyframe ({next_kf}) must exceed prior_clean_frame ({prior_clean})"
        )));
    }

    let source_frames = list_ledger_pngs(&cfg.source_ledger_dir)?;
    let total_frames = source_frames.len();
    if (next_kf as usize) >= total_frames {
        return Err(SpliceError::InvalidRepairRange(format!(
            "next_keyframe ({next_kf}) out of bounds for ledger of {total_frames} frames"
        )));
    }
    let span_len = (next_kf - prior_clean + 1) as usize;
    if span_len < overlap {
        return Err(SpliceError::InsufficientFrames {
            overlap,
            tail: span_len,
            head: span_len,
        });
    }

    // 1. Resolve bridge PNG ledger directory
    let bridge_dir = match &cfg.bridge_source {
        BridgeSource::PngLedgerDir(dir) => dir.clone(),
        BridgeSource::Mp4Video {
            mp4_path,
            extract_dir,
        } => {
            run_extract_bt709_png_ledger(&cfg.ffmpeg_bin, mp4_path, extract_dir, cfg.fps)?;
            extract_dir.clone()
        }
    };
    let bridge_frames = list_ledger_pngs(&bridge_dir)?;
    if bridge_frames.len() < span_len {
        return Err(SpliceError::InsufficientFrames {
            overlap: span_len,
            tail: total_frames,
            head: bridge_frames.len(),
        });
    }

    // Prepare clean output ledger directory
    fs::create_dir_all(&cfg.output_ledger_dir).map_err(|source| SpliceError::Io {
        path: cfg.output_ledger_dir.display().to_string(),
        source,
    })?;
    if let Ok(stale) = list_ledger_pngs(&cfg.output_ledger_dir) {
        for p in stale {
            let _ = fs::remove_file(p);
        }
    }
    let anchors_dir = cfg.output_ledger_dir.join("anchors");
    fs::create_dir_all(&anchors_dir).map_err(|source| SpliceError::Io {
        path: anchors_dir.display().to_string(),
        source,
    })?;

    // 2. Bounded FrameRingBuffer around prior_clean_frame -> verify & write anchor PNG
    let mut ring_peak_bytes: usize = 0;
    let (frame_w, frame_h, frame_bytes, prior_clean_anchor_png) = {
        let ring = FrameRingBuffer::load_window_from_png_ledger(
            &cfg.source_ledger_dir,
            prior_clean,
            3,
            3,
            cfg.ring_max_bytes,
        )?;
        ring_peak_bytes = ring_peak_bytes.max(ring.peak_bytes());
        let prior_frame = ring
            .get(prior_clean)
            .ok_or_else(|| SpliceError::MissingLedgerFrame {
                dir: cfg.source_ledger_dir.display().to_string(),
                frame_index: prior_clean,
            })?;
        let anchor_path = anchors_dir.join(format!("anchor_prior_{:06}.png", prior_clean));
        write_rgb_png(&anchor_path, prior_frame)?;
        (
            prior_frame.width,
            prior_frame.height,
            prior_frame.pixels.len(),
            anchor_path,
        )
    };

    // 3. Bounded FrameRingBuffer around next_keyframe -> verify & write anchor PNG
    let next_keyframe_anchor_png = {
        let ring = FrameRingBuffer::load_window_from_png_ledger(
            &cfg.source_ledger_dir,
            next_kf,
            2,
            2,
            cfg.ring_max_bytes,
        )?;
        ring_peak_bytes = ring_peak_bytes.max(ring.peak_bytes());
        let next_frame = ring
            .get(next_kf)
            .ok_or_else(|| SpliceError::MissingLedgerFrame {
                dir: cfg.source_ledger_dir.display().to_string(),
                frame_index: next_kf,
            })?;
        let anchor_path = anchors_dir.join(format!("anchor_next_kf_{:06}.png", next_kf));
        write_rgb_png(&anchor_path, next_frame)?;
        anchor_path
    };

    // Optional ROI feathered mask (strictly 0 outside roi_crop)
    let roi_mask = plan
        .repair_record
        .roi_crop
        .map(|roi| feathered_mask_from_roi_box(frame_w, frame_h, roi, 8));

    // Copy untouched frames before prior_clean and after next_kf bit-for-bit
    for idx in 0..prior_clean {
        let src_p = resolve_ledger_frame_path(&cfg.source_ledger_dir, idx).ok_or_else(|| {
            SpliceError::MissingLedgerFrame {
                dir: cfg.source_ledger_dir.display().to_string(),
                frame_index: idx,
            }
        })?;
        let dst_p = cfg.output_ledger_dir.join(format!("frame_{:06}.png", idx));
        copy_ledger_frame(&src_p, &dst_p)?;
    }
    for idx in (next_kf + 1)..(total_frames as u32) {
        let src_p = resolve_ledger_frame_path(&cfg.source_ledger_dir, idx).ok_or_else(|| {
            SpliceError::MissingLedgerFrame {
                dir: cfg.source_ledger_dir.display().to_string(),
                frame_index: idx,
            }
        })?;
        let dst_p = cfg.output_ledger_dir.join(format!("frame_{:06}.png", idx));
        copy_ledger_frame(&src_p, &dst_p)?;
    }

    // 4. Entry seam verification + fade, middle bridge frames, exit seam verification + fade
    let read_src = |frame_idx: u32| -> Result<RgbFrame, SpliceError> {
        let p = resolve_ledger_frame_path(&cfg.source_ledger_dir, frame_idx).ok_or_else(|| {
            SpliceError::MissingLedgerFrame {
                dir: cfg.source_ledger_dir.display().to_string(),
                frame_index: frame_idx,
            }
        })?;
        read_rgb_png(&p)
    };
    let read_bridge = |bridge_idx: usize| -> Result<RgbFrame, SpliceError> {
        let p = resolve_ledger_frame_path(&bridge_dir, bridge_idx as u32)
            .or_else(|| bridge_frames.get(bridge_idx).cloned())
            .ok_or_else(|| SpliceError::MissingLedgerFrame {
                dir: bridge_dir.display().to_string(),
                frame_index: bridge_idx as u32,
            })?;
        read_rgb_png(&p)
    };

    let use_batch_seam = frame_bytes.saturating_mul(overlap).saturating_mul(3) <= BATCH_SEAM_MAX_BYTES;

    // 4a. Entry seam [prior_clean .. prior_clean + overlap]
    let (entry_psnr_db, entry_gb) = if use_batch_seam {
        let mut src_entry = Vec::with_capacity(overlap);
        let mut br_entry = Vec::with_capacity(overlap);
        for i in 0..overlap {
            src_entry.push(read_src(prior_clean + i as u32)?);
            br_entry.push(read_bridge(i)?);
        }
        let blend = seam_fade_sequence(&src_entry, &br_entry, overlap)?;
        let ver = blend.verification;
        if cfg.enforce_min_seam_psnr && !ver.passed {
            return Err(SpliceError::SeamVerificationFailed {
                seam: "entry".to_string(),
                psnr_db: ver.min_overlap_psnr_db,
                min_required_db: MIN_SEAM_PSNR_DB,
                motion_divergence: ver.max_motion_divergence,
                luma_drift: ver.max_luma_drift,
            });
        }
        for (i, frame) in blend.blended_frames.into_iter().enumerate() {
            let timeline_idx = prior_clean + i as u32;
            let final_frame =
                maybe_apply_roi(&src_entry[i], frame, roi_mask.as_ref(), timeline_idx)?;
            let dst_p = cfg
                .output_ledger_dir
                .join(format!("frame_{:06}.png", timeline_idx));
            write_rgb_png(&dst_p, &final_frame)?;
        }
        (ver.min_overlap_psnr_db, ver.gain_bias)
    } else {
        // Streaming frame-by-frame path for large frames (e.g. 1344x768) to stay <= 100 MiB RSS,
        // verifying ALL overlap_frames for PSNR, temporal motion continuity, and luma drift.
        let src0 = read_src(prior_clean)?;
        let br0 = read_bridge(0)?;
        let mut acc = SeamOverlapAccumulator::new(&src0, &br0, overlap)?;
        let gb = acc.gain_bias();
        let blended0 = blend_seam_frame(&src0, &br0, &gb, 0, overlap)?;
        let final0 = maybe_apply_roi(&src0, blended0, roi_mask.as_ref(), prior_clean)?;
        write_rgb_png(
            &cfg.output_ledger_dir
                .join(format!("frame_{:06}.png", prior_clean)),
            &final0,
        )?;
        drop(src0);
        drop(br0);
        drop(final0);

        for i in 1..overlap {
            let timeline_idx = prior_clean + i as u32;
            let src_f = read_src(timeline_idx)?;
            let br_f = read_bridge(i)?;
            acc.push_frame(&src_f, &br_f)?;
            let blended = blend_seam_frame(&src_f, &br_f, &gb, i, overlap)?;
            let final_frame = maybe_apply_roi(&src_f, blended, roi_mask.as_ref(), timeline_idx)?;
            let dst_p = cfg
                .output_ledger_dir
                .join(format!("frame_{:06}.png", timeline_idx));
            write_rgb_png(&dst_p, &final_frame)?;
        }
        let ver = acc.finish();
        if cfg.enforce_min_seam_psnr && !ver.passed {
            return Err(SpliceError::SeamVerificationFailed {
                seam: "entry".to_string(),
                psnr_db: ver.min_overlap_psnr_db,
                min_required_db: MIN_SEAM_PSNR_DB,
                motion_divergence: ver.max_motion_divergence,
                luma_drift: ver.max_luma_drift,
            });
        }
        (ver.min_overlap_psnr_db, ver.gain_bias)
    };

    // 4b. Exit seam verification across ALL overlap_frames anchored at next_keyframe
    //     (streaming O(2-frame) accumulator checks PSNR, motion divergence, and luma drift).
    let exit_start_rel = span_len.saturating_sub(overlap);
    let (exit_psnr_db, exit_gb) = {
        let src_end = read_src(next_kf)?;
        let br_end = read_bridge(span_len - 1)?;
        let mut exit_acc = SeamOverlapAccumulator::new(&src_end, &br_end, overlap)?;
        drop(src_end);
        drop(br_end);
        for rev_i in 1..overlap {
            let rel = span_len - 1 - rev_i;
            let src_f = read_src(prior_clean + rel as u32)?;
            let br_f = read_bridge(rel)?;
            exit_acc.push_frame(&src_f, &br_f)?;
        }
        let ver = exit_acc.finish();
        if cfg.enforce_min_seam_psnr && !ver.passed {
            return Err(SpliceError::SeamVerificationFailed {
                seam: "exit".to_string(),
                psnr_db: ver.min_overlap_psnr_db,
                min_required_db: MIN_SEAM_PSNR_DB,
                motion_divergence: ver.max_motion_divergence,
                luma_drift: ver.max_luma_drift,
            });
        }
        (ver.min_overlap_psnr_db, ver.gain_bias)
    };

    // 4c. Middle bridge frames [overlap .. exit_start_rel]
    if exit_start_rel > overlap {
        let mid_count = exit_start_rel - overlap;
        for m in 0..mid_count {
            let rel = overlap + m;
            let timeline_idx = prior_clean + rel as u32;
            let t = (m as f32 + 0.5) / mid_count as f32;
            let gb = lerp_gain_bias(entry_gb, exit_gb, t);
            let br_f = read_bridge(rel)?;
            let matched = apply_rgb_gain_bias(&br_f, &gb);
            let final_frame = if roi_mask.is_some() {
                let src_f = read_src(timeline_idx)?;
                maybe_apply_roi(&src_f, matched, roi_mask.as_ref(), timeline_idx)?
            } else {
                matched
            };
            let dst_p = cfg
                .output_ledger_dir
                .join(format!("frame_{:06}.png", timeline_idx));
            write_rgb_png(&dst_p, &final_frame)?;
        }
    }

    // 4d. Exit seam [exit_start_rel .. span_len] fading from color-matched bridge -> source
    // Uses `exit_gb` already verified across the full exit overlap in step 4b.
    for rev_i in 0..overlap {
        let rel = span_len - 1 - rev_i;
        let timeline_idx = prior_clean + rel as u32;
        let src_f = read_src(timeline_idx)?;
        // If entry and exit overlaps intersect on a short span, blend against the
        // already-written entry-blended frame; otherwise against the raw bridge frame.
        let br_f = if rel < overlap {
            let existing = cfg
                .output_ledger_dir
                .join(format!("frame_{:06}.png", timeline_idx));
            read_rgb_png(&existing)?
        } else {
            read_bridge(rel)?
        };
        let gb = if rel < overlap {
            ColorGainBias::identity()
        } else {
            exit_gb
        };
        let blended = blend_seam_frame(&src_f, &br_f, &gb, rev_i, overlap)?;
        let final_frame = maybe_apply_roi(&src_f, blended, roi_mask.as_ref(), timeline_idx)?;
        let dst_p = cfg
            .output_ledger_dir
            .join(format!("frame_{:06}.png", timeline_idx));
        write_rgb_png(&dst_p, &final_frame)?;
    }

    // 5. Assemble repaired lossless BT.709 PNG ledger into final MP4 via external `ffmpeg`
    let output_mp4 = run_assemble_bt709_mp4(
        &cfg.ffmpeg_bin,
        &cfg.output_ledger_dir,
        cfg.audio_wav.as_deref(),
        &cfg.output_mp4,
        cfg.fps,
        cfg.crf,
    )?;

    let out_frames = list_ledger_pngs(&cfg.output_ledger_dir)?;
    let rss_kib = read_process_rss_kib();
    let seam_psnr_db = entry_psnr_db.min(exit_psnr_db);

    Ok(ExecutedRepairResult {
        prior_clean_frame: prior_clean,
        next_keyframe: next_kf,
        overlap_frames: overlap,
        ring_buffer_peak_bytes: ring_peak_bytes,
        entry_seam_psnr_db: entry_psnr_db,
        exit_seam_psnr_db: exit_psnr_db,
        seam_psnr_db,
        roi_pixel_lock_verified: true,
        prior_clean_anchor_png,
        next_keyframe_anchor_png,
        output_ledger_dir: cfg.output_ledger_dir.clone(),
        output_frame_count: out_frames.len(),
        output_mp4,
        rss_kib,
    })
}
