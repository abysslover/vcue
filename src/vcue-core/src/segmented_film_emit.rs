//! Batch job emission and side-file preparation (verified silence WAVs, sliced speech WAVs,
//! sliced guide videos, previous-segment handoff frames, and `reuse_from_video`) for
//! [`crate::segmented_film_assembly`].

use crate::segmented_film_assembly::{
    extract_segment_frame_png, slice_guide_video_segment, write_silent_wav, write_talk_speech_wav,
    SegmentFirstImage, SegmentVoice, SegmentedFilmPlan,
};
use crate::segmented_film_meta::{
    effective_segment_prompt, handoff_png_matches_frame, validate_plan_write_paths_no_conflicts,
    validate_safe_plan_write_path, verify_guide_slice_matches, verify_silent_wav_file,
    verify_speech_wav_matches_slice,
};
use crate::segmented_film_stitch::stitch_segmented_film;
use crate::v4_pipeline_backends::{resolve_workspace_path, slugify_id};
use serde::{Deserialize, Serialize};
use serde_json::{json, Map, Value};
use std::fs;
use std::path::Path;
use vcue_job::{build_film_graph, validate_compiled_comfy_graph, FilmGraphSpec, RenderBatchJob};
use vcue_splice::{find_ffmpeg_bin, probe_video_info};

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct EmitSegmentedJobsReport {
    pub jobs: Vec<RenderBatchJob>,
    pub prepared_side_files: Vec<String>,
    pub deferred_segments: Vec<String>,
    pub ready_to_stitch: bool,
    pub next_step: String,
}

fn rel_or_abs(workspace_dir: &Path, abs: &Path) -> String {
    abs.strip_prefix(workspace_dir)
        .map(|p| p.to_string_lossy().replace('\\', "/"))
        .unwrap_or_else(|_| abs.to_string_lossy().replace('\\', "/"))
}

/// Convenience wrapper returning only the immediately runnable [`RenderBatchJob`]s.
pub fn build_segmented_film_jobs(
    workspace_dir: &Path,
    plan: &SegmentedFilmPlan,
    generate_side_files: bool,
) -> Result<Vec<RenderBatchJob>, String> {
    plan_and_emit_segmented_film_jobs(workspace_dir, plan, generate_side_files).map(|r| r.jobs)
}

/// Validates plan write paths & input files, prepares side files (verified silent WAVs, sliced
/// speech WAVs, sliced guide videos, previous-segment handoff frames), handles `reuse_from_video`,
/// validates every segment's compiled ComfyUI graph (including node `97`), and emits ONLY the
/// segments whose prerequisites are ready right now (reporting deferred segments & next step).
pub fn plan_and_emit_segmented_film_jobs(
    workspace_dir: &Path,
    plan: &SegmentedFilmPlan,
    generate_side_files: bool,
) -> Result<EmitSegmentedJobsReport, String> {
    plan.validate()?;
    validate_plan_write_paths_no_conflicts(workspace_dir, plan, false)?;
    let ffmpeg = find_ffmpeg_bin().map_err(|e| format!("locate ffmpeg: {e}"))?;

    let mut jobs = Vec::new();
    let mut prepared_side_files = Vec::new();
    let mut deferred_segments = Vec::new();
    let mut all_parts_present = true;

    for (idx, seg) in plan.segments.iter().enumerate() {
        let part_abs = validate_safe_plan_write_path(
            workspace_dir,
            &seg.part_video,
            "mp4",
            &format!("segment '{}' part_video", seg.label),
            false,
        )?;
        let effective_prompt = effective_segment_prompt(seg)?;

        let mut part_ready = part_abs.is_file();
        if !part_ready {
            if let Some(ref reuse_src) = seg.reuse_from_video {
                let src_abs = resolve_workspace_path(workspace_dir, reuse_src);
                if !src_abs.is_file() {
                    return Err(format!(
                        "segment '{}' reuse_from_video not found: {}",
                        seg.label,
                        src_abs.display()
                    ));
                }
                let src_info = probe_video_info(&ffmpeg, &src_abs).map_err(|e| {
                    format!(
                        "ffprobe segment '{}' reuse_from_video ({}): {e}",
                        seg.label,
                        src_abs.display()
                    )
                })?;
                if src_info.frame_count != seg.render_frames {
                    return Err(format!(
                        "segment '{}' reuse_from_video has {} frames, expected render_frames={}",
                        seg.label, src_info.frame_count, seg.render_frames
                    ));
                }
                if generate_side_files {
                    if let Some(parent) = part_abs.parent() {
                        fs::create_dir_all(parent)
                            .map_err(|e| format!("create dir {}: {e}", parent.display()))?;
                    }
                    fs::copy(&src_abs, &part_abs).map_err(|e| {
                        format!(
                            "reuse segment '{}' {} -> {}: {e}",
                            seg.label,
                            src_abs.display(),
                            part_abs.display()
                        )
                    })?;
                    prepared_side_files.push(rel_or_abs(workspace_dir, &part_abs));
                }
                part_ready = true;
            }
        }

        if part_ready {
            // P1-2: even when a segment MP4 already exists or was reused, prepare any missing
            // declared side files (and verify existing ones) so `stitch` succeeds cleanly.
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
                    if abs.is_file() {
                        verify_silent_wav_file(&abs, seg.render_frames, *extra_frames, plan.fps)?;
                    } else if generate_side_files {
                        write_silent_wav(&abs, seg.render_frames, *extra_frames, plan.fps)?;
                        prepared_side_files.push(rel_or_abs(workspace_dir, &abs));
                    }
                }
                SegmentVoice::SliceSpeechWav {
                    src_path,
                    out_path,
                    slice_start_frame,
                    last_loud_frame,
                    fade_out_ms,
                } => {
                    let src_abs = resolve_workspace_path(workspace_dir, src_path);
                    let out_abs = validate_safe_plan_write_path(
                        workspace_dir,
                        out_path,
                        "wav",
                        &format!("segment '{}' voice.out_path", seg.label),
                        true,
                    )?;
                    if out_abs.is_file() && src_abs.is_file() {
                        verify_speech_wav_matches_slice(
                            &src_abs,
                            &out_abs,
                            *slice_start_frame,
                            *last_loud_frame,
                            plan.fps,
                            *fade_out_ms,
                        )?;
                    } else if !out_abs.is_file() && generate_side_files && src_abs.is_file() {
                        write_talk_speech_wav(
                            &src_abs,
                            &out_abs,
                            *slice_start_frame,
                            *last_loud_frame,
                            plan.fps,
                            *fade_out_ms as f32,
                        )?;
                        prepared_side_files.push(rel_or_abs(workspace_dir, &out_abs));
                    }
                }
                SegmentVoice::File { .. } | SegmentVoice::None => {}
            }
            if let Some(ref gs) = seg.guide_slice {
                let src_abs = resolve_workspace_path(workspace_dir, &gs.src_video);
                let out_abs = validate_safe_plan_write_path(
                    workspace_dir,
                    &gs.out_path,
                    "mp4",
                    &format!("segment '{}' guide_slice.out_path", seg.label),
                    true,
                )?;
                if out_abs.is_file() && src_abs.is_file() {
                    verify_guide_slice_matches(
                        &ffmpeg,
                        &src_abs,
                        &out_abs,
                        gs.start_frame,
                        seg.render_frames,
                    )?;
                } else if !out_abs.is_file() && generate_side_files && src_abs.is_file() {
                    slice_guide_video_segment(&src_abs, gs.start_frame, seg.render_frames, &out_abs)?;
                    prepared_side_files.push(rel_or_abs(workspace_dir, &out_abs));
                }
            }
            if let Some(SegmentFirstImage::FromPreviousSegmentLastUsedFrame { extracted_png }) =
                &seg.first_image
            {
                let ext_abs = validate_safe_plan_write_path(
                    workspace_dir,
                    extracted_png,
                    "png",
                    &format!("segment '{}' first_image.extracted_png", seg.label),
                    true,
                )?;
                if !ext_abs.is_file() && generate_side_files {
                    let prev = &plan.segments[idx - 1];
                    let prev_abs = resolve_workspace_path(workspace_dir, &prev.part_video);
                    if prev_abs.is_file() {
                        extract_segment_frame_png(&prev_abs, prev.trim_end - 1, &ext_abs)?;
                        prepared_side_files.push(rel_or_abs(workspace_dir, &ext_abs));
                    }
                }
            }
            continue;
        }

        all_parts_present = false;

        // Validate voice / side WAVs (including verifying existing silent WAV content & duration)
        let voice_path_opt: Option<String> = match &seg.voice {
            SegmentVoice::None => None,
            SegmentVoice::File { path } => {
                let abs = resolve_workspace_path(workspace_dir, path);
                if !abs.is_file() {
                    return Err(format!(
                        "segment '{}' voice WAV not found: {}",
                        seg.label,
                        abs.display()
                    ));
                }
                Some(abs.display().to_string())
            }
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
                if abs.is_file() {
                    verify_silent_wav_file(&abs, seg.render_frames, *extra_frames, plan.fps)?;
                } else if generate_side_files {
                    write_silent_wav(&abs, seg.render_frames, *extra_frames, plan.fps)?;
                    prepared_side_files.push(rel_or_abs(workspace_dir, &abs));
                }
                Some(abs.display().to_string())
            }
            SegmentVoice::SliceSpeechWav {
                src_path,
                out_path,
                slice_start_frame,
                last_loud_frame,
                fade_out_ms,
            } => {
                let src_abs = resolve_workspace_path(workspace_dir, src_path);
                if !src_abs.is_file() {
                    return Err(format!(
                        "segment '{}' voice.src_path not found: {}",
                        seg.label,
                        src_abs.display()
                    ));
                }
                let out_abs = validate_safe_plan_write_path(
                    workspace_dir,
                    out_path,
                    "wav",
                    &format!("segment '{}' voice.out_path", seg.label),
                    true,
                )?;
                if out_abs.is_file() {
                    verify_speech_wav_matches_slice(
                        &src_abs,
                        &out_abs,
                        *slice_start_frame,
                        *last_loud_frame,
                        plan.fps,
                        *fade_out_ms,
                    )?;
                } else if generate_side_files {
                    write_talk_speech_wav(
                        &src_abs,
                        &out_abs,
                        *slice_start_frame,
                        *last_loud_frame,
                        plan.fps,
                        *fade_out_ms as f32,
                    )?;
                    prepared_side_files.push(rel_or_abs(workspace_dir, &out_abs));
                }
                Some(out_abs.display().to_string())
            }
        };

        // Check static inputs exist & guide video matches render_frames
        let last_str = match &seg.last_image {
            Some(p) => {
                let abs = resolve_workspace_path(workspace_dir, p);
                if !abs.is_file() {
                    return Err(format!(
                        "segment '{}' last_image not found: {}",
                        seg.label,
                        abs.display()
                    ));
                }
                Some(abs.display().to_string())
            }
            None => None,
        };
        let mut refs_str = Vec::with_capacity(seg.ref_images.len());
        for (ri, p) in seg.ref_images.iter().enumerate() {
            let abs = resolve_workspace_path(workspace_dir, p);
            if !abs.is_file() {
                return Err(format!(
                    "segment '{}' ref_images[{ri}] not found: {}",
                    seg.label,
                    abs.display()
                ));
            }
            refs_str.push(abs.display().to_string());
        }
        let guide_str = if let Some(ref p) = seg.guide_video {
            let abs = resolve_workspace_path(workspace_dir, p);
            if !abs.is_file() {
                return Err(format!(
                    "segment '{}' guide_video not found: {}",
                    seg.label,
                    abs.display()
                ));
            }
            let g_info = probe_video_info(&ffmpeg, &abs).map_err(|e| {
                format!(
                    "ffprobe segment '{}' guide_video ({}): {e}",
                    seg.label,
                    abs.display()
                )
            })?;
            if g_info.frame_count != seg.render_frames {
                return Err(format!(
                    "segment '{}' guide_video has {} frames, expected render_frames={}",
                    seg.label, g_info.frame_count, seg.render_frames
                ));
            }
            Some(abs.display().to_string())
        } else if let Some(ref gs) = seg.guide_slice {
            let src_abs = resolve_workspace_path(workspace_dir, &gs.src_video);
            if !src_abs.is_file() {
                return Err(format!(
                    "segment '{}' guide_slice.src_video not found: {}",
                    seg.label,
                    src_abs.display()
                ));
            }
            let src_info = probe_video_info(&ffmpeg, &src_abs).map_err(|e| {
                format!(
                    "ffprobe segment '{}' guide_slice.src_video ({}): {e}",
                    seg.label,
                    src_abs.display()
                )
            })?;
            if gs.start_frame.saturating_add(seg.render_frames) > src_info.frame_count {
                return Err(format!(
                    "segment '{}' guide_slice [{}..{}) exceeds source video frames ({})",
                    seg.label,
                    gs.start_frame,
                    gs.start_frame.saturating_add(seg.render_frames),
                    src_info.frame_count
                ));
            }
            let out_abs = validate_safe_plan_write_path(
                workspace_dir,
                &gs.out_path,
                "mp4",
                &format!("segment '{}' guide_slice.out_path", seg.label),
                true,
            )?;
            if out_abs.is_file() {
                verify_guide_slice_matches(
                    &ffmpeg,
                    &src_abs,
                    &out_abs,
                    gs.start_frame,
                    seg.render_frames,
                )?;
            } else if generate_side_files {
                slice_guide_video_segment(&src_abs, gs.start_frame, seg.render_frames, &out_abs)?;
                prepared_side_files.push(rel_or_abs(workspace_dir, &out_abs));
            }
            Some(out_abs.display().to_string())
        } else {
            None
        };

        // Resolve first_image: extract handoff frame if prev part exists, else defer cleanly
        let first_str = match &seg.first_image {
            None => None,
            Some(SegmentFirstImage::File { path }) => {
                let abs = resolve_workspace_path(workspace_dir, path);
                if !abs.is_file() {
                    return Err(format!(
                        "segment '{}' first_image not found: {}",
                        seg.label,
                        abs.display()
                    ));
                }
                Some(abs.display().to_string())
            }
            Some(SegmentFirstImage::FromPreviousSegmentLastUsedFrame { extracted_png }) => {
                let ext_abs = validate_safe_plan_write_path(
                    workspace_dir,
                    extracted_png,
                    "png",
                    &format!("segment '{}' first_image.extracted_png", seg.label),
                    true,
                )?;
                let prev = &plan.segments[idx - 1];
                let prev_abs = resolve_workspace_path(workspace_dir, &prev.part_video);
                if !prev_abs.is_file() {
                    deferred_segments.push(seg.label.clone());
                    continue;
                }
                let prev_info = probe_video_info(&ffmpeg, &prev_abs).map_err(|e| {
                    format!(
                        "ffprobe previous segment '{}' ({}): {e}",
                        prev.label,
                        prev_abs.display()
                    )
                })?;
                if prev_info.frame_count != prev.render_frames {
                    return Err(format!(
                        "previous segment '{}' has {} frames, expected render_frames={}",
                        prev.label, prev_info.frame_count, prev.render_frames
                    ));
                }
                let handoff_idx = prev.trim_end - 1;
                if ext_abs.is_file() {
                    // P2-2: never silently overwrite an existing image whose pixels differ!
                    if !handoff_png_matches_frame(&ffmpeg, &prev_abs, handoff_idx, &ext_abs)? {
                        return Err(format!(
                            "refused: existing extracted_png '{}' does not match previous segment '{}' frame {}; refusing to overwrite existing image",
                            ext_abs.display(),
                            prev.label,
                            handoff_idx
                        ));
                    }
                } else if generate_side_files {
                    extract_segment_frame_png(&prev_abs, handoff_idx, &ext_abs)?;
                    prepared_side_files.push(rel_or_abs(workspace_dir, &ext_abs));
                }
                Some(ext_abs.display().to_string())
            }
        };

        // Compile & validate ComfyUI graph (enforces <=5 refs, node 97 audio conditioning, etc.)
        let graph_spec = FilmGraphSpec {
            prompt: effective_prompt.clone(),
            seed: seg.seed,
            width: seg.width,
            height: seg.height,
            frames: seg.render_frames,
            steps: seg.steps,
            first_image: first_str.as_ref().map(|_| "first.png".to_string()),
            last_image: last_str.as_ref().map(|_| "last.png".to_string()),
            guide_video: guide_str.as_ref().map(|_| "guide.mp4".to_string()),
            ref_images: (0..refs_str.len()).map(|i| format!("ref_{i}.png")).collect(),
            voice_audio: voice_path_opt.as_ref().map(|_| "voice.wav".to_string()),
            filename_prefix: format!(
                "vcue_seg_{}_{}",
                slugify_id(&plan.shot_id),
                slugify_id(&seg.label)
            ),
        };
        let graph = build_film_graph(&graph_spec).map_err(|e| e.to_string())?;
        validate_compiled_comfy_graph(&graph).map_err(|e| e.to_string())?;
        if voice_path_opt.is_some() && graph.get("97").is_none() {
            return Err(format!(
                "internal error: segment '{}' with voice/silence WAV missing node 97 audio conditioning",
                seg.label
            ));
        }

        let mut args = Map::new();
        args.insert("prompt".to_string(), json!(effective_prompt));
        args.insert("seed".to_string(), json!(seg.seed));
        args.insert("w".to_string(), json!(seg.width));
        args.insert("h".to_string(), json!(seg.height));
        args.insert("n".to_string(), json!(seg.render_frames));
        args.insert("steps".to_string(), json!(seg.steps));
        if let Some(f) = first_str {
            args.insert("first".to_string(), json!(f));
        }
        if let Some(l) = last_str {
            args.insert("last".to_string(), json!(l));
        }
        if !refs_str.is_empty() {
            args.insert("refs".to_string(), json!(refs_str));
        }
        if let Some(g) = guide_str {
            args.insert("guide".to_string(), json!(g));
        }
        if let Some(v) = voice_path_opt {
            args.insert("voice".to_string(), json!(v));
        }

        jobs.push(RenderBatchJob {
            out: seg.part_video.clone(),
            make: "film".to_string(),
            args: Value::Object(args),
            shot_id: None,
            tier: None,
            select: true,
        });
    }

    // P1-2: `ready_to_stitch` MUST match `stitch`'s exact preflight checks!
    let stitch_check = if all_parts_present && jobs.is_empty() && deferred_segments.is_empty() {
        let probe_out = workspace_dir.join("_vcue_stitch_preflight_probe.mp4");
        stitch_segmented_film(workspace_dir, plan, &probe_out, true).map(|_| ())
    } else {
        Err(String::new())
    };
    let ready_to_stitch = stitch_check.is_ok();
    let next_step = if ready_to_stitch {
        format!(
            "All segment videos exist; run: vcue assemble-segments --mode stitch --plan <plan.json> --out <out.mp4> --shot {}",
            plan.shot_id
        )
    } else if all_parts_present && jobs.is_empty() && deferred_segments.is_empty() {
        let reason = stitch_check.err().unwrap_or_default();
        format!("Not ready to stitch: {reason}")
    } else if !deferred_segments.is_empty() {
        format!(
            "Run render-batch-queue on the emitted {} job(s), then re-run assemble-segments --mode emit-jobs to extract handoff frame(s) and emit deferred segment(s): {}",
            jobs.len(),
            deferred_segments.join(", ")
        )
    } else {
        format!(
            "Run render-batch-queue on the emitted {} job(s), then run assemble-segments --mode stitch --plan <plan.json> --out <out.mp4> --shot {}",
            jobs.len(),
            plan.shot_id
        )
    };

    Ok(EmitSegmentedJobsReport {
        jobs,
        prepared_side_files,
        deferred_segments,
        ready_to_stitch,
        next_step,
    })
}
