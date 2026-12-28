//! CLI handler for `vcue live-gpu-still` (still-image generation & `ed.py`/`edit.py`-style
//! correction job generation).

use crate::commands::{CommandOutcome, DispatchOptions};
use crate::still_image_correction::{
    build_still_correction_jobs, dry_run_single_live_still_job, parse_ed_shorthand_spec,
    submit_single_live_still_job, CorrectionPromptStyle, SingleLiveStillRequest,
};
use serde_json::{json, Value};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::AtomicBool;
use std::sync::Arc;
use std::time::Duration;
use vcue_job::{DEFAULT_STILL_HEIGHT, DEFAULT_STILL_WIDTH};

fn collect_string_list(args: &Value, key: &str, flag: &str) -> Result<Vec<String>, String> {
    let Some(val) = args.get(key) else {
        return Ok(Vec::new());
    };
    let mut out = Vec::new();
    match val {
        Value::String(s) => {
            let trimmed = s.trim();
            if trimmed.is_empty() {
                return Err(format!("flag {flag} requires a non-empty value"));
            }
            out.push(trimmed.to_string());
        }
        Value::Array(arr) => {
            for item in arr {
                let s = match item {
                    Value::String(s) => s.trim().to_string(),
                    Value::Number(n) => n.to_string(),
                    _ => return Err(format!("each {flag} requires a string value")),
                };
                if s.is_empty() {
                    return Err(format!("each {flag} requires a non-empty value"));
                }
                out.push(s);
            }
        }
        _ => return Err(format!("flag {flag} requires a value")),
    }
    Ok(out)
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
    Err(format!("flag {flag} requires an integer"))
}

const ALLOWED_LIVE_GPU_STILL_KEYS: &[&str] = &[
    "shot",
    "out",
    "prompt_file",
    "change",
    "prompt",
    "style",
    "image",
    "seed",
    "width",
    "height",
    "node",
    "gpu",
    "endpoint",
    "max_wait_secs",
    "confirm_single_click",
    "write_jobs",
    "spec",
];

pub(crate) fn cmd_live_gpu_still(
    root: &Path,
    args: &Value,
    opts: &DispatchOptions,
) -> CommandOutcome {
    if let Some(map) = args.as_object() {
        for key in map.keys() {
            if !ALLOWED_LIVE_GPU_STILL_KEYS.contains(&key.as_str()) {
                return CommandOutcome::err(
                    "live-gpu-still",
                    2,
                    opts.dry_run,
                    format!("unknown flag '--{}'", key.replace('_', "-")),
                );
            }
        }
    }
    // Mode 1: Pure local correction job-list builder (replaces `ed.py`)
    if let Some(out_jobs) = args
        .get("write_jobs")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        let raw_specs = match collect_string_list(args, "spec", "--spec") {
            Ok(v) => v,
            Err(e) => return CommandOutcome::err("live-gpu-still", 2, opts.dry_run, e),
        };
        if raw_specs.is_empty() {
            return CommandOutcome::err(
                "live-gpu-still",
                2,
                opts.dry_run,
                "--write-jobs requires at least one --spec 'OUT|SRC[,MORE..]|WHAT_CHANGES[|SEEDS]'",
            );
        }
        let mut entries = Vec::with_capacity(raw_specs.len());
        for raw in &raw_specs {
            match parse_ed_shorthand_spec(root, raw) {
                Ok(e) => entries.push(e),
                Err(err) => return CommandOutcome::err("live-gpu-still", 2, opts.dry_run, err),
            }
        }
        let jobs = match build_still_correction_jobs(root, &entries) {
            Ok(j) => j,
            Err(e) => return CommandOutcome::err("live-gpu-still", 1, opts.dry_run, e),
        };
        let out_abs = if Path::new(out_jobs).is_absolute() {
            PathBuf::from(out_jobs)
        } else {
            root.join(out_jobs)
        };
        if !opts.dry_run {
            if let Some(parent) = out_abs.parent() {
                if let Err(e) = fs::create_dir_all(parent) {
                    return CommandOutcome::err(
                        "live-gpu-still",
                        1,
                        false,
                        format!("create dir {}: {e}", parent.display()),
                    );
                }
            }
            let text = serde_json::to_string_pretty(&jobs).unwrap_or_else(|_| "[]".into());
            if let Err(e) = fs::write(&out_abs, text) {
                return CommandOutcome::err(
                    "live-gpu-still",
                    1,
                    false,
                    format!("write {}: {e}", out_abs.display()),
                );
            }
        }
        return CommandOutcome::ok(
            "live-gpu-still",
            opts.dry_run,
            json!({
                "status": if opts.dry_run { "dry_run" } else { "ok" },
                "out_jobs": out_abs.display().to_string(),
                "count": jobs.len(),
                "jobs": jobs,
            }),
            format!(
                "live-gpu-still: {} correction job(s) -> {}",
                jobs.len(),
                out_abs.display()
            ),
        );
    }

    // Mode 2: Live single-still GPU submission (`comfy.py::still()`)
    let confirmed = args
        .get("confirm_single_click")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    if !confirmed {
        return CommandOutcome::err(
            "live-gpu-still",
            2,
            opts.dry_run,
            "live GPU still submission refused: explicit --confirm-single-click flag is required",
        );
    }

    let images: Vec<PathBuf> = match collect_string_list(args, "image", "--image") {
        Ok(v) => v.into_iter().map(PathBuf::from).collect(),
        Err(e) => return CommandOutcome::err("live-gpu-still", 2, opts.dry_run, e),
    };
    let seed = match parse_u64_opt(args, "seed", "--seed") {
        Ok(Some(s)) => s,
        Ok(None) => 1,
        Err(e) => return CommandOutcome::err("live-gpu-still", 2, opts.dry_run, e),
    };
    let width = match parse_u64_opt(args, "width", "--width") {
        Ok(Some(v)) => v as u32,
        Ok(None) => DEFAULT_STILL_WIDTH,
        Err(e) => return CommandOutcome::err("live-gpu-still", 2, opts.dry_run, e),
    };
    let height = match parse_u64_opt(args, "height", "--height") {
        Ok(Some(v)) => v as u32,
        Ok(None) => DEFAULT_STILL_HEIGHT,
        Err(e) => return CommandOutcome::err("live-gpu-still", 2, opts.dry_run, e),
    };

    let mut req = SingleLiveStillRequest::new(images, seed).with_explicit_user_click();
    req.width = width;
    req.height = height;
    req.shot_id = args
        .get("shot")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string);
    req.out_path = args
        .get("out")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(PathBuf::from);
    if let Some(pf) = args
        .get("prompt_file")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        req.prompt_file = Some(PathBuf::from(pf));
        req.prompt_style = CorrectionPromptStyle::Verbatim;
    }
    if let Some(change) = args
        .get("change")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        req.prompt_text = Some(change.to_string());
        req.prompt_style = match args.get("style").and_then(Value::as_str) {
            Some("natural") => CorrectionPromptStyle::NaturalCorrection,
            Some("raw") => CorrectionPromptStyle::Verbatim,
            _ => CorrectionPromptStyle::CameraCorrection,
        };
    } else if let Some(p) = args
        .get("prompt")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        req.prompt_text = Some(p.to_string());
        req.prompt_style = CorrectionPromptStyle::Verbatim;
    }
    if let Some(node) = args
        .get("node")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        req.target_node_id = node.to_string();
    }
    match parse_u64_opt(args, "gpu", "--gpu") {
        Ok(Some(g)) => req.target_gpu_index = g as u32,
        Ok(None) => {}
        Err(e) => return CommandOutcome::err("live-gpu-still", 2, opts.dry_run, e),
    }
    if let Some(secs) = args.get("max_wait_secs").and_then(Value::as_u64) {
        req.timeouts.max_wait = Duration::from_secs(secs.clamp(1, 86_400));
    }
    if let Some(ep) = args
        .get("endpoint")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        req = req.with_approved_endpoint(ep);
    }

    if opts.dry_run {
        return match dry_run_single_live_still_job(root, &req) {
            Ok(rep) => {
                let graph_pretty = serde_json::to_string_pretty(&rep.workflow)
                    .unwrap_or_else(|_| "{}".into());
                let human = format!(
                    "live-gpu-still (dry-run): shot={:?} target={}:gpu{} endpoint={} {}x{} seed={}\n{}",
                    rep.shot_id,
                    rep.node_id,
                    rep.gpu_index,
                    rep.endpoint,
                    rep.width,
                    rep.height,
                    rep.seed,
                    graph_pretty
                );
                CommandOutcome::ok(
                    "live-gpu-still",
                    true,
                    json!({
                        "status": "dry_run",
                        "report": rep,
                        "workflow": rep.workflow,
                    }),
                    human,
                )
            }
            Err(e) => CommandOutcome::err("live-gpu-still", 1, true, e),
        };
    }

    let cancel = Arc::new(AtomicBool::new(false));
    match submit_single_live_still_job(root, &req, cancel) {
        Ok(rep) => {
            let human = format!(
                "live-gpu-still: candidate={:?} path={} {}x{} prompt_id={}",
                rep.candidate_id, rep.image_rel_path, rep.width, rep.height, rep.prompt_id
            );
            CommandOutcome::ok(
                "live-gpu-still",
                false,
                json!({ "status": "ok", "report": rep }),
                human,
            )
        }
        Err(e) => CommandOutcome::err("live-gpu-still", 1, false, e),
    }
}
