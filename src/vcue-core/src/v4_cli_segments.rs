//! CLI handlers for `vcue rain-guide` (`streaks.py` / `rain2.py`) and
//! `vcue assemble-segments` (`talk.py` / `parts.py` family).

use crate::commands::{CommandOutcome, DispatchOptions};
use crate::segmented_film_assembly::{
    detect_speech_frame_span, plan_and_emit_segmented_film_jobs,
    plan_talk_segment_bounds_with_overrides, plan_two_part_mid_pin_trims,
    register_stitched_segmented_take, stitch_segmented_film, SegmentedFilmPlan,
    DEFAULT_SEGMENT_FPS, DEFAULT_SPEECH_RMS_THRESHOLD,
};
use crate::segmented_film_stitch::preflight_shot_for_stitch;
use crate::still_image_correction::{
    absolutize_lexical_path, validate_safe_user_output_path, write_bytes_create_new,
};
use crate::v4_pipeline_backends::resolve_workspace_path;
use serde_json::{json, Value};
use std::fs;
use std::path::{Path, PathBuf};
use vcue_model::QualityTier;
use vcue_splice::{
    generate_rain_guide_mp4, inject_rain_guide_prompt, RainGuideBase, RainGuideConfig,
    DEFAULT_RAIN_ALPHA, DEFAULT_RAIN_GUIDE_FPS, DEFAULT_RAIN_GUIDE_HEIGHT,
    DEFAULT_RAIN_GUIDE_WIDTH, DEFAULT_RAIN_SEED, DEFAULT_RAIN_STREAK_COUNT,
};

fn validate_known_keys(args: &Value, allowed: &[&str]) -> Result<(), String> {
    if let Some(map) = args.as_object() {
        for key in map.keys() {
            if !allowed.contains(&key.as_str()) {
                return Err(format!("unknown flag '--{}'", key.replace('_', "-")));
            }
        }
    }
    Ok(())
}

fn parse_str_opt(args: &Value, key: &str, flag: &str) -> Result<Option<String>, String> {
    let Some(val) = args.get(key) else {
        return Ok(None);
    };
    let s = match val {
        Value::String(s) => s.trim().to_string(),
        _ => return Err(format!("flag {flag} requires a string value")),
    };
    if s.is_empty() {
        return Err(format!("flag {flag} requires a non-empty value"));
    }
    if s.starts_with('-') {
        return Err(format!("flag {flag} value '{s}' must not start with '-'"));
    }
    Ok(Some(s))
}

fn parse_u64_opt(args: &Value, key: &str, flag: &str) -> Result<Option<u64>, String> {
    let Some(val) = args.get(key) else {
        return Ok(None);
    };
    if let Some(n) = val.as_u64() {
        return Ok(Some(n));
    }
    if let Some(s) = val.as_str() {
        return s
            .trim()
            .parse::<u64>()
            .map(Some)
            .map_err(|_| format!("invalid integer for {flag}: '{s}'"));
    }
    Err(format!("flag {flag} requires a non-negative integer"))
}

fn parse_u32_opt(args: &Value, key: &str, flag: &str) -> Result<Option<u32>, String> {
    match parse_u64_opt(args, key, flag)? {
        Some(v) => u32::try_from(v)
            .map(Some)
            .map_err(|_| format!("{flag} value out of range: {v}")),
        None => Ok(None),
    }
}

fn parse_f32_opt(args: &Value, key: &str, flag: &str) -> Result<Option<f32>, String> {
    let Some(val) = args.get(key) else {
        return Ok(None);
    };
    if let Some(n) = val.as_f64() {
        if n.is_finite() {
            return Ok(Some(n as f32));
        }
    }
    if let Some(s) = val.as_str() {
        if let Ok(n) = s.trim().parse::<f32>() {
            if n.is_finite() {
                return Ok(Some(n));
            }
        }
    }
    Err(format!("flag {flag} requires a finite number"))
}

const ALLOWED_RAIN_GUIDE_KEYS: &[&str] = &[
    "base_video",
    "base_image",
    "frames",
    "out",
    "alpha",
    "count",
    "seed",
    "width",
    "height",
    "fps",
    "prompt",
];

pub(crate) fn cmd_rain_guide(
    root: &Path,
    args: &Value,
    opts: &DispatchOptions,
) -> CommandOutcome {
    let root_abs = absolutize_lexical_path(root);
    let root = root_abs.as_path();

    if let Err(e) = validate_known_keys(args, ALLOWED_RAIN_GUIDE_KEYS) {
        return CommandOutcome::err("rain-guide", 2, opts.dry_run, e);
    }
    let base_video = match parse_str_opt(args, "base_video", "--base-video") {
        Ok(v) => v,
        Err(e) => return CommandOutcome::err("rain-guide", 2, opts.dry_run, e),
    };
    let base_image = match parse_str_opt(args, "base_image", "--base-image") {
        Ok(v) => v,
        Err(e) => return CommandOutcome::err("rain-guide", 2, opts.dry_run, e),
    };
    let frames_opt = match parse_u32_opt(args, "frames", "--frames") {
        Ok(v) => v,
        Err(e) => return CommandOutcome::err("rain-guide", 2, opts.dry_run, e),
    };
    let Some(out_raw) = (match parse_str_opt(args, "out", "--out") {
        Ok(v) => v,
        Err(e) => return CommandOutcome::err("rain-guide", 2, opts.dry_run, e),
    }) else {
        return CommandOutcome::err("rain-guide", 2, opts.dry_run, "missing required flag --out <guide.mp4>");
    };

    let base = match (base_video, base_image) {
        (Some(v), None) => {
            if frames_opt.is_some() {
                return CommandOutcome::err("rain-guide", 2, opts.dry_run, "--frames can only be used with --base-image");
            }
            RainGuideBase::Video {
                path: resolve_workspace_path(root, &v),
            }
        }
        (None, Some(img)) => {
            let Some(frames) = frames_opt.filter(|&n| n > 0) else {
                return CommandOutcome::err("rain-guide", 2, opts.dry_run, "--base-image requires --frames <n> (>= 1)");
            };
            RainGuideBase::StillImage {
                path: resolve_workspace_path(root, &img),
                frames,
            }
        }
        (Some(_), Some(_)) => {
            return CommandOutcome::err("rain-guide", 2, opts.dry_run, "specify only one of --base-video or --base-image");
        }
        (None, None) => {
            return CommandOutcome::err("rain-guide", 2, opts.dry_run, "requires --base-video <mp4> or --base-image <png> --frames <n>");
        }
    };

    let out_abs = match validate_safe_user_output_path(root, Path::new(&out_raw), "mp4", "--out", &[]) {
        Ok(p) => p,
        Err(e) => return CommandOutcome::err("rain-guide", 2, opts.dry_run, e),
    };

    let alpha = match parse_f32_opt(args, "alpha", "--alpha") {
        Ok(Some(a)) if a > 0.0 && a <= 1.0 => a,
        Ok(Some(a)) => return CommandOutcome::err("rain-guide", 2, opts.dry_run, format!("--alpha must be in (0.0, 1.0], got {a}")),
        Ok(None) => DEFAULT_RAIN_ALPHA,
        Err(e) => return CommandOutcome::err("rain-guide", 2, opts.dry_run, e),
    };
    let count = match parse_u32_opt(args, "count", "--count") {
        Ok(Some(0)) => return CommandOutcome::err("rain-guide", 2, opts.dry_run, "--count must be >= 1"),
        Ok(Some(c)) => c as usize,
        Ok(None) => DEFAULT_RAIN_STREAK_COUNT,
        Err(e) => return CommandOutcome::err("rain-guide", 2, opts.dry_run, e),
    };
    let seed = match parse_u64_opt(args, "seed", "--seed") {
        Ok(Some(s)) => s,
        Ok(None) => DEFAULT_RAIN_SEED,
        Err(e) => return CommandOutcome::err("rain-guide", 2, opts.dry_run, e),
    };
    let width = match parse_u32_opt(args, "width", "--width") {
        Ok(Some(w)) => w,
        Ok(None) => DEFAULT_RAIN_GUIDE_WIDTH,
        Err(e) => return CommandOutcome::err("rain-guide", 2, opts.dry_run, e),
    };
    let height = match parse_u32_opt(args, "height", "--height") {
        Ok(Some(h)) => h,
        Ok(None) => DEFAULT_RAIN_GUIDE_HEIGHT,
        Err(e) => return CommandOutcome::err("rain-guide", 2, opts.dry_run, e),
    };
    let fps = match parse_u32_opt(args, "fps", "--fps") {
        Ok(Some(f)) => f,
        Ok(None) => DEFAULT_RAIN_GUIDE_FPS,
        Err(e) => return CommandOutcome::err("rain-guide", 2, opts.dry_run, e),
    };
    let cfg = RainGuideConfig {
        width,
        height,
        fps,
        alpha,
        count,
        seed,
    };

    let prompt_opt = match parse_str_opt(args, "prompt", "--prompt") {
        Ok(Some(p)) => match inject_rain_guide_prompt(&p) {
            Ok(injected) => Some(injected),
            Err(e) => return CommandOutcome::err("rain-guide", 2, opts.dry_run, e.to_string()),
        },
        Ok(None) => None,
        Err(e) => return CommandOutcome::err("rain-guide", 2, opts.dry_run, e),
    };
    let base_path = match &base {
        RainGuideBase::Video { path } | RainGuideBase::StillImage { path, .. } => path,
    };
    if !base_path.is_file() {
        return CommandOutcome::err(
            "rain-guide",
            1,
            opts.dry_run,
            format!("rain guide base file not found: {}", base_path.display()),
        );
    }

    if opts.dry_run {
        return CommandOutcome::ok(
            "rain-guide",
            true,
            json!({
                "status": "dry_run",
                "out": out_abs.display().to_string(),
                "config": cfg,
                "injected_prompt": prompt_opt,
            }),
            format!("rain-guide (dry-run): {}x{} alpha={alpha} count={count} seed={seed} -> {}", width, height, out_abs.display()),
        );
    }

    match generate_rain_guide_mp4(&base, &out_abs, &cfg) {
        Ok(res) => CommandOutcome::ok(
            "rain-guide",
            false,
            json!({ "status": "ok", "result": res, "injected_prompt": prompt_opt }),
            format!(
                "rain-guide: {} ({}x{}, {}f, count={}, seed={})",
                res.out_path.display(),
                res.width,
                res.height,
                res.frame_count,
                res.streak_count,
                res.seed
            ),
        ),
        Err(e) => CommandOutcome::err("rain-guide", 1, false, e.to_string()),
    }
}

const ALLOWED_ASSEMBLE_SEGMENTS_KEYS: &[&str] = &[
    "mode",
    "plan",
    "out",
    "out_jobs",
    "shot",
    "tier",
    "voice",
    "frames",
    "fps",
    "rms_threshold",
    "split_after",
    "speech_frames",
    "speech_start",
    "na",
    "nb",
    "prompt",
];

fn parse_tier_opt(raw: Option<String>) -> Result<QualityTier, String> {
    match raw.as_deref().map(str::trim) {
        None | Some("draft") => Ok(QualityTier::Draft),
        Some("standard") | Some("std") => Ok(QualityTier::Standard),
        Some("highlight") | Some("hero") => Ok(QualityTier::Highlight),
        Some(other) => Err(format!("invalid --tier '{other}': expected draft|standard|highlight")),
    }
}

pub(crate) fn cmd_assemble_segments(
    root: &Path,
    args: &Value,
    opts: &DispatchOptions,
) -> CommandOutcome {
    let root_abs = absolutize_lexical_path(root);
    let root = root_abs.as_path();

    if let Err(e) = validate_known_keys(args, ALLOWED_ASSEMBLE_SEGMENTS_KEYS) {
        return CommandOutcome::err("assemble-segments", 2, opts.dry_run, e);
    }
    let Some(mode) = (match parse_str_opt(args, "mode", "--mode") {
        Ok(v) => v,
        Err(e) => return CommandOutcome::err("assemble-segments", 2, opts.dry_run, e),
    }) else {
        return CommandOutcome::err(
            "assemble-segments",
            2,
            opts.dry_run,
            "missing required flag --mode detect-speech|plan-two-part|inject-rain-prompt|emit-jobs|stitch",
        );
    };

    match mode.as_str() {
        "detect-speech" => {
            let Some(voice_raw) = (match parse_str_opt(args, "voice", "--voice") {
                Ok(v) => v,
                Err(e) => return CommandOutcome::err("assemble-segments", 2, opts.dry_run, e),
            }) else {
                return CommandOutcome::err("assemble-segments", 2, opts.dry_run, "--mode detect-speech requires --voice <wav>");
            };
            let Some(frames) = (match parse_u32_opt(args, "frames", "--frames") {
                Ok(v) => v,
                Err(e) => return CommandOutcome::err("assemble-segments", 2, opts.dry_run, e),
            }) else {
                return CommandOutcome::err("assemble-segments", 2, opts.dry_run, "--mode detect-speech requires --frames <n>");
            };
            let fps = match parse_u32_opt(args, "fps", "--fps") {
                Ok(v) => v.unwrap_or(DEFAULT_SEGMENT_FPS),
                Err(e) => return CommandOutcome::err("assemble-segments", 2, opts.dry_run, e),
            };
            let rms = match parse_f32_opt(args, "rms_threshold", "--rms-threshold") {
                Ok(v) => v.unwrap_or(DEFAULT_SPEECH_RMS_THRESHOLD),
                Err(e) => return CommandOutcome::err("assemble-segments", 2, opts.dry_run, e),
            };
            let split_after = match parse_u32_opt(args, "split_after", "--split-after") {
                Ok(v) => v,
                Err(e) => return CommandOutcome::err("assemble-segments", 2, opts.dry_run, e),
            };
            let speech_frames = match parse_u32_opt(args, "speech_frames", "--speech-frames") {
                Ok(v) => v,
                Err(e) => return CommandOutcome::err("assemble-segments", 2, opts.dry_run, e),
            };
            let speech_start = match parse_u32_opt(args, "speech_start", "--speech-start") {
                Ok(v) => v,
                Err(e) => return CommandOutcome::err("assemble-segments", 2, opts.dry_run, e),
            };
            let wav_abs = resolve_workspace_path(root, &voice_raw);
            let span = match detect_speech_frame_span(&wav_abs, fps, rms) {
                Ok(Some(s)) => s,
                Ok(None) => return CommandOutcome::err("assemble-segments", 1, opts.dry_run, "no loud speech frames found above threshold"),
                Err(e) => return CommandOutcome::err("assemble-segments", 1, opts.dry_run, e),
            };
            let bounds = match plan_talk_segment_bounds_with_overrides(
                frames,
                &span,
                split_after,
                speech_frames,
                speech_start,
            ) {
                Ok(b) => b,
                Err(e) => return CommandOutcome::err("assemble-segments", 1, opts.dry_run, e),
            };
            let slice_start_frame = bounds
                .iter()
                .find(|s| s.label == "a")
                .map(|s| s.start_frame)
                .unwrap_or(0);
            CommandOutcome::ok(
                "assemble-segments",
                opts.dry_run,
                json!({
                    "status": "ok",
                    "speech": span,
                    "slice_start_frame": slice_start_frame,
                    "last_loud_frame": span.last_loud_frame,
                    "segments": bounds,
                }),
                format!(
                    "assemble-segments detect-speech: loud=[{}..{}] slice_start={} -> {} segment(s)",
                    span.first_loud_frame,
                    span.last_loud_frame,
                    slice_start_frame,
                    bounds.len()
                ),
            )
        }
        "plan-two-part" => {
            let Some(na) = (match parse_u32_opt(args, "na", "--na") {
                Ok(v) => v,
                Err(e) => return CommandOutcome::err("assemble-segments", 2, opts.dry_run, e),
            }) else {
                return CommandOutcome::err("assemble-segments", 2, opts.dry_run, "--mode plan-two-part requires --na <n>");
            };
            let Some(nb) = (match parse_u32_opt(args, "nb", "--nb") {
                Ok(v) => v,
                Err(e) => return CommandOutcome::err("assemble-segments", 2, opts.dry_run, e),
            }) else {
                return CommandOutcome::err("assemble-segments", 2, opts.dry_run, "--mode plan-two-part requires --nb <n>");
            };
            let Some(frames) = (match parse_u32_opt(args, "frames", "--frames") {
                Ok(v) => v,
                Err(e) => return CommandOutcome::err("assemble-segments", 2, opts.dry_run, e),
            }) else {
                return CommandOutcome::err("assemble-segments", 2, opts.dry_run, "--mode plan-two-part requires --frames <target>");
            };
            let [(a_s, a_e), (b_s, b_e)] = match plan_two_part_mid_pin_trims(na, nb, frames) {
                Ok(t) => t,
                Err(e) => return CommandOutcome::err("assemble-segments", 1, opts.dry_run, e),
            };
            CommandOutcome::ok(
                "assemble-segments",
                opts.dry_run,
                json!({
                    "status": "ok",
                    "target_frames": frames,
                    "segments": [
                        { "label": "a", "render_frames": na, "trim_start": a_s, "trim_end": a_e },
                        { "label": "b", "render_frames": nb, "trim_start": b_s, "trim_end": b_e }
                    ]
                }),
                format!(
                    "assemble-segments plan-two-part: a=[{a_s}..{a_e}) b=[{b_s}..{b_e}) -> {frames}f"
                ),
            )
        }
        "inject-rain-prompt" => {
            let Some(prompt_raw) = (match parse_str_opt(args, "prompt", "--prompt") {
                Ok(v) => v,
                Err(e) => return CommandOutcome::err("assemble-segments", 2, opts.dry_run, e),
            }) else {
                return CommandOutcome::err("assemble-segments", 2, opts.dry_run, "--mode inject-rain-prompt requires --prompt <text>");
            };
            let injected = match inject_rain_guide_prompt(&prompt_raw) {
                Ok(p) => p,
                Err(e) => return CommandOutcome::err("assemble-segments", 1, opts.dry_run, e.to_string()),
            };
            CommandOutcome::ok(
                "assemble-segments",
                opts.dry_run,
                json!({ "status": "ok", "prompt": injected }),
                injected,
            )
        }
        "emit-jobs" => {
            let Some(plan_raw) = (match parse_str_opt(args, "plan", "--plan") {
                Ok(v) => v,
                Err(e) => return CommandOutcome::err("assemble-segments", 2, opts.dry_run, e),
            }) else {
                return CommandOutcome::err("assemble-segments", 2, opts.dry_run, "--mode emit-jobs requires --plan <plan.json>");
            };
            let Some(out_jobs_raw) = (match parse_str_opt(args, "out_jobs", "--out-jobs") {
                Ok(v) => v,
                Err(e) => return CommandOutcome::err("assemble-segments", 2, opts.dry_run, e),
            }) else {
                return CommandOutcome::err("assemble-segments", 2, opts.dry_run, "--mode emit-jobs requires --out-jobs <jobs.json>");
            };
            let out_jobs_abs = match validate_safe_user_output_path(
                root,
                Path::new(&out_jobs_raw),
                "json",
                "--out-jobs",
                &[],
            ) {
                Ok(p) => p,
                Err(e) => return CommandOutcome::err("assemble-segments", 2, opts.dry_run, e),
            };
            let plan = match load_plan(root, &plan_raw) {
                Ok(p) => p,
                Err(e) => return CommandOutcome::err("assemble-segments", 1, opts.dry_run, e),
            };
            let emitted = match plan_and_emit_segmented_film_jobs(root, &plan, !opts.dry_run) {
                Ok(r) => r,
                Err(e) => return CommandOutcome::err("assemble-segments", 1, opts.dry_run, e),
            };
            if !opts.dry_run {
                let text = serde_json::to_string_pretty(&emitted.jobs).unwrap_or_else(|_| "[]".into());
                if let Err(e) = write_bytes_create_new(&out_jobs_abs, text.as_bytes()) {
                    return CommandOutcome::err(
                        "assemble-segments",
                        1,
                        false,
                        format!("write {}: {e}", out_jobs_abs.display()),
                    );
                }
            }
            CommandOutcome::ok(
                "assemble-segments",
                opts.dry_run,
                json!({
                    "status": if opts.dry_run { "dry_run" } else { "ok" },
                    "out_jobs": out_jobs_abs.display().to_string(),
                    "count": emitted.jobs.len(),
                    "jobs": emitted.jobs,
                    "prepared_side_files": emitted.prepared_side_files,
                    "deferred_segments": emitted.deferred_segments,
                    "ready_to_stitch": emitted.ready_to_stitch,
                    "next_step": emitted.next_step,
                }),
                format!(
                    "assemble-segments emit-jobs: {} job(s) -> {} (deferred={}) | {}",
                    emitted.jobs.len(),
                    out_jobs_abs.display(),
                    emitted.deferred_segments.len(),
                    emitted.next_step
                ),
            )
        }
        "stitch" => {
            let Some(plan_raw) = (match parse_str_opt(args, "plan", "--plan") {
                Ok(v) => v,
                Err(e) => return CommandOutcome::err("assemble-segments", 2, opts.dry_run, e),
            }) else {
                return CommandOutcome::err("assemble-segments", 2, opts.dry_run, "--mode stitch requires --plan <plan.json>");
            };
            let Some(out_raw) = (match parse_str_opt(args, "out", "--out") {
                Ok(v) => v,
                Err(e) => return CommandOutcome::err("assemble-segments", 2, opts.dry_run, e),
            }) else {
                return CommandOutcome::err("assemble-segments", 2, opts.dry_run, "--mode stitch requires --out <stitched.mp4>");
            };
            let shot_opt = match parse_str_opt(args, "shot", "--shot") {
                Ok(v) => v,
                Err(e) => return CommandOutcome::err("assemble-segments", 2, opts.dry_run, e),
            };
            let tier = match parse_tier_opt(match parse_str_opt(args, "tier", "--tier") {
                Ok(v) => v,
                Err(e) => return CommandOutcome::err("assemble-segments", 2, opts.dry_run, e),
            }) {
                Ok(t) => t,
                Err(e) => return CommandOutcome::err("assemble-segments", 2, opts.dry_run, e),
            };
            let plan = match load_plan(root, &plan_raw) {
                Ok(p) => p,
                Err(e) => return CommandOutcome::err("assemble-segments", 1, opts.dry_run, e),
            };
            if let Some(ref sid) = shot_opt {
                if let Err(e) = preflight_shot_for_stitch(root, &plan, sid) {
                    return CommandOutcome::err("assemble-segments", 1, opts.dry_run, e);
                }
            }
            let stitched = match stitch_segmented_film(root, &plan, &PathBuf::from(&out_raw), opts.dry_run) {
                Ok(r) => r,
                Err(e) => return CommandOutcome::err("assemble-segments", 1, opts.dry_run, e),
            };
            let registered = if !opts.dry_run {
                if let Some(ref sid) = shot_opt {
                    match register_stitched_segmented_take(root, &stitched, sid, tier) {
                        Ok(r) => Some(r),
                        Err(e) => return CommandOutcome::err("assemble-segments", 1, false, e),
                    }
                } else {
                    None
                }
            } else {
                None
            };
            CommandOutcome::ok(
                "assemble-segments",
                opts.dry_run,
                json!({
                    "status": if opts.dry_run { "dry_run" } else { "ok" },
                    "stitched": stitched,
                    "registered": registered,
                }),
                format!(
                    "assemble-segments stitch: {} ({}f, seams={:?})",
                    stitched.out_path.display(),
                    stitched.frame_count,
                    stitched.seam_frames
                ),
            )
        }
        other => CommandOutcome::err(
            "assemble-segments",
            2,
            opts.dry_run,
            format!("invalid --mode '{other}': expected detect-speech|plan-two-part|inject-rain-prompt|emit-jobs|stitch"),
        ),
    }
}

fn load_plan(root: &Path, raw: &str) -> Result<SegmentedFilmPlan, String> {
    let abs = resolve_workspace_path(root, raw);
    let text = fs::read_to_string(&abs)
        .map_err(|e| format!("read plan {}: {e}", abs.display()))?;
    serde_json::from_str::<SegmentedFilmPlan>(&text)
        .map_err(|e| format!("parse plan {}: {e}", abs.display()))
}
