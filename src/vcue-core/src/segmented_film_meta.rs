//! Metadata verification, silent-WAV content/duration verification, prompt rain-guide
//! injection, and write-path safety checks for [`crate::segmented_film_assembly`].

use crate::segmented_film_assembly::{
    extract_segment_frame_png, slice_guide_video_segment, write_talk_speech_wav, SegmentFirstImage,
    SegmentSpec, SegmentVoice, SegmentedFilmPlan,
};
use crate::still_image_correction::{absolutize_lexical_path, normalize_lexical_path};
use crate::v4_pipeline_backends::resolve_workspace_path;
use serde_json::Value;
use std::collections::BTreeMap;
use std::fs;
use std::path::{Component, Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicU64, Ordering};
use vcue_audio::read_wav_file;
use vcue_model::{sha256_bytes, sha256_file};
use vcue_splice::{inject_rain_guide_prompt, probe_video_info};

/// Embedded ComfyUI graph metadata extracted from a rendered segment MP4 via `ffprobe`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProbedComfySegmentMeta {
    pub seed: Option<u64>,
    pub prompt: Option<String>,
    pub length: Option<u32>,
}

/// Computes the effective prompt for a segment (applying [`inject_rain_guide_prompt`] when
/// `seg.rain_guide_prompt == true`).
pub fn effective_segment_prompt(seg: &SegmentSpec) -> Result<String, String> {
    if seg.rain_guide_prompt {
        inject_rain_guide_prompt(&seg.prompt)
            .map_err(|e| format!("segment '{}' rain_guide_prompt: {e}", seg.label))
    } else {
        Ok(seg.prompt.clone())
    }
}

fn canonicalize_deepest_ancestor(abs_path: &Path) -> PathBuf {
    let mut tail = Vec::new();
    let mut cur = abs_path;
    loop {
        if let Ok(canon) = fs::canonicalize(cur) {
            let mut out = canon;
            for part in tail.iter().rev() {
                out.push(part);
            }
            return normalize_lexical_path(&out);
        }
        if let Some(name) = cur.file_name() {
            tail.push(name.to_os_string());
        } else {
            return normalize_lexical_path(abs_path);
        }
        match cur.parent() {
            Some(p) if !p.as_os_str().is_empty() => cur = p,
            _ => return normalize_lexical_path(abs_path),
        }
    }
}

fn check_plan_write_under_ws(
    ws_ref: &Path,
    candidate: &Path,
    label: &str,
    allow_work_dir: bool,
) -> Result<(), String> {
    if candidate == ws_ref {
        return Err(format!(
            "refused: {label} '{}' cannot target the workspace directory itself",
            candidate.display()
        ));
    }
    let Ok(rel) = candidate.strip_prefix(ws_ref) else {
        return Err(format!(
            "refused: {label} '{}' escapes workspace root '{}'",
            candidate.display(),
            ws_ref.display()
        ));
    };
    let mut comps = rel.components();
    let Some(first) = comps.next() else {
        return Err(format!(
            "refused: {label} '{}' cannot target the workspace root",
            candidate.display()
        ));
    };
    if let Component::Normal(seg) = first {
        let seg_str = seg.to_string_lossy();
        if seg_str.eq_ignore_ascii_case("media") {
            return Err(format!(
                "refused: {label} '{}' targets protected workspace directory 'media/'",
                candidate.display()
            ));
        }
        if seg_str.eq_ignore_ascii_case("work") && !allow_work_dir {
            return Err(format!(
                "refused: {label} '{}' targets protected workspace directory 'work/'",
                candidate.display()
            ));
        }
    }
    if let Some(fname) = candidate.file_name().and_then(|s| s.to_str()) {
        let lower = fname.to_ascii_lowercase();
        if lower.starts_with("vcue_") {
            return Err(format!(
                "refused: {label} '{}' targets protected workspace file 'vcue_*'",
                candidate.display()
            ));
        }
        if allow_work_dir
            && (lower.starts_with("render_batch_")
                || lower.starts_with("live_gpu_")
                || lower.starts_with("segment_provenance_"))
        {
            return Err(format!(
                "refused: {label} '{}' targets protected runtime state file '{}'",
                candidate.display(),
                fname
            ));
        }
    }
    Ok(())
}

/// Validates a write target declared inside a `SegmentedFilmPlan` (`part_video`, `out_path`,
/// `extracted_png`, `guide_slice.out_path`):
/// - Must end with `.{expected_ext}` (case-insensitive).
/// - Must stay strictly inside `workspace_dir` (lexical + canonicalized deepest ancestor).
/// - Must NEVER target `media/`, `vcue_*`, or protected `work/` runtime files (`part_video` also
///   forbids `work/`).
/// - Does NOT forbid already-existing paths so multi-wave `emit-jobs` and verified silence reuse
///   work cleanly.
pub fn validate_safe_plan_write_path(
    workspace_dir: &Path,
    raw: &str,
    expected_ext: &str,
    label: &str,
    allow_work_dir: bool,
) -> Result<PathBuf, String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err(format!("refused: {label} must not be empty"));
    }
    let ws_abs = absolutize_lexical_path(workspace_dir);
    let raw_p = Path::new(trimmed);
    let dest_abs = if raw_p.is_absolute() {
        normalize_lexical_path(raw_p)
    } else {
        normalize_lexical_path(&ws_abs.join(raw_p))
    };

    let ext_ok = dest_abs
        .extension()
        .and_then(|e| e.to_str())
        .map(|e| e.eq_ignore_ascii_case(expected_ext))
        .unwrap_or(false);
    if !ext_ok {
        return Err(format!(
            "refused: {label} '{}' must end with '.{expected_ext}'",
            trimmed
        ));
    }
    check_plan_write_under_ws(&ws_abs, &dest_abs, label, allow_work_dir)?;
    let dest_canon = canonicalize_deepest_ancestor(&dest_abs);
    if let Ok(ws_canon) = fs::canonicalize(&ws_abs) {
        check_plan_write_under_ws(&ws_canon, &dest_canon, label, allow_work_dir)?;
    }
    Ok(dest_abs)
}

/// Verifies an existing WAV file is digitally silent (`max_abs <= 1e-4`) and matches the
/// expected duration `(expected_frames + extra_frames) / fps` within half a frame.
pub fn verify_silent_wav_file(
    path: &Path,
    expected_frames: u32,
    extra_frames: u32,
    fps: u32,
) -> Result<(), String> {
    if expected_frames == 0 || fps == 0 {
        return Err("silent WAV verification requires expected_frames >= 1 and fps >= 1".into());
    }
    let wav = read_wav_file(path)
        .map_err(|e| format!("invalid existing silent WAV '{}': {e}", path.display()))?;
    let max_abs = wav
        .samples
        .iter()
        .fold(0.0f32, |acc, &s| acc.max(s.abs()));
    if max_abs > 1e-4 {
        return Err(format!(
            "refused: existing file at '{}' is NOT silent (max amplitude {:.5}); refusing to use it for silent segment",
            path.display(),
            max_abs
        ));
    }
    let ch = wav.channels.max(1) as usize;
    let sr = wav.sample_rate.max(1) as f64;
    let actual_secs = (wav.samples.len() / ch) as f64 / sr;
    let expected_secs = ((expected_frames + extra_frames) as f64) / (fps as f64);
    let tol_secs = 0.5 / (fps as f64);
    if (actual_secs - expected_secs).abs() > tol_secs {
        return Err(format!(
            "refused: existing silent WAV '{}' has duration {:.3}s, expected {:.3}s ({}+{} frames @ {}fps); use a distinct per-length path or remove the stale file",
            path.display(),
            actual_secs,
            expected_secs,
            expected_frames,
            extra_frames,
            fps
        ));
    }
    Ok(())
}

fn unique_verify_temp_path(tag: &str, ext: &str) -> PathBuf {
    static SEQ: AtomicU64 = AtomicU64::new(1);
    let seq = SEQ.fetch_add(1, Ordering::Relaxed);
    std::env::temp_dir().join(format!(
        "vcue_seg_verify_{tag}_{}_{seq}.{ext}",
        std::process::id()
    ))
}

fn hash_decoded_media_raw(ffmpeg_bin: &Path, path: &Path, pix_fmt: &str) -> Result<String, String> {
    let out = Command::new(ffmpeg_bin)
        .args([
            "-v",
            "error",
            "-i",
            &path.to_string_lossy(),
            "-f",
            "rawvideo",
            "-pix_fmt",
            pix_fmt,
            "-",
        ])
        .output()
        .map_err(|e| format!("spawn ffmpeg decode {}: {e}", path.display()))?;
    if !out.status.success() || out.stdout.is_empty() {
        return Err(format!(
            "ffmpeg decode {} failed: {}",
            path.display(),
            String::from_utf8_lossy(&out.stderr)
        ));
    }
    Ok(sha256_bytes(&out.stdout))
}

/// Verifies an existing sliced speech WAV matches the exact requested slice parameters.
pub(crate) fn verify_speech_wav_matches_slice(
    src_abs: &Path,
    existing_out_abs: &Path,
    slice_start_frame: u32,
    last_loud_frame: u32,
    fps: u32,
    fade_out_ms: u32,
) -> Result<(), String> {
    let tmp = unique_verify_temp_path("speech", "wav");
    let gen_res = write_talk_speech_wav(
        src_abs,
        &tmp,
        slice_start_frame,
        last_loud_frame,
        fps,
        fade_out_ms as f32,
    );
    if let Err(e) = gen_res {
        let _ = fs::remove_file(&tmp);
        return Err(e);
    }
    let expected_sha = sha256_file(&tmp);
    let _ = fs::remove_file(&tmp);
    let expected_sha = expected_sha.map_err(|e| format!("hash expected speech WAV: {e}"))?;
    let actual_sha = sha256_file(existing_out_abs)
        .map_err(|e| format!("hash existing speech WAV '{}': {e}", existing_out_abs.display()))?;
    if actual_sha != expected_sha {
        return Err(format!(
            "refused: existing speech WAV '{}' does not match requested slice [{}..{}] from '{}'; remove the stale file or use a distinct out_path",
            existing_out_abs.display(),
            slice_start_frame,
            last_loud_frame,
            src_abs.display()
        ));
    }
    Ok(())
}

/// Verifies an existing sliced guide video matches `render_frames` and decoded pixels of the
/// requested `[start_frame..start_frame+render_frames)` slice from `src_abs`.
pub(crate) fn verify_guide_slice_matches(
    ffmpeg_bin: &Path,
    src_abs: &Path,
    existing_out_abs: &Path,
    start_frame: u32,
    render_frames: u32,
) -> Result<(), String> {
    let info = probe_video_info(ffmpeg_bin, existing_out_abs).map_err(|e| {
        format!(
            "ffprobe existing guide_slice '{}': {e}",
            existing_out_abs.display()
        )
    })?;
    if info.frame_count != render_frames {
        return Err(format!(
            "refused: existing guide_slice '{}' has {} frames, expected render_frames={}; remove the stale file or use a distinct out_path",
            existing_out_abs.display(),
            info.frame_count,
            render_frames
        ));
    }
    let tmp = unique_verify_temp_path("guide", "mp4");
    let slice_res = slice_guide_video_segment(src_abs, start_frame, render_frames, &tmp);
    if let Err(e) = slice_res {
        let _ = fs::remove_file(&tmp);
        return Err(e);
    }
    let expected_hash = hash_decoded_media_raw(ffmpeg_bin, &tmp, "yuv420p");
    let _ = fs::remove_file(&tmp);
    let expected_hash = expected_hash?;
    let actual_hash = hash_decoded_media_raw(ffmpeg_bin, existing_out_abs, "yuv420p")?;
    if actual_hash != expected_hash {
        return Err(format!(
            "refused: existing guide_slice '{}' differs from requested slice [{}..{}) of '{}'; remove the stale file or use a distinct out_path",
            existing_out_abs.display(),
            start_frame,
            start_frame.saturating_add(render_frames),
            src_abs.display()
        ));
    }
    Ok(())
}

/// Returns `Ok(true)` if `existing_png_abs` has identical RGB24 pixels to `prev_part_abs[frame_idx]`.
pub(crate) fn handoff_png_matches_frame(
    ffmpeg_bin: &Path,
    prev_part_abs: &Path,
    frame_idx: u32,
    existing_png_abs: &Path,
) -> Result<bool, String> {
    let tmp = unique_verify_temp_path("handoff", "png");
    let ext_res = extract_segment_frame_png(prev_part_abs, frame_idx, &tmp);
    if let Err(e) = ext_res {
        let _ = fs::remove_file(&tmp);
        return Err(e);
    }
    let expected_hash = hash_decoded_media_raw(ffmpeg_bin, &tmp, "rgb24");
    let _ = fs::remove_file(&tmp);
    let expected_hash = expected_hash?;
    let actual_hash = hash_decoded_media_raw(ffmpeg_bin, existing_png_abs, "rgb24")?;
    Ok(actual_hash == expected_hash)
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum PlanWriteSpec {
    PartVideo(String),
    SilenceWav {
        total_frames: u32,
        fps: u32,
    },
    SpeechWav {
        src_abs: PathBuf,
        slice_start_frame: u32,
        last_loud_frame: u32,
        fade_out_ms: u32,
        fps: u32,
    },
    GuideSlice {
        src_abs: PathBuf,
        start_frame: u32,
        render_frames: u32,
    },
    ExtractedPng {
        prev_part_abs: PathBuf,
        handoff_idx: u32,
    },
}

/// Validates EVERY write target in `plan` using normalized absolute paths and rejects any
/// overlapping write paths with different content/kind (`part_video`, silence WAV, speech WAV,
/// `guide_slice`, `extracted_png`), catching aliases such as `parts/a.mp4` vs `./parts/a.mp4`.
pub(crate) fn validate_plan_write_paths_no_conflicts(
    workspace_dir: &Path,
    plan: &SegmentedFilmPlan,
) -> Result<(), String> {
    let mut claims: BTreeMap<PathBuf, (PlanWriteSpec, String)> = BTreeMap::new();
    let mut register = |path: PathBuf, spec: PlanWriteSpec, owner: String| -> Result<(), String> {
        let key = canonicalize_deepest_ancestor(&path);
        if let Some((prev_spec, prev_owner)) = claims.get(&key) {
            if prev_spec != &spec {
                return Err(format!(
                    "refused: write path collision at '{}' between {prev_owner} and {owner} (different content/kind); use distinct filenames",
                    path.display()
                ));
            }
        } else {
            claims.insert(key, (spec, owner));
        }
        Ok(())
    };

    for (idx, seg) in plan.segments.iter().enumerate() {
        let part_abs = validate_safe_plan_write_path(
            workspace_dir,
            &seg.part_video,
            "mp4",
            &format!("segment '{}' part_video", seg.label),
            false,
        )?;
        register(
            part_abs,
            PlanWriteSpec::PartVideo(seg.label.clone()),
            format!("segment '{}' part_video", seg.label),
        )?;
        match &seg.voice {
            SegmentVoice::GenerateSilenceWav {
                out_path,
                extra_frames,
            } => {
                let abs = validate_safe_plan_write_path(
                    workspace_dir,
                    out_path,
                    "wav",
                    &format!("segment '{}' voice.out_path", seg.label),
                    true,
                )?;
                register(
                    abs,
                    PlanWriteSpec::SilenceWav {
                        total_frames: seg.render_frames.saturating_add(*extra_frames),
                        fps: plan.fps,
                    },
                    format!("segment '{}' silence WAV", seg.label),
                )?;
            }
            SegmentVoice::SliceSpeechWav {
                src_path,
                out_path,
                slice_start_frame,
                last_loud_frame,
                fade_out_ms,
            } => {
                let abs = validate_safe_plan_write_path(
                    workspace_dir,
                    out_path,
                    "wav",
                    &format!("segment '{}' voice.out_path", seg.label),
                    true,
                )?;
                let src_abs =
                    canonicalize_deepest_ancestor(&resolve_workspace_path(workspace_dir, src_path));
                register(
                    abs,
                    PlanWriteSpec::SpeechWav {
                        src_abs,
                        slice_start_frame: *slice_start_frame,
                        last_loud_frame: *last_loud_frame,
                        fade_out_ms: *fade_out_ms,
                        fps: plan.fps,
                    },
                    format!("segment '{}' speech WAV", seg.label),
                )?;
            }
            SegmentVoice::File { .. } | SegmentVoice::None => {}
        }
        if let Some(ref gs) = seg.guide_slice {
            let abs = validate_safe_plan_write_path(
                workspace_dir,
                &gs.out_path,
                "mp4",
                &format!("segment '{}' guide_slice.out_path", seg.label),
                true,
            )?;
            let src_abs =
                canonicalize_deepest_ancestor(&resolve_workspace_path(workspace_dir, &gs.src_video));
            register(
                abs,
                PlanWriteSpec::GuideSlice {
                    src_abs,
                    start_frame: gs.start_frame,
                    render_frames: seg.render_frames,
                },
                format!("segment '{}' guide_slice", seg.label),
            )?;
        }
        if let Some(SegmentFirstImage::FromPreviousSegmentLastUsedFrame { extracted_png }) =
            &seg.first_image
        {
            let abs = validate_safe_plan_write_path(
                workspace_dir,
                extracted_png,
                "png",
                &format!("segment '{}' first_image.extracted_png", seg.label),
                true,
            )?;
            let prev = &plan.segments[idx - 1];
            let prev_abs = canonicalize_deepest_ancestor(&resolve_workspace_path(
                workspace_dir,
                &prev.part_video,
            ));
            register(
                abs,
                PlanWriteSpec::ExtractedPng {
                    prev_part_abs: prev_abs,
                    handoff_idx: prev.trim_end - 1,
                },
                format!("segment '{}' extracted_png", seg.label),
            )?;
        }
    }
    Ok(())
}

fn ffprobe_bin_from_ffmpeg(ffmpeg_bin: &Path) -> PathBuf {
    let sibling = ffmpeg_bin.with_file_name("ffprobe");
    if sibling.is_file() {
        sibling
    } else {
        PathBuf::from("ffprobe")
    }
}

fn parse_prompt_graph_value(graph: &Value) -> Option<ProbedComfySegmentMeta> {
    let nodes = graph.as_object()?;
    let mut seed: Option<u64> = None;
    let mut prompt: Option<String> = None;
    let mut length: Option<u32> = None;

    for node in nodes.values() {
        let ct = node
            .get("class_type")
            .and_then(Value::as_str)
            .unwrap_or("");
        let Some(inputs) = node.get("inputs").and_then(Value::as_object) else {
            continue;
        };
        if seed.is_none() {
            if let Some(s) = inputs
                .get("noise_seed")
                .or_else(|| inputs.get("seed"))
                .and_then(Value::as_u64)
            {
                seed = Some(s);
            }
        }
        let is_video_gen = ct.contains("MiniMaxH3")
            || ct.contains("ReferenceToVideo")
            || ct.contains("FirstLast");
        if is_video_gen {
            if prompt.is_none() {
                if let Some(p) = inputs
                    .get("prompt")
                    .or_else(|| inputs.get("text"))
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                {
                    prompt = Some(p.to_string());
                }
            }
            if length.is_none() {
                if let Some(l) = inputs
                    .get("length")
                    .or_else(|| inputs.get("video_length"))
                    .and_then(Value::as_u64)
                    .and_then(|v| u32::try_from(v).ok())
                {
                    length = Some(l);
                }
            }
        }
    }

    if prompt.is_none() {
        for node in nodes.values() {
            let ct = node
                .get("class_type")
                .and_then(Value::as_str)
                .unwrap_or("");
            if !ct.contains("CLIPTextEncode") {
                continue;
            }
            if let Some(p) = node
                .get("inputs")
                .and_then(|i| i.get("text").or_else(|| i.get("prompt")))
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
            {
                prompt = Some(p.to_string());
                break;
            }
        }
    }

    if seed.is_none() && prompt.is_none() && length.is_none() {
        None
    } else {
        Some(ProbedComfySegmentMeta {
            seed,
            prompt,
            length,
        })
    }
}

/// Probes an MP4's container format tags for an embedded ComfyUI prompt graph (`prompt` or
/// `comment` JSON) and extracts `(seed, prompt, length)`. Returns `Ok(None)` when the MP4 has no
/// embedded ComfyUI graph.
pub fn probe_comfy_mp4_metadata(
    ffmpeg_bin: &Path,
    mp4_path: &Path,
) -> Result<Option<ProbedComfySegmentMeta>, String> {
    let ffprobe = ffprobe_bin_from_ffmpeg(ffmpeg_bin);
    let out = Command::new(&ffprobe)
        .args([
            "-v",
            "error",
            "-show_entries",
            "format_tags",
            "-of",
            "json",
            &mp4_path.to_string_lossy(),
        ])
        .output()
        .map_err(|e| format!("spawn ffprobe for {}: {e}", mp4_path.display()))?;
    if !out.status.success() {
        return Ok(None);
    }
    let root: Value = match serde_json::from_slice(&out.stdout) {
        Ok(v) => v,
        Err(_) => return Ok(None),
    };
    let Some(tags) = root
        .get("format")
        .and_then(|f| f.get("tags"))
        .and_then(Value::as_object)
    else {
        return Ok(None);
    };

    for (k, v) in tags {
        let kl = k.to_ascii_lowercase();
        let Some(raw) = v.as_str() else {
            continue;
        };
        if kl == "prompt" {
            if let Ok(parsed) = serde_json::from_str::<Value>(raw) {
                if let Some(meta) = parse_prompt_graph_value(&parsed) {
                    return Ok(Some(meta));
                }
            }
        } else if kl == "comment" {
            if let Ok(parsed) = serde_json::from_str::<Value>(raw) {
                if let Some(inner) = parsed.get("prompt") {
                    let graph_val = match inner {
                        Value::String(s) => serde_json::from_str::<Value>(s).ok(),
                        other => Some(other.clone()),
                    };
                    if let Some(gv) = graph_val {
                        if let Some(meta) = parse_prompt_graph_value(&gv) {
                            return Ok(Some(meta));
                        }
                    }
                } else if let Some(meta) = parse_prompt_graph_value(&parsed) {
                    return Ok(Some(meta));
                }
            }
        }
    }
    Ok(None)
}
