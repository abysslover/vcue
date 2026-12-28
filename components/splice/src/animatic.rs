//! Real 2D Animatic MP4 generator and external 2D clip V2V normalizer.
//!
//! Strictly external-process only (`ffmpeg` / `ffprobe`), using atomic temporary
//! files (`.tmp.<pid>.<seq>.mp4` renamed on verified success, deleted on error)
//! so an interrupted or failed render never leaves a corrupt partial MP4 behind.

use crate::pipeline::find_ffmpeg_bin;
use crate::proxy::probe_video_info;
use serde::{Deserialize, Serialize};
use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicU64, Ordering};

const MIN_DIMENSION_PX: u32 = 64;
const ANIMATIC_CRF: &str = "18";

static TEMP_FILE_SEQ: AtomicU64 = AtomicU64::new(0);

/// Request to render a sequence of 2D keyframe images into a BT.709 H.264 animatic MP4.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Animatic2DRequest {
    pub keyframes: Vec<PathBuf>,
    pub out_mp4: PathBuf,
    pub width: u32,
    pub height: u32,
    pub fps: u32,
    pub total_frames: u32,
    pub motion_pan_zoom: bool,
}

/// Verified metadata for a rendered 2D animatic or V2V-normalized 2D clip MP4.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Animatic2DResult {
    pub out_mp4: PathBuf,
    pub width: u32,
    pub height: u32,
    pub fps: u32,
    pub frame_count: u32,
    pub keyframe_count: usize,
}

struct AtomicTempGuard {
    path: PathBuf,
    armed: bool,
}

impl AtomicTempGuard {
    fn new(path: PathBuf) -> Self {
        Self { path, armed: true }
    }

    fn path(&self) -> &Path {
        &self.path
    }

    fn disarm(&mut self) {
        self.armed = false;
    }
}

impl Drop for AtomicTempGuard {
    fn drop(&mut self) {
        if self.armed {
            let _ = fs::remove_file(&self.path);
        }
    }
}

fn atomic_temp_mp4_path(out_mp4: &Path) -> PathBuf {
    let pid = std::process::id();
    let seq = TEMP_FILE_SEQ.fetch_add(1, Ordering::Relaxed);
    let parent = out_mp4
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    let stem = out_mp4
        .file_stem()
        .and_then(|s| s.to_str())
        .filter(|s| !s.is_empty())
        .unwrap_or("animatic");
    parent.join(format!(".{stem}.tmp.{pid}.{seq}.mp4"))
}

fn ensure_parent_dir(out_mp4: &Path) -> Result<(), String> {
    if let Some(parent) = out_mp4.parent().filter(|p| !p.as_os_str().is_empty()) {
        fs::create_dir_all(parent)
            .map_err(|e| format!("failed to create output directory {}: {e}", parent.display()))?;
    }
    Ok(())
}

fn validate_dimensions_and_timing(
    width: u32,
    height: u32,
    fps: u32,
    total_frames: u32,
) -> Result<(), String> {
    if width < MIN_DIMENSION_PX || height < MIN_DIMENSION_PX {
        return Err(format!(
            "width and height must be >= {MIN_DIMENSION_PX} (got {width}x{height})"
        ));
    }
    if !width.is_multiple_of(2) || !height.is_multiple_of(2) {
        return Err(format!(
            "width and height must be even for yuv420p (got {width}x{height})"
        ));
    }
    if fps < 1 {
        return Err("fps must be >= 1".to_string());
    }
    if total_frames < 1 {
        return Err("total_frames must be >= 1".to_string());
    }
    Ok(())
}

/// Split `total_frames` evenly across `keyframe_count` segments, with the last
/// segment absorbing any remainder so the exact sum equals `total_frames`.
pub fn split_keyframe_frame_counts(
    total_frames: u32,
    keyframe_count: usize,
) -> Result<Vec<u32>, String> {
    if keyframe_count == 0 {
        return Err("keyframes must not be empty".to_string());
    }
    if total_frames < 1 {
        return Err("total_frames must be >= 1".to_string());
    }
    if (total_frames as usize) < keyframe_count {
        return Err(format!(
            "total_frames ({total_frames}) must be >= keyframe_count ({keyframe_count})"
        ));
    }
    let n = keyframe_count as u32;
    let base = total_frames / n;
    let rem = total_frames % n;
    let mut counts = vec![base; keyframe_count];
    counts[keyframe_count - 1] += rem;
    Ok(counts)
}

fn run_ffmpeg_checked(ffmpeg_bin: &Path, args: &[String]) -> Result<(), String> {
    let output = Command::new(ffmpeg_bin)
        .args(args)
        .stdin(Stdio::null())
        .output()
        .map_err(|e| format!("failed to spawn {}: {e}", ffmpeg_bin.display()))?;
    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr).trim().to_string();
        return Err(format!(
            "ffmpeg exited with status {:?}: {stderr}",
            output.status.code()
        ));
    }
    Ok(())
}

struct OutputExpectation {
    width: u32,
    height: u32,
    fps: u32,
    frame_count: u32,
    keyframe_count: usize,
}

fn verify_and_commit_mp4(
    ffmpeg_bin: &Path,
    mut temp_guard: AtomicTempGuard,
    out_mp4: &Path,
    expected: OutputExpectation,
) -> Result<Animatic2DResult, String> {
    let temp_info = probe_video_info(ffmpeg_bin, temp_guard.path())
        .map_err(|e| format!("rendered MP4 verification failed: {e}"))?;
    if temp_info.width != expected.width || temp_info.height != expected.height {
        return Err(format!(
            "rendered MP4 dimensions {}x{} do not match requested {}x{}",
            temp_info.width, temp_info.height, expected.width, expected.height
        ));
    }
    if temp_info.frame_count != expected.frame_count {
        return Err(format!(
            "rendered MP4 frame count {} does not match requested {}",
            temp_info.frame_count, expected.frame_count
        ));
    }

    fs::rename(temp_guard.path(), out_mp4).map_err(|e| {
        format!(
            "failed to atomically rename {} -> {}: {e}",
            temp_guard.path().display(),
            out_mp4.display()
        )
    })?;
    temp_guard.disarm();

    let final_info = probe_video_info(ffmpeg_bin, out_mp4)
        .map_err(|e| format!("output MP4 probe failed after rename: {e}"))?;

    Ok(Animatic2DResult {
        out_mp4: out_mp4.to_path_buf(),
        width: final_info.width,
        height: final_info.height,
        fps: expected.fps,
        frame_count: final_info.frame_count,
        keyframe_count: expected.keyframe_count,
    })
}

fn push_bt709_x264_output_args(args: &mut Vec<String>, fps: u32, out_path: &Path) {
    args.extend([
        "-an".to_string(),
        "-r".to_string(),
        fps.to_string(),
        "-c:v".to_string(),
        "libx264".to_string(),
        "-threads".to_string(),
        "1".to_string(),
        "-preset".to_string(),
        "ultrafast".to_string(),
        "-crf".to_string(),
        ANIMATIC_CRF.to_string(),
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
        out_path.to_string_lossy().into_owned(),
    ]);
}

fn build_animatic_filter_complex(
    seg_counts: &[u32],
    width: u32,
    height: u32,
    fps: u32,
    motion_pan_zoom: bool,
) -> String {
    let mut parts = Vec::with_capacity(seg_counts.len() + 1);
    let mut concat_inputs = String::new();

    for (idx, &seg_frames) in seg_counts.iter().enumerate() {
        let base_chain = format!(
            "[{idx}:v]scale={width}:{height}:force_original_aspect_ratio=decrease:flags=lanczos,\
             pad={width}:{height}:(ow-iw)/2:(oh-ih)/2:color=black,setsar=1,format=rgb24"
        );
        if motion_pan_zoom {
            let denom = seg_frames.saturating_sub(1).max(1);
            let (z_expr, x_expr, y_expr) = if idx % 2 == 0 {
                (
                    format!("1.0+0.08*min(on/{denom},1)"),
                    format!("(iw-iw/zoom)*(0.35+0.30*min(on/{denom},1))"),
                    format!("(ih-ih/zoom)*(0.48+0.04*min(on/{denom},1))"),
                )
            } else {
                (
                    format!("1.08-0.08*min(on/{denom},1)"),
                    format!("(iw-iw/zoom)*(0.65-0.30*min(on/{denom},1))"),
                    format!("(ih-ih/zoom)*(0.52-0.04*min(on/{denom},1))"),
                )
            };
            parts.push(format!(
                "{base_chain},zoompan=z='{z_expr}':x='{x_expr}':y='{y_expr}':\
                 d={seg_frames}:s={width}x{height}:fps={fps},\
                 trim=end_frame={seg_frames},setpts=PTS-STARTPTS[s{idx}]"
            ));
        } else {
            let extra_loops = seg_frames.saturating_sub(1);
            parts.push(format!(
                "{base_chain},loop=loop={extra_loops}:size=1:start=0,\
                 setpts=N/({fps}*TB),fps={fps},trim=end_frame={seg_frames},setpts=PTS-STARTPTS[s{idx}]"
            ));
        }
        concat_inputs.push_str(&format!("[s{idx}]"));
    }

    let post_bt709 = format!(
        "setpts=N/({fps}*TB),scale=out_color_matrix=bt709:out_range=tv,\
         format=yuv420p,setparams=color_primaries=bt709:color_trc=bt709:colorspace=bt709[vout]"
    );
    if seg_counts.len() == 1 {
        parts.push(format!("[s0]{post_bt709}"));
    } else {
        parts.push(format!(
            "{concat_inputs}concat=n={}:v=1:a=0,{post_bt709}",
            seg_counts.len()
        ));
    }
    parts.join(";")
}

/// Render a sequence of 2D keyframe images into a BT.709 H.264 `yuv420p` animatic MP4
/// with exact `total_frames` frame count, atomic temp-file publish, and `probe_video_info`
/// verification.
pub fn render_2d_animatic_mp4(req: &Animatic2DRequest) -> Result<Animatic2DResult, String> {
    if req.keyframes.is_empty() {
        return Err("keyframes must not be empty".to_string());
    }
    if req.out_mp4.as_os_str().is_empty() {
        return Err("out_mp4 path must not be empty".to_string());
    }
    validate_dimensions_and_timing(req.width, req.height, req.fps, req.total_frames)?;
    for kf in &req.keyframes {
        if !kf.is_file() {
            return Err(format!(
                "keyframe file does not exist or is not a regular file: {}",
                kf.display()
            ));
        }
    }

    let seg_counts = split_keyframe_frame_counts(req.total_frames, req.keyframes.len())?;
    let ffmpeg_bin = find_ffmpeg_bin().map_err(|e| format!("ffmpeg lookup failed: {e}"))?;

    ensure_parent_dir(&req.out_mp4)?;
    let temp_guard = AtomicTempGuard::new(atomic_temp_mp4_path(&req.out_mp4));

    let mut args = vec![
        "-nostdin".to_string(),
        "-y".to_string(),
        "-v".to_string(),
        "error".to_string(),
    ];
    for kf in &req.keyframes {
        args.push("-i".to_string());
        args.push(kf.to_string_lossy().into_owned());
    }

    let filter_complex = build_animatic_filter_complex(
        &seg_counts,
        req.width,
        req.height,
        req.fps,
        req.motion_pan_zoom,
    );
    args.extend([
        "-filter_complex".to_string(),
        filter_complex,
        "-map".to_string(),
        "[vout]".to_string(),
    ]);
    push_bt709_x264_output_args(&mut args, req.fps, temp_guard.path());

    run_ffmpeg_checked(&ffmpeg_bin, &args)?;
    verify_and_commit_mp4(
        &ffmpeg_bin,
        temp_guard,
        &req.out_mp4,
        OutputExpectation {
            width: req.width,
            height: req.height,
            fps: req.fps,
            frame_count: req.total_frames,
            keyframe_count: req.keyframes.len(),
        },
    )
}

/// Normalize any user-imported 2D anime/animatic MP4 clip into a letterboxed BT.709
/// `yuv420p` V2V guidance MP4 at exact `width x height`, `fps`, and `target_frames`
/// (cloning the last frame via `tpad` when shorter, trimming when longer).
pub fn normalize_2d_clip_for_v2v(
    src_mp4: &Path,
    out_mp4: &Path,
    width: u32,
    height: u32,
    fps: u32,
    target_frames: u32,
) -> Result<Animatic2DResult, String> {
    if !src_mp4.is_file() {
        return Err(format!(
            "source clip does not exist or is not a regular file: {}",
            src_mp4.display()
        ));
    }
    if out_mp4.as_os_str().is_empty() {
        return Err("out_mp4 path must not be empty".to_string());
    }
    validate_dimensions_and_timing(width, height, fps, target_frames)?;

    let ffmpeg_bin = find_ffmpeg_bin().map_err(|e| format!("ffmpeg lookup failed: {e}"))?;
    let _src_info = probe_video_info(&ffmpeg_bin, src_mp4)
        .map_err(|e| format!("source clip {} is not a readable video: {e}", src_mp4.display()))?;

    ensure_parent_dir(out_mp4)?;
    let temp_guard = AtomicTempGuard::new(atomic_temp_mp4_path(out_mp4));

    let vf = format!(
        "fps={fps},scale={width}:{height}:force_original_aspect_ratio=decrease:flags=lanczos,\
         pad={width}:{height}:(ow-iw)/2:(oh-ih)/2:color=black,setsar=1,\
         tpad=stop_mode=clone:stop={target_frames},trim=end_frame={target_frames},\
         setpts=N/({fps}*TB),scale=out_color_matrix=bt709:out_range=tv,\
         format=yuv420p,setparams=color_primaries=bt709:color_trc=bt709:colorspace=bt709"
    );

    let mut args = vec![
        "-nostdin".to_string(),
        "-y".to_string(),
        "-v".to_string(),
        "error".to_string(),
        "-threads".to_string(),
        "1".to_string(),
        "-i".to_string(),
        src_mp4.to_string_lossy().into_owned(),
        "-vf".to_string(),
        vf,
    ];
    push_bt709_x264_output_args(&mut args, fps, temp_guard.path());

    run_ffmpeg_checked(&ffmpeg_bin, &args)?;
    verify_and_commit_mp4(
        &ffmpeg_bin,
        temp_guard,
        out_mp4,
        OutputExpectation {
            width,
            height,
            fps,
            frame_count: target_frames,
            keyframe_count: 1,
        },
    )
}
