//! CLI handler for `vcue live-gpu-shot` enforcing single-click confirmation,
//! `allow_live_gpu`, reserved GPU & `vcue_cluster.json` `allow: false` checks, single approved
//! endpoint policy (blocking `:18191` unless opted in via `approved_local_endpoint` for local
//! nodes), MiniMax H3 film graph builder inputs, and full `--dry-run` graph output.

use crate::cmd_helpers::parse_bool_flag;
use crate::commands::{CommandOutcome, DispatchOptions};
use crate::v4_live_gpu::{
    discard_active_live_gpu_record, dry_run_single_live_gpu_job, inspect_active_live_gpu_job,
    submit_single_live_gpu_job, LiveGpuFilmInputs, LiveGpuRenderMode, SingleLiveGpuJobRequest,
};
use crate::voice_silence_warn::append_voice_silence_warnings_human;
use serde_json::{json, Value};
use std::path::{Path, PathBuf};
use std::sync::atomic::AtomicBool;
use std::sync::Arc;
use std::time::Duration;
use vcue_job::MAX_FILM_REF_IMAGES;
use vcue_model::QualityTier;

fn parse_tier_arg(raw: &str) -> Result<QualityTier, String> {
    match raw.trim().to_ascii_lowercase().as_str() {
        "draft" => Ok(QualityTier::Draft),
        "standard" | "std" => Ok(QualityTier::Standard),
        "highlight" | "hero" => Ok(QualityTier::Highlight),
        other => Err(format!(
            "invalid tier '{other}': expected draft|standard|highlight"
        )),
    }
}

fn parse_optional_path_arg(args: &Value, key: &str, flag: &str) -> Result<Option<PathBuf>, String> {
    let Some(val) = args.get(key) else {
        return Ok(None);
    };
    let s = match val {
        Value::String(s) => s.trim().to_string(),
        Value::Number(n) => n.to_string(),
        _ => return Err(format!("flag {flag} requires a file path")),
    };
    if s.is_empty() {
        return Err(format!("flag {flag} requires a non-empty file path"));
    }
    if s.starts_with('-') {
        return Err(format!("flag {flag} value '{s}' must not start with '-'"));
    }
    Ok(Some(PathBuf::from(s)))
}

fn parse_ref_paths_arg(args: &Value) -> Result<Vec<PathBuf>, String> {
    let Some(val) = args.get("ref") else {
        return Ok(Vec::new());
    };
    let mut out = Vec::new();
    match val {
        Value::String(s) => {
            let trimmed = s.trim();
            if trimmed.is_empty() {
                return Err("flag --ref requires a non-empty file path".to_string());
            }
            if trimmed.starts_with('-') {
                return Err(format!("flag --ref value '{trimmed}' must not start with '-'"));
            }
            out.push(PathBuf::from(trimmed));
        }
        Value::Array(arr) => {
            for item in arr {
                let s = match item {
                    Value::String(s) => s.trim().to_string(),
                    Value::Number(n) => n.to_string(),
                    _ => return Err("each --ref flag requires a file path".to_string()),
                };
                if s.is_empty() {
                    return Err("each --ref flag requires a non-empty file path".to_string());
                }
                if s.starts_with('-') {
                    return Err(format!("flag --ref value '{s}' must not start with '-'"));
                }
                out.push(PathBuf::from(s));
            }
        }
        _ => return Err("flag --ref requires a file path".to_string()),
    }
    if out.len() > MAX_FILM_REF_IMAGES {
        return Err(format!(
            "too many --ref images: {} provided, maximum is {MAX_FILM_REF_IMAGES}",
            out.len()
        ));
    }
    Ok(out)
}

fn parse_optional_u64_arg(args: &Value, key: &str, flag: &str) -> Result<Option<u64>, String> {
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

fn parse_optional_string_arg(args: &Value, key: &str, flag: &str) -> Result<Option<String>, String> {
    let Some(val) = args.get(key) else {
        return Ok(None);
    };
    let s = match val {
        Value::String(s) => s.trim().to_string(),
        Value::Number(n) => n.to_string(),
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

const ALLOWED_LIVE_GPU_SHOT_KEYS: &[&str] = &[
    "shot",
    "tier",
    "prompt_file",
    "seed",
    "steps",
    "width",
    "height",
    "first",
    "last",
    "ref",
    "guide_video",
    "voice",
    "node",
    "gpu",
    "guidance",
    "workflow_template",
    "max_wait_secs",
    "endpoint",
    "confirm_single_click",
    "discard_active",
    "film_builder",
];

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

pub(crate) fn cmd_live_gpu_shot(
    root: &Path,
    args: &Value,
    opts: &DispatchOptions,
) -> CommandOutcome {
    if let Err(e) = validate_known_keys(args, ALLOWED_LIVE_GPU_SHOT_KEYS) {
        return CommandOutcome::err("live-gpu-shot", 2, opts.dry_run, e);
    }
    let confirmed = match parse_bool_flag(args, "confirm_single_click", "--confirm-single-click") {
        Ok(v) => v,
        Err(e) => return CommandOutcome::err("live-gpu-shot", 2, opts.dry_run, e),
    };
    let discard_active = match parse_bool_flag(args, "discard_active", "--discard-active") {
        Ok(v) => v,
        Err(e) => return CommandOutcome::err("live-gpu-shot", 2, opts.dry_run, e),
    };
    let film_builder_flag = match parse_bool_flag(args, "film_builder", "--film-builder") {
        Ok(v) => v,
        Err(e) => return CommandOutcome::err("live-gpu-shot", 2, opts.dry_run, e),
    };
    if discard_active {
        if !confirmed {
            return CommandOutcome::err(
                "live-gpu-shot",
                2,
                opts.dry_run,
                "discard active live GPU record refused: explicit --confirm-single-click flag is required",
            );
        }
        if opts.dry_run {
            let had_active = inspect_active_live_gpu_job(root)
                .ok()
                .flatten()
                .is_some();
            return CommandOutcome::ok(
                "live-gpu-shot",
                true,
                json!({
                    "status": "dry_run",
                    "discard_active": true,
                    "had_active_job": had_active,
                }),
                format!("live-gpu-shot --discard-active (dry-run): had_active_job={had_active}"),
            );
        }
        return match discard_active_live_gpu_record(root, confirmed) {
            Ok(discarded) => CommandOutcome::ok(
                "live-gpu-shot",
                false,
                json!({
                    "status": "ok",
                    "discard_active": true,
                    "discarded": discarded,
                }),
                format!("live-gpu-shot --discard-active: discarded={discarded}"),
            ),
            Err(e) => CommandOutcome::err("live-gpu-shot", 1, false, e),
        };
    }
    if !opts.dry_run && !confirmed {
        return CommandOutcome::err(
            "live-gpu-shot",
            2,
            false,
            "live GPU submission refused: explicit --confirm-single-click flag is required",
        );
    }

    let Some(shot_id) = (match parse_optional_string_arg(args, "shot", "--shot") {
        Ok(v) => v,
        Err(e) => return CommandOutcome::err("live-gpu-shot", 2, opts.dry_run, e),
    }) else {
        return CommandOutcome::err(
            "live-gpu-shot",
            2,
            opts.dry_run,
            "missing required flag --shot <id>",
        );
    };
    let tier = match args.get("tier") {
        Some(Value::String(raw)) => match parse_tier_arg(raw) {
            Ok(t) => t,
            Err(e) => return CommandOutcome::err("live-gpu-shot", 2, opts.dry_run, e),
        },
        Some(_) => {
            return CommandOutcome::err(
                "live-gpu-shot",
                2,
                opts.dry_run,
                "flag --tier requires a single value (draft|standard|highlight)",
            )
        }
        None => QualityTier::Draft,
    };

    let prompt_file = match parse_optional_path_arg(args, "prompt_file", "--prompt-file") {
        Ok(v) => v,
        Err(e) => return CommandOutcome::err("live-gpu-shot", 2, opts.dry_run, e),
    };
    let seed = match parse_optional_u64_arg(args, "seed", "--seed") {
        Ok(v) => v,
        Err(e) => return CommandOutcome::err("live-gpu-shot", 2, opts.dry_run, e),
    };
    let steps_override = match parse_optional_u64_arg(args, "steps", "--steps") {
        Ok(Some(4)) => Some(4u32),
        Ok(Some(8)) => Some(8u32),
        Ok(Some(20)) => Some(20u32),
        Ok(Some(other)) => {
            return CommandOutcome::err(
                "live-gpu-shot",
                2,
                opts.dry_run,
                format!("invalid --steps '{other}': expected 4, 8, or 20"),
            )
        }
        Ok(None) => None,
        Err(e) => return CommandOutcome::err("live-gpu-shot", 2, opts.dry_run, e),
    };
    let width_override = match parse_optional_u64_arg(args, "width", "--width") {
        Ok(Some(v)) => match u32::try_from(v).ok().filter(|&n| n > 0) {
            Some(n) => Some(n),
            None => return CommandOutcome::err("live-gpu-shot", 2, opts.dry_run, format!("invalid --width '{v}'")),
        },
        Ok(None) => None,
        Err(e) => return CommandOutcome::err("live-gpu-shot", 2, opts.dry_run, e),
    };
    let height_override = match parse_optional_u64_arg(args, "height", "--height") {
        Ok(Some(v)) => match u32::try_from(v).ok().filter(|&n| n > 0) {
            Some(n) => Some(n),
            None => return CommandOutcome::err("live-gpu-shot", 2, opts.dry_run, format!("invalid --height '{v}'")),
        },
        Ok(None) => None,
        Err(e) => return CommandOutcome::err("live-gpu-shot", 2, opts.dry_run, e),
    };
    let first_frame = match parse_optional_path_arg(args, "first", "--first") {
        Ok(v) => v,
        Err(e) => return CommandOutcome::err("live-gpu-shot", 2, opts.dry_run, e),
    };
    let last_frame = match parse_optional_path_arg(args, "last", "--last") {
        Ok(v) => v,
        Err(e) => return CommandOutcome::err("live-gpu-shot", 2, opts.dry_run, e),
    };
    let ref_images = match parse_ref_paths_arg(args) {
        Ok(v) => v,
        Err(e) => return CommandOutcome::err("live-gpu-shot", 2, opts.dry_run, e),
    };
    let guide_video = match parse_optional_path_arg(args, "guide_video", "--guide-video") {
        Ok(v) => v,
        Err(e) => return CommandOutcome::err("live-gpu-shot", 2, opts.dry_run, e),
    };
    let voice_audio = match parse_optional_path_arg(args, "voice", "--voice") {
        Ok(v) => v,
        Err(e) => return CommandOutcome::err("live-gpu-shot", 2, opts.dry_run, e),
    };
    let node_opt = match parse_optional_string_arg(args, "node", "--node") {
        Ok(v) => v,
        Err(e) => return CommandOutcome::err("live-gpu-shot", 2, opts.dry_run, e),
    };
    let gpu_opt = match parse_optional_u64_arg(args, "gpu", "--gpu") {
        Ok(Some(v)) => match u32::try_from(v) {
            Ok(idx) => Some(idx),
            Err(_) => {
                return CommandOutcome::err(
                    "live-gpu-shot",
                    2,
                    opts.dry_run,
                    format!("--gpu value out of range: {v}"),
                )
            }
        },
        Ok(None) => None,
        Err(e) => return CommandOutcome::err("live-gpu-shot", 2, opts.dry_run, e),
    };
    let workflow_template = match parse_optional_path_arg(args, "workflow_template", "--workflow-template") {
        Ok(v) => v,
        Err(e) => return CommandOutcome::err("live-gpu-shot", 2, opts.dry_run, e),
    };
    let guidance = match parse_optional_path_arg(args, "guidance", "--guidance") {
        Ok(v) => v,
        Err(e) => return CommandOutcome::err("live-gpu-shot", 2, opts.dry_run, e),
    };

    let has_film_media_flags = first_frame.is_some()
        || last_frame.is_some()
        || !ref_images.is_empty()
        || guide_video.is_some()
        || voice_audio.is_some();
    if workflow_template.is_some()
        && (has_film_media_flags
            || steps_override.is_some()
            || width_override.is_some()
            || height_override.is_some()
            || film_builder_flag)
    {
        return CommandOutcome::err(
            "live-gpu-shot",
            2,
            opts.dry_run,
            "--workflow-template cannot be combined with film graph builder flags (--first/--last/--ref/--guide-video/--voice/--steps/--width/--height/--film-builder)",
        );
    }

    let use_film_builder = workflow_template.is_none()
        && (has_film_media_flags
            || film_builder_flag
            || prompt_file.is_some()
            || seed.is_some()
            || steps_override.is_some()
            || width_override.is_some()
            || height_override.is_some());

    if guidance.is_some() && use_film_builder {
        return CommandOutcome::err(
            "live-gpu-shot",
            2,
            opts.dry_run,
            "--guidance cannot be combined with film builder flags (--seed/--prompt-file/--steps/--first/--last/--ref/--guide-video/--voice); use --first for a first-frame image or --guide-video for a guide video",
        );
    }

    let mut req = if use_film_builder {
        SingleLiveGpuJobRequest::film_shot(
            shot_id,
            LiveGpuFilmInputs {
                prompt_file: prompt_file.clone(),
                first_frame,
                last_frame,
                ref_images,
                guide_video,
                voice_audio,
            },
        )
    } else {
        SingleLiveGpuJobRequest::draft_shot(shot_id)
    };
    req.explicit_user_confirmed = confirmed;

    req.tier = tier;
    req.seed = seed;
    req.steps_override = steps_override;
    req.width_override = width_override;
    req.height_override = height_override;
    if prompt_file.is_some() {
        req.prompt_file = prompt_file;
    }
    if let Some(node) = node_opt {
        req.target_node_id = node;
    }
    if let Some(gpu_idx) = gpu_opt {
        req.target_gpu_index = gpu_idx;
    }
    if !use_film_builder {
        if let Some(g) = guidance {
            req.mode = LiveGpuRenderMode::GuidedI2vOrV2v { guidance_path: g };
        }
    }
    if let Some(tpl) = workflow_template {
        req.workflow_template_path = Some(tpl);
    }
    match parse_optional_u64_arg(args, "max_wait_secs", "--max-wait-secs") {
        Ok(Some(secs)) => req.timeouts.max_wait = Duration::from_secs(secs.clamp(1, 86_400)),
        Ok(None) => {}
        Err(e) => return CommandOutcome::err("live-gpu-shot", 2, opts.dry_run, e),
    }
    match parse_optional_string_arg(args, "endpoint", "--endpoint") {
        Ok(Some(ep)) => req = req.with_approved_endpoint(ep),
        Ok(None) => {}
        Err(e) => return CommandOutcome::err("live-gpu-shot", 2, opts.dry_run, e),
    }

    if opts.dry_run {
        return match dry_run_single_live_gpu_job(root, &req) {
            Ok(report) => {
                let graph_pretty = serde_json::to_string_pretty(&report.workflow)
                    .unwrap_or_else(|_| "{}".to_string());
                let mut human = format!(
                    "live-gpu-shot (dry-run): shot={} tier={} target={}:gpu{} endpoint={} {}x{} {}f {}steps seed={}",
                    report.shot_id,
                    report.tier.as_str(),
                    report.node_id,
                    report.gpu_index,
                    report.endpoint,
                    report.width,
                    report.height,
                    report.frames,
                    report.steps,
                    report.seed
                );
                append_voice_silence_warnings_human(&mut human, &report.voice_silence_warnings);
                human.push('\n');
                human.push_str(&graph_pretty);
                let mut data = json!({
                    "status": "dry_run",
                    "shot_id": report.shot_id,
                    "tier": report.tier.as_str(),
                    "node_id": report.node_id,
                    "gpu_index": report.gpu_index,
                    "endpoint": report.endpoint,
                    "max_wait_secs": req.timeouts.max_wait.as_secs(),
                    "allow_live_gpu": report.allow_live_gpu,
                    "width": report.width,
                    "height": report.height,
                    "steps": report.steps,
                    "frames": report.frames,
                    "seed": report.seed,
                    "prompt": report.prompt,
                    "workflow_sha": report.workflow_sha,
                    "inputs": report.inputs,
                    "role_inputs": report.role_inputs,
                    "workflow": report.workflow,
                });
                if !report.voice_silence_warnings.is_empty() {
                    data["voice_silence_warnings"] = json!(report.voice_silence_warnings);
                }
                CommandOutcome::ok("live-gpu-shot", true, data, human)
            }
            Err(e) => CommandOutcome::err("live-gpu-shot", 1, true, e),
        };
    }

    let cancel = Arc::new(AtomicBool::new(false));
    match submit_single_live_gpu_job(root, &req, cancel) {
        Ok(report) => {
            let mut human = format!(
                "live-gpu-shot ({}): take={} path={} frames={}/{} mismatch={} prompt_id={}",
                report.shot_id,
                report.take_id,
                report.video_rel_path,
                report.frame_count,
                report.expected_frame_count,
                report.frame_count_mismatch,
                report.prompt_id
            );
            append_voice_silence_warnings_human(&mut human, &report.voice_silence_warnings);
            CommandOutcome::ok(
                "live-gpu-shot",
                false,
                json!({"status": "ok", "report": report}),
                human,
            )
        }
        Err(e) => CommandOutcome::err("live-gpu-shot", 1, false, e),
    }
}
