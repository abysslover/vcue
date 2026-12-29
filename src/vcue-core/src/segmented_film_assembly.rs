//! Segmented film planning, audio slicing/silence generation, guide slicing, frame extraction,
//! `ffmpeg` stitching, batch job emission, and multi-segment provenance take registration.
//!
//! Unified Rust replacement for `talk.py`, `parts.py`, `g5_parts.py`, `myparts.py`, `parts3.py`,
//! and `rain2.py` (Order 4 / Stage 1b).

pub use crate::segmented_film_emit::{
    build_segmented_film_jobs, plan_and_emit_segmented_film_jobs, EmitSegmentedJobsReport,
};
pub use crate::segmented_film_meta::{
    effective_segment_prompt, probe_comfy_mp4_metadata, validate_safe_plan_write_path,
    verify_silent_wav_file, ProbedComfySegmentMeta,
};
pub use crate::segmented_film_stitch::{
    register_stitched_segmented_take, stitch_segmented_film, RegisteredSegmentedTake,
    SegmentAssemblyProvenance, SegmentProvenanceEntry, StitchedFilmReport,
};
use crate::still_image_correction::normalize_lexical_path;
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use vcue_audio::{read_wav_file, write_wav_file, WavAudio, WavFormat};
use vcue_job::is_valid_h3_frame_count;
use vcue_splice::find_ffmpeg_bin;

pub const DEFAULT_SEGMENT_FPS: u32 = 24;
pub const DEFAULT_SPEECH_RMS_THRESHOLD: f32 = 0.01;
pub const DEFAULT_SPEECH_FADE_OUT_MS: f32 = 20.0;
pub const DEFAULT_SILENCE_SAMPLE_RATE: u32 = 48_000;
pub const DEFAULT_SILENCE_CHANNELS: u16 = 2;

/// Rounds `frames` up to the MiniMax H3 latent grid `5 + 17k` (matches `talk.py::grid`).
pub fn h3_grid_frames(frames: u32) -> u32 {
    if frames <= 5 {
        5
    } else {
        5 + 17 * (frames - 5).div_ceil(17)
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SpeechFrameSpan {
    pub first_loud_frame: u32,
    pub last_loud_frame: u32,
    pub loud_frame_count: u32,
    pub total_audio_frames: u32,
    pub rms_threshold: f32,
}

/// Detects the first and last video frames (at `fps`, default 24) whose WAV RMS exceeds
/// `rms_threshold` (default `0.01`, matching `talk.py`). Returns `Ok(None)` if completely silent.
pub fn detect_speech_frame_span(
    wav_path: &Path,
    fps: u32,
    rms_threshold: f32,
) -> Result<Option<SpeechFrameSpan>, String> {
    if fps == 0 {
        return Err("fps must be >= 1".to_string());
    }
    if !rms_threshold.is_finite() || rms_threshold < 0.0 {
        return Err(format!("invalid rms_threshold: {rms_threshold}"));
    }
    let wav = read_wav_file(wav_path)
        .map_err(|e| format!("read WAV {}: {e}", wav_path.display()))?;
    let ch = wav.channels.max(1) as usize;
    let total_samples_per_ch = wav.samples.len() / ch;
    let samples_per_frame = (wav.sample_rate / fps) as usize;
    if samples_per_frame == 0 {
        return Err(format!(
            "WAV sample_rate {} too low for {fps} fps",
            wav.sample_rate
        ));
    }
    let total_audio_frames = (total_samples_per_ch / samples_per_frame) as u32;
    let mut first: Option<u32> = None;
    let mut last: u32 = 0;
    let mut count: u32 = 0;
    for k in 0..(total_audio_frames as usize) {
        let start = k * samples_per_frame * ch;
        let end = (k + 1) * samples_per_frame * ch;
        let slice = &wav.samples[start..end];
        let mean_sq = slice.iter().map(|&s| (s as f64) * (s as f64)).sum::<f64>()
            / (slice.len().max(1) as f64);
        let rms = mean_sq.sqrt() as f32;
        if rms > rms_threshold {
            if first.is_none() {
                first = Some(k as u32);
            }
            last = k as u32;
            count += 1;
        }
    }
    Ok(first.map(|first_loud_frame| SpeechFrameSpan {
        first_loud_frame,
        last_loud_frame: last,
        loud_frame_count: count,
        total_audio_frames,
        rms_threshold,
    }))
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TalkSegmentBounds {
    pub label: String,
    pub timeline_start: u32,
    pub timeline_end: u32,
    pub lead_overlap: u32,
    /// Guide-video slice start frame (`timeline_start - lead_overlap`, matching `talk.py`).
    #[serde(default)]
    pub start_frame: u32,
    pub render_frames: u32,
    pub trim_start: u32,
    pub trim_end: u32,
}

/// Computes `talk.py`'s exact `[l, a, b, (c)]` segment frame boundaries, overlap frames,
/// `5 + 17k` render lengths, and `[trim_start, trim_end)` cut windows.
pub fn plan_talk_segment_bounds(
    total_frames: u32,
    speech: &SpeechFrameSpan,
    split_after_speech: Option<u32>,
) -> Result<Vec<TalkSegmentBounds>, String> {
    plan_talk_segment_bounds_with_overrides(total_frames, speech, split_after_speech, None, None)
}

/// Same as [`plan_talk_segment_bounds`], with optional explicit overrides for the speaking
/// segment's `render_frames` (must satisfy `5 + 17k`, e.g. `39` for `g5_talk.py` shots like
/// `a4.02a`) and/or speaking start frame.
pub fn plan_talk_segment_bounds_with_overrides(
    total_frames: u32,
    speech: &SpeechFrameSpan,
    split_after_speech: Option<u32>,
    speech_frames_override: Option<u32>,
    speech_start_override: Option<u32>,
) -> Result<Vec<TalkSegmentBounds>, String> {
    if total_frames == 0 {
        return Err("total_frames must be >= 1".to_string());
    }
    let start = match speech_start_override {
        Some(s) => {
            if s >= total_frames {
                return Err(format!(
                    "speech_start ({s}) must be < total_frames ({total_frames})"
                ));
            }
            s
        }
        None => {
            if speech.first_loud_frame > 10 {
                speech.first_loud_frame - 2
            } else {
                0
            }
        }
    };
    let lead_a = u32::from(start > 0);
    let a_render = match speech_frames_override {
        Some(n) => {
            if !is_valid_h3_frame_count(n) {
                return Err(format!(
                    "speech_frames ({n}) must satisfy 5 + 17k"
                ));
            }
            if n <= lead_a {
                return Err(format!(
                    "speech_frames ({n}) must exceed lead overlap ({lead_a})"
                ));
            }
            n
        }
        None => {
            let raw_cut = (speech.last_loud_frame + 3).min(total_frames);
            let needed_a = raw_cut
                .saturating_add(6)
                .saturating_sub(start)
                .saturating_add(lead_a);
            h3_grid_frames(needed_a)
        }
    };
    let cut = total_frames.min(start.saturating_sub(lead_a).saturating_add(a_render));
    let mid = match split_after_speech {
        Some(delta) => cut.saturating_add(delta).min(total_frames),
        None => total_frames,
    };

    let raw_ranges = [
        ("l", 0u32, start),
        ("a", start, cut),
        ("b", cut, mid),
        ("c", mid, total_frames),
    ];
    let mut out = Vec::new();
    for (label, a, b) in raw_ranges {
        if b <= a {
            continue;
        }
        let lead = u32::from(!out.is_empty());
        let used = b - a;
        let render_frames = if label == "a" {
            a_render.max(h3_grid_frames(used + lead))
        } else {
            h3_grid_frames(used + lead)
        };
        out.push(TalkSegmentBounds {
            label: label.to_string(),
            timeline_start: a,
            timeline_end: b,
            lead_overlap: lead,
            start_frame: a.saturating_sub(lead),
            render_frames,
            trim_start: lead,
            trim_end: used + lead,
        });
    }
    let sum: u32 = out.iter().map(|s| s.trim_end - s.trim_start).sum();
    if sum != total_frames {
        return Err(format!(
            "talk segment plan frame sum {sum} != total_frames {total_frames}"
        ));
    }
    Ok(out)
}

/// Computes `parts.py` / `g5_parts.py` / `myparts.py` / `parts3.py` two-part mid-pinned trims:
/// - Both `na` and `nb` must satisfy `5 + 17k`.
/// - Cuts `cut = na + nb - 1 - target_frames` from the FRONT of part A (refuses if `< 0`!).
/// - Cuts `1` overlapped `mid` frame from the FRONT of part B.
/// - Returns `[(cut, na), (1, nb)]` with `(na - cut) + (nb - 1) == target_frames`.
pub fn plan_two_part_mid_pin_trims(
    na: u32,
    nb: u32,
    target_frames: u32,
) -> Result<[(u32, u32); 2], String> {
    if !is_valid_h3_frame_count(na) || !is_valid_h3_frame_count(nb) {
        return Err(format!(
            "two-part segment lengths must satisfy 5 + 17k (got na={na}, nb={nb})"
        ));
    }
    let cut_i64 = (na as i64) + (nb as i64) - 1 - (target_frames as i64);
    if cut_i64 < 0 {
        return Err(format!(
            "two-part cut is negative: na({na}) + nb({nb}) - 1 - target({target_frames}) = {cut_i64} < 0"
        ));
    }
    let cut = cut_i64 as u32;
    if cut >= na {
        return Err(format!(
            "two-part cut ({cut}) would trim entire part A (na={na})"
        ));
    }
    Ok([(cut, na), (1, nb)])
}

/// Writes an all-zero digital-silence PCM_16 WAV (48kHz stereo by default).
/// Passing this silent WAV into `voice` keeps the ComfyUI audio conditioning node (`97`) active
/// so lips stay closed during non-speaking segments.
pub fn write_silent_wav(
    out_path: &Path,
    duration_frames: u32,
    extra_frames: u32,
    fps: u32,
) -> Result<PathBuf, String> {
    if duration_frames == 0 || fps == 0 {
        return Err("silent WAV requires duration_frames >= 1 and fps >= 1".to_string());
    }
    let sr = DEFAULT_SILENCE_SAMPLE_RATE;
    let ch = DEFAULT_SILENCE_CHANNELS;
    let total_sec = ((duration_frames + extra_frames) as f64) / (fps as f64);
    let sample_frames = (total_sec * (sr as f64)).round().max(1.0) as usize;
    let wav = WavAudio {
        sample_rate: sr,
        channels: ch,
        samples: vec![0.0f32; sample_frames * (ch as usize)],
    };
    if let Some(parent) = out_path.parent() {
        fs::create_dir_all(parent)
            .map_err(|e| format!("create dir {}: {e}", parent.display()))?;
    }
    write_wav_file(out_path, &wav, WavFormat::Pcm16)
        .map_err(|e| format!("write silent WAV {}: {e}", out_path.display()))?;
    Ok(out_path.to_path_buf())
}

/// Slices a speech WAV for `talk.py`'s speaking segment (`a`) and applies a linear tail fade-out
/// (`fade_out_ms`, default 20 ms) before writing PCM_16 WAV.
pub fn write_talk_speech_wav(
    src_wav_path: &Path,
    out_path: &Path,
    slice_start_frame: u32,
    last_loud_frame: u32,
    fps: u32,
    fade_out_ms: f32,
) -> Result<PathBuf, String> {
    if fps == 0 {
        return Err("fps must be >= 1".to_string());
    }
    let src = read_wav_file(src_wav_path)
        .map_err(|e| format!("read speech WAV {}: {e}", src_wav_path.display()))?;
    let ch = src.channels.max(1) as usize;
    let sr = src.sample_rate;
    let spf = (sr / fps) as usize;
    let total_frames_ch = src.samples.len() / ch;
    let start_sf = ((slice_start_frame as usize) * spf).min(total_frames_ch);
    let tail_pad = ((0.08 * (sr as f64)) as usize).max(1);
    let end_sf = (((last_loud_frame as usize) + 1) * spf + tail_pad).min(total_frames_ch);
    if end_sf <= start_sf {
        return Err("speech WAV slice is empty".to_string());
    }
    let mut sliced = src.samples[start_sf * ch..end_sf * ch].to_vec();
    let fade_frames = (((fade_out_ms.max(0.0) as f64) / 1000.0) * (sr as f64)).round() as usize;
    let slice_frames = sliced.len() / ch;
    let actual_fade = fade_frames.min(slice_frames);
    if actual_fade > 0 {
        let fade_start = slice_frames - actual_fade;
        let denom = actual_fade.saturating_sub(1).max(1) as f32;
        for i in 0..actual_fade {
            let gain = if actual_fade == 1 {
                0.0
            } else {
                1.0 - (i as f32) / denom
            };
            let base = (fade_start + i) * ch;
            for c in 0..ch {
                sliced[base + c] *= gain;
            }
        }
    }
    if let Some(parent) = out_path.parent() {
        fs::create_dir_all(parent)
            .map_err(|e| format!("create dir {}: {e}", parent.display()))?;
    }
    let out_wav = WavAudio {
        sample_rate: sr,
        channels: src.channels,
        samples: sliced,
    };
    write_wav_file(out_path, &out_wav, WavFormat::Pcm16)
        .map_err(|e| format!("write speech WAV {}: {e}", out_path.display()))?;
    Ok(out_path.to_path_buf())
}

/// Extracts exact frame `frame_idx` (0-based) from `video_path` as a PNG (`talk.py` handoff).
pub fn extract_segment_frame_png(
    video_path: &Path,
    frame_idx: u32,
    out_png: &Path,
) -> Result<PathBuf, String> {
    if !video_path.is_file() {
        return Err(format!("video not found: {}", video_path.display()));
    }
    let ffmpeg = find_ffmpeg_bin().map_err(|e| format!("locate ffmpeg: {e}"))?;
    if let Some(parent) = out_png.parent() {
        fs::create_dir_all(parent)
            .map_err(|e| format!("create dir {}: {e}", parent.display()))?;
    }
    let out = Command::new(&ffmpeg)
        .args([
            "-v",
            "error",
            "-y",
            "-i",
            &video_path.to_string_lossy(),
            "-vf",
            &format!("select=eq(n\\,{frame_idx})"),
            "-frames:v",
            "1",
            &out_png.to_string_lossy(),
        ])
        .output()
        .map_err(|e| format!("ffmpeg extract frame: {e}"))?;
    if !out.status.success() || !out_png.is_file() {
        return Err(format!(
            "ffmpeg extract frame {frame_idx} from {} failed: {}",
            video_path.display(),
            String::from_utf8_lossy(&out.stderr)
        ));
    }
    Ok(out_png.to_path_buf())
}

/// Slices a guide video starting at `start_frame` for `frame_count` frames (`talk.py` guide slice).
pub fn slice_guide_video_segment(
    guide_mp4: &Path,
    start_frame: u32,
    frame_count: u32,
    out_mp4: &Path,
) -> Result<PathBuf, String> {
    if !guide_mp4.is_file() {
        return Err(format!("guide video not found: {}", guide_mp4.display()));
    }
    if frame_count == 0 {
        return Err("frame_count must be >= 1".to_string());
    }
    let ffmpeg = find_ffmpeg_bin().map_err(|e| format!("locate ffmpeg: {e}"))?;
    if let Some(parent) = out_mp4.parent() {
        fs::create_dir_all(parent)
            .map_err(|e| format!("create dir {}: {e}", parent.display()))?;
    }
    let out = Command::new(&ffmpeg)
        .args([
            "-v",
            "error",
            "-y",
            "-i",
            &guide_mp4.to_string_lossy(),
            "-vf",
            &format!("select=gte(n\\,{start_frame}),setpts=N/24/TB"),
            "-r",
            "24",
            "-frames:v",
            &frame_count.to_string(),
            "-an",
            "-crf",
            "12",
            &out_mp4.to_string_lossy(),
        ])
        .output()
        .map_err(|e| format!("ffmpeg slice guide: {e}"))?;
    if !out.status.success() {
        return Err(format!(
            "ffmpeg slice guide {} failed: {}",
            guide_mp4.display(),
            String::from_utf8_lossy(&out.stderr)
        ));
    }
    Ok(out_mp4.to_path_buf())
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum SegmentFirstImage {
    File { path: String },
    FromPreviousSegmentLastUsedFrame { extracted_png: String },
}

fn default_fade_out_ms_u32() -> u32 {
    DEFAULT_SPEECH_FADE_OUT_MS as u32
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum SegmentVoice {
    File { path: String },
    GenerateSilenceWav {
        out_path: String,
        #[serde(default)]
        extra_frames: u32,
    },
    SliceSpeechWav {
        src_path: String,
        out_path: String,
        slice_start_frame: u32,
        last_loud_frame: u32,
        #[serde(default = "default_fade_out_ms_u32")]
        fade_out_ms: u32,
    },
    None,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SegmentGuideSlice {
    pub src_video: String,
    pub start_frame: u32,
    pub out_path: String,
}

fn default_steps() -> u32 {
    4
}
fn default_width() -> u32 {
    672
}
fn default_height() -> u32 {
    384
}

/// Single segment specification inside a [`SegmentedFilmPlan`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SegmentSpec {
    pub label: String,
    pub prompt: String,
    pub seed: u64,
    pub render_frames: u32,
    #[serde(default = "default_steps")]
    pub steps: u32,
    #[serde(default = "default_width")]
    pub width: u32,
    #[serde(default = "default_height")]
    pub height: u32,
    pub first_image: Option<SegmentFirstImage>,
    #[serde(default)]
    pub last_image: Option<String>,
    #[serde(default)]
    pub ref_images: Vec<String>,
    #[serde(default)]
    pub guide_video: Option<String>,
    #[serde(default)]
    pub guide_slice: Option<SegmentGuideSlice>,
    #[serde(default)]
    pub rain_guide_prompt: bool,
    pub voice: SegmentVoice,
    /// Inclusive start frame kept when stitching (`0` or `cut` for front-trim; `1` for overlap drop).
    pub trim_start: u32,
    /// Exclusive end frame kept when stitching (`render_frames` for front-trim; `used+lead` for tail-trim).
    pub trim_end: u32,
    /// Path where this segment's rendered MP4 is stored.
    pub part_video: String,
    /// Optional existing MP4 from an earlier seed to reuse verbatim (`OLD:SEED` partial re-render).
    #[serde(default)]
    pub reuse_from_video: Option<String>,
}

/// Unified multi-segment film assembly plan covering both `talk.py` (sequential frame handoff)
/// and `parts.py` / `g5_parts.py` / `myparts.py` / `parts3.py` / `rain2.py` (mid-pinned parts).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SegmentedFilmPlan {
    pub shot_id: String,
    pub target_frames: u32,
    #[serde(default = "default_fps")]
    pub fps: u32,
    pub segments: Vec<SegmentSpec>,
}

fn default_fps() -> u32 {
    DEFAULT_SEGMENT_FPS
}

fn norm_plan_key(raw: &str) -> String {
    let clean = raw.trim().replace('\\', "/");
    normalize_lexical_path(Path::new(&clean))
        .to_string_lossy()
        .replace('\\', "/")
}

impl SegmentedFilmPlan {
    pub fn validate(&self) -> Result<(), String> {
        if self.segments.is_empty() {
            return Err("segmented film plan must contain at least one segment".to_string());
        }
        if self.target_frames == 0 || self.fps == 0 {
            return Err("target_frames and fps must be >= 1".to_string());
        }
        let mut kept_sum = 0u32;
        let mut seen_parts: BTreeSet<String> = BTreeSet::new();
        let mut silence_lengths: BTreeMap<String, (u32, String)> = BTreeMap::new();

        for (idx, seg) in self.segments.iter().enumerate() {
            if seg.label.trim().is_empty() {
                return Err(format!("segment[{idx}] label must not be empty"));
            }
            if seg.prompt.trim().is_empty() {
                return Err(format!("segment '{}' prompt must not be empty", seg.label));
            }
            if seg.rain_guide_prompt {
                effective_segment_prompt(seg)?;
            }
            if !is_valid_h3_frame_count(seg.render_frames) {
                return Err(format!(
                    "segment '{}' render_frames {} does not satisfy 5 + 17k",
                    seg.label, seg.render_frames
                ));
            }
            if seg.steps != 4 && seg.steps != 8 && seg.steps != 20 {
                return Err(format!(
                    "segment '{}' steps must be 4, 8, or 20 (got {})",
                    seg.label, seg.steps
                ));
            }
            if seg.steps == 20 {
                if !seg.ref_images.is_empty() || seg.guide_video.is_some() || seg.guide_slice.is_some() {
                    return Err(format!(
                        "segment '{}' 20-step final mode does not support ref_images or guide_video/guide_slice",
                        seg.label
                    ));
                }
                if seg.first_image.is_none() {
                    return Err(format!(
                        "segment '{}' 20-step final mode requires first_image",
                        seg.label
                    ));
                }
                if matches!(seg.voice, SegmentVoice::None) {
                    return Err(format!(
                        "segment '{}' 20-step final mode requires voice audio",
                        seg.label
                    ));
                }
            }
            if seg.trim_start >= seg.trim_end || seg.trim_end > seg.render_frames {
                return Err(format!(
                    "segment '{}' invalid trim window [{}..{}) for render_frames={}",
                    seg.label, seg.trim_start, seg.trim_end, seg.render_frames
                ));
            }
            if seg.guide_video.is_some() && seg.guide_slice.is_some() {
                return Err(format!(
                    "segment '{}' cannot specify both guide_video and guide_slice",
                    seg.label
                ));
            }
            let part_key = norm_plan_key(&seg.part_video);
            if part_key.is_empty() || !seen_parts.insert(part_key) {
                return Err(format!(
                    "segment '{}' duplicates part_video '{}' with another segment",
                    seg.label, seg.part_video
                ));
            }
            if let SegmentVoice::GenerateSilenceWav {
                out_path,
                extra_frames,
            } = &seg.voice
            {
                let total_f = seg.render_frames.saturating_add(*extra_frames);
                let key = norm_plan_key(out_path);
                if let Some((prev_f, prev_lbl)) = silence_lengths.get(&key) {
                    if *prev_f != total_f {
                        return Err(format!(
                            "segments '{}' ({prev_f}f) and '{}' ({total_f}f) share silence WAV out_path '{}' with different lengths; use distinct per-length filenames",
                            prev_lbl, seg.label, out_path
                        ));
                    }
                } else {
                    silence_lengths.insert(key, (total_f, seg.label.clone()));
                }
            }
            if idx == 0
                && matches!(
                    seg.first_image,
                    Some(SegmentFirstImage::FromPreviousSegmentLastUsedFrame { .. })
                )
            {
                return Err(format!(
                    "first segment '{}' cannot use FromPreviousSegmentLastUsedFrame",
                    seg.label
                ));
            }
            if idx > 0 {
                let prev = &self.segments[idx - 1];
                let shares_seam_frame = match &seg.first_image {
                    Some(SegmentFirstImage::FromPreviousSegmentLastUsedFrame { .. }) => true,
                    Some(SegmentFirstImage::File { path }) => prev
                        .last_image
                        .as_deref()
                        .is_some_and(|lp| norm_plan_key(lp) == norm_plan_key(path)),
                    None => false,
                };
                if shares_seam_frame && seg.trim_start == 0 {
                    return Err(format!(
                        "segment '{}' shares seam frame with previous segment '{}': trim_start must be >= 1 to avoid duplicating the seam frame",
                        seg.label, prev.label
                    ));
                }
            }
            kept_sum = kept_sum.saturating_add(seg.trim_end - seg.trim_start);
        }
        if kept_sum != self.target_frames {
            return Err(format!(
                "segment kept frame sum ({kept_sum}) != plan target_frames ({})",
                self.target_frames
            ));
        }
        Ok(())
    }
}

