//! CLI handler for `vcue live-gpu-still` (still-image generation & `ed.py`/`edit.py`-style
//! correction job generation).

use crate::cmd_helpers::parse_bool_flag;
use crate::commands::{CommandOutcome, DispatchOptions};
use crate::still_image_correction::{
    absolutize_lexical_path, build_still_correction_jobs, dry_run_single_live_still_job,
    parse_correction_prompt_style, parse_ed_shorthand_spec_with_options,
    submit_single_live_still_job, validate_safe_user_output_path, write_bytes_create_new,
    CorrectionPromptStyle, SingleLiveStillRequest,
};
use crate::v4_live_gpu::{discard_active_live_gpu_record, inspect_active_live_gpu_job};
use crate::v4_still_set_refs::{
    format_object_ref_summary, format_set_ref_summary, parse_bbox_csv, split_set_ref_ids,
};
use serde_json::{json, Value};
use std::path::{Path, PathBuf};
use std::sync::atomic::AtomicBool;
use std::sync::Arc;
use std::time::Duration;
use vcue_job::{PImageQuantProfile, StillProviderKind, DEFAULT_STILL_HEIGHT, DEFAULT_STILL_WIDTH};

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

fn parse_nonempty_str_opt(
    args: &Value,
    key: &str,
    flag: &str,
    allow_leading_dash: bool,
) -> Result<Option<String>, String> {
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
    if !allow_leading_dash && s.starts_with('-') {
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

const ALLOWED_LIVE_GPU_STILL_KEYS: &[&str] = &[
    "shot",
    "out",
    "prompt_file",
    "change",
    "prompt",
    "style",
    "image",
    "ref",
    "no_set_ref",
    "set_ref",
    "no_object_ref",
    "provider",
    "profile",
    "upsample",
    "mp",
    "mask",
    "bbox",
    "seed",
    "start_seed",
    "width",
    "height",
    "node",
    "gpu",
    "endpoint",
    "max_wait_secs",
    "confirm_single_click",
    "discard_active",
    "write_jobs",
    "spec",
];

const ALLOWED_WRITE_JOBS_KEYS: &[&str] = &[
    "write_jobs",
    "spec",
    "style",
    "seed",
    "start_seed",
    "width",
    "height",
];

pub(crate) fn cmd_live_gpu_still(
    root: &Path,
    args: &Value,
    opts: &DispatchOptions,
) -> CommandOutcome {
    let root_abs = absolutize_lexical_path(root);
    let root = root_abs.as_path();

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

    // Mode 1: Pure local correction job-list builder (replaces `ed.py` and `edit.py`)
    if args.get("write_jobs").is_some() {
        if let Some(map) = args.as_object() {
            for key in map.keys() {
                if !ALLOWED_WRITE_JOBS_KEYS.contains(&key.as_str()) {
                    return CommandOutcome::err(
                        "live-gpu-still",
                        2,
                        opts.dry_run,
                        format!(
                            "flag '--{}' cannot be combined with --write-jobs",
                            key.replace('_', "-")
                        ),
                    );
                }
            }
        }
        let out_jobs = match parse_nonempty_str_opt(args, "write_jobs", "--write-jobs", false) {
            Ok(Some(v)) => v,
            Ok(None) => {
                return CommandOutcome::err(
                    "live-gpu-still",
                    2,
                    opts.dry_run,
                    "flag --write-jobs requires a non-empty .json path",
                )
            }
            Err(e) => return CommandOutcome::err("live-gpu-still", 2, opts.dry_run, e),
        };
        let out_abs = match validate_safe_user_output_path(
            root,
            Path::new(&out_jobs),
            "json",
            "--write-jobs",
            &[],
        ) {
            Ok(p) => p,
            Err(e) => return CommandOutcome::err("live-gpu-still", 2, opts.dry_run, e),
        };
        let style = match parse_nonempty_str_opt(args, "style", "--style", false) {
            Ok(Some(raw)) => match parse_correction_prompt_style(&raw) {
                Ok(s) => s,
                Err(e) => return CommandOutcome::err("live-gpu-still", 2, opts.dry_run, e),
            },
            Ok(None) => CorrectionPromptStyle::CameraCorrection,
            Err(e) => return CommandOutcome::err("live-gpu-still", 2, opts.dry_run, e),
        };
        let seed_opt = match parse_u64_opt(args, "seed", "--seed") {
            Ok(v) => v,
            Err(e) => return CommandOutcome::err("live-gpu-still", 2, opts.dry_run, e),
        };
        let start_seed_opt = match parse_u64_opt(args, "start_seed", "--start-seed") {
            Ok(v) => v,
            Err(e) => return CommandOutcome::err("live-gpu-still", 2, opts.dry_run, e),
        };
        if seed_opt.is_some() && start_seed_opt.is_some() {
            return CommandOutcome::err(
                "live-gpu-still",
                2,
                opts.dry_run,
                "specify only one of --seed or --start-seed with --write-jobs",
            );
        }
        let start_seed = start_seed_opt.or(seed_opt).unwrap_or(1);
        let width_opt = match parse_u32_opt(args, "width", "--width") {
            Ok(Some(0)) => {
                return CommandOutcome::err(
                    "live-gpu-still",
                    2,
                    opts.dry_run,
                    "--width must be >= 1",
                )
            }
            Ok(v) => v,
            Err(e) => return CommandOutcome::err("live-gpu-still", 2, opts.dry_run, e),
        };
        let height_opt = match parse_u32_opt(args, "height", "--height") {
            Ok(Some(0)) => {
                return CommandOutcome::err(
                    "live-gpu-still",
                    2,
                    opts.dry_run,
                    "--height must be >= 1",
                )
            }
            Ok(v) => v,
            Err(e) => return CommandOutcome::err("live-gpu-still", 2, opts.dry_run, e),
        };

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
            match parse_ed_shorthand_spec_with_options(root, raw, start_seed, style) {
                Ok(mut e) => {
                    e.width = width_opt;
                    e.height = height_opt;
                    entries.push(e);
                }
                Err(err) => return CommandOutcome::err("live-gpu-still", 2, opts.dry_run, err),
            }
        }
        let jobs = match build_still_correction_jobs(root, &entries) {
            Ok(j) => j,
            Err(e) => return CommandOutcome::err("live-gpu-still", 1, opts.dry_run, e),
        };
        if !opts.dry_run {
            let text = serde_json::to_string_pretty(&jobs).unwrap_or_else(|_| "[]".into());
            if let Err(e) = write_bytes_create_new(&out_abs, text.as_bytes()) {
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

    if args.get("start_seed").is_some() || args.get("spec").is_some() {
        return CommandOutcome::err(
            "live-gpu-still",
            2,
            opts.dry_run,
            "--start-seed and --spec can only be used with --write-jobs",
        );
    }

    // Mode 2: Live single-still GPU submission (`comfy.py::still()`) or `--discard-active`
    let confirmed = match parse_bool_flag(args, "confirm_single_click", "--confirm-single-click") {
        Ok(v) => v,
        Err(e) => return CommandOutcome::err("live-gpu-still", 2, opts.dry_run, e),
    };
    let discard_active = match parse_bool_flag(args, "discard_active", "--discard-active") {
        Ok(v) => v,
        Err(e) => return CommandOutcome::err("live-gpu-still", 2, opts.dry_run, e),
    };
    if discard_active {
        if !confirmed {
            return CommandOutcome::err(
                "live-gpu-still",
                2,
                opts.dry_run,
                "discard active live GPU record refused: explicit --confirm-single-click flag is required",
            );
        }
        if opts.dry_run {
            let had_active = inspect_active_live_gpu_job(root).ok().flatten().is_some();
            return CommandOutcome::ok(
                "live-gpu-still",
                true,
                json!({
                    "status": "dry_run",
                    "discard_active": true,
                    "had_active_job": had_active,
                }),
                format!("live-gpu-still --discard-active (dry-run): had_active_job={had_active}"),
            );
        }
        return match discard_active_live_gpu_record(root, confirmed) {
            Ok(discarded) => CommandOutcome::ok(
                "live-gpu-still",
                false,
                json!({
                    "status": "ok",
                    "discard_active": true,
                    "discarded": discarded,
                }),
                format!("live-gpu-still --discard-active: discarded={discarded}"),
            ),
            Err(e) => CommandOutcome::err("live-gpu-still", 1, false, e),
        };
    }
    if !opts.dry_run && !confirmed {
        return CommandOutcome::err(
            "live-gpu-still",
            2,
            false,
            "live GPU still submission refused: explicit --confirm-single-click flag is required",
        );
    }

    let images: Vec<PathBuf> = match collect_string_list(args, "image", "--image") {
        Ok(v) => {
            for item in &v {
                if item.starts_with('-') {
                    return CommandOutcome::err(
                        "live-gpu-still",
                        2,
                        opts.dry_run,
                        format!("flag --image value '{item}' must not start with '-'"),
                    );
                }
            }
            v.into_iter().map(PathBuf::from).collect()
        }
        Err(e) => return CommandOutcome::err("live-gpu-still", 2, opts.dry_run, e),
    };
    let seed = match parse_u64_opt(args, "seed", "--seed") {
        Ok(Some(s)) => s,
        Ok(None) => 1,
        Err(e) => return CommandOutcome::err("live-gpu-still", 2, opts.dry_run, e),
    };
    let width_opt = match parse_u32_opt(args, "width", "--width") {
        Ok(Some(0)) => {
            return CommandOutcome::err("live-gpu-still", 2, opts.dry_run, "--width must be >= 1")
        }
        Ok(v) => v,
        Err(e) => return CommandOutcome::err("live-gpu-still", 2, opts.dry_run, e),
    };
    let height_opt = match parse_u32_opt(args, "height", "--height") {
        Ok(Some(0)) => {
            return CommandOutcome::err("live-gpu-still", 2, opts.dry_run, "--height must be >= 1")
        }
        Ok(v) => v,
        Err(e) => return CommandOutcome::err("live-gpu-still", 2, opts.dry_run, e),
    };
    let explicit_dims = width_opt.is_some() || height_opt.is_some();
    if width_opt.is_some() != height_opt.is_some() {
        return CommandOutcome::err(
            "live-gpu-still",
            2,
            opts.dry_run,
            "specify both --width and --height together",
        );
    }
    let width = width_opt.unwrap_or(DEFAULT_STILL_WIDTH);
    let height = height_opt.unwrap_or(DEFAULT_STILL_HEIGHT);
    let extra_refs: Vec<PathBuf> = match collect_string_list(args, "ref", "--ref") {
        Ok(v) => v.into_iter().map(PathBuf::from).collect(),
        Err(e) => return CommandOutcome::err("live-gpu-still", 2, opts.dry_run, e),
    };
    let no_set_ref = match parse_bool_flag(args, "no_set_ref", "--no-set-ref") {
        Ok(v) => v,
        Err(e) => return CommandOutcome::err("live-gpu-still", 2, opts.dry_run, e),
    };
    let set_ref_ids = match collect_string_list(args, "set_ref", "--set-ref") {
        Ok(v) => split_set_ref_ids(v),
        Err(e) => return CommandOutcome::err("live-gpu-still", 2, opts.dry_run, e),
    };
    let no_object_ref = match parse_bool_flag(args, "no_object_ref", "--no-object-ref") {
        Ok(v) => v,
        Err(e) => return CommandOutcome::err("live-gpu-still", 2, opts.dry_run, e),
    };
    let provider_opt = match parse_nonempty_str_opt(args, "provider", "--provider", false) {
        Ok(Some(raw)) => match StillProviderKind::parse_strict(&raw) {
            Ok(p) => Some(p),
            Err(e) => return CommandOutcome::err("live-gpu-still", 2, opts.dry_run, e.to_string()),
        },
        Ok(None) => None,
        Err(e) => return CommandOutcome::err("live-gpu-still", 2, opts.dry_run, e),
    };
    let profile_opt = match parse_nonempty_str_opt(args, "profile", "--profile", false) {
        Ok(Some(raw)) => match PImageQuantProfile::parse_strict(&raw) {
            Ok(p) => Some(p),
            Err(e) => return CommandOutcome::err("live-gpu-still", 2, opts.dry_run, e.to_string()),
        },
        Ok(None) => None,
        Err(e) => return CommandOutcome::err("live-gpu-still", 2, opts.dry_run, e),
    };
    let upsample = if args.get("upsample").is_some() {
        match parse_bool_flag(args, "upsample", "--upsample") {
            Ok(v) => v,
            Err(e) => return CommandOutcome::err("live-gpu-still", 2, opts.dry_run, e),
        }
    } else {
        true
    };
    let mp_opt = match parse_u32_opt(args, "mp", "--mp") {
        Ok(v) => v,
        Err(e) => return CommandOutcome::err("live-gpu-still", 2, opts.dry_run, e),
    };
    let mask_opt = match parse_nonempty_str_opt(args, "mask", "--mask", false) {
        Ok(v) => v.map(PathBuf::from),
        Err(e) => return CommandOutcome::err("live-gpu-still", 2, opts.dry_run, e),
    };
    let bbox_opt = match parse_nonempty_str_opt(args, "bbox", "--bbox", false) {
        Ok(Some(raw)) => match parse_bbox_csv(&raw) {
            Ok(b) => Some(b),
            Err(e) => return CommandOutcome::err("live-gpu-still", 2, opts.dry_run, e),
        },
        Ok(None) => None,
        Err(e) => return CommandOutcome::err("live-gpu-still", 2, opts.dry_run, e),
    };

    let explicit_style = match parse_nonempty_str_opt(args, "style", "--style", false) {
        Ok(Some(raw)) => match parse_correction_prompt_style(&raw) {
            Ok(s) => Some(s),
            Err(e) => return CommandOutcome::err("live-gpu-still", 2, opts.dry_run, e),
        },
        Ok(None) => None,
        Err(e) => return CommandOutcome::err("live-gpu-still", 2, opts.dry_run, e),
    };

    let pf_opt = match parse_nonempty_str_opt(args, "prompt_file", "--prompt-file", false) {
        Ok(v) => v,
        Err(e) => return CommandOutcome::err("live-gpu-still", 2, opts.dry_run, e),
    };
    let change_opt = match parse_nonempty_str_opt(args, "change", "--change", true) {
        Ok(v) => v,
        Err(e) => return CommandOutcome::err("live-gpu-still", 2, opts.dry_run, e),
    };
    let prompt_opt = match parse_nonempty_str_opt(args, "prompt", "--prompt", true) {
        Ok(v) => v,
        Err(e) => return CommandOutcome::err("live-gpu-still", 2, opts.dry_run, e),
    };

    let prompt_sources = usize::from(pf_opt.is_some())
        + usize::from(change_opt.is_some())
        + usize::from(prompt_opt.is_some());
    if prompt_sources > 1 {
        return CommandOutcome::err(
            "live-gpu-still",
            2,
            opts.dry_run,
            "specify only one of --prompt-file, --change, or --prompt",
        );
    }
    if prompt_sources == 0 {
        return CommandOutcome::err(
            "live-gpu-still",
            2,
            opts.dry_run,
            "live-gpu-still requires one of --prompt-file, --change, or --prompt",
        );
    }
    if explicit_style.is_some() && change_opt.is_none() {
        return CommandOutcome::err(
            "live-gpu-still",
            2,
            opts.dry_run,
            "--style can only be used with --change or --write-jobs",
        );
    }

    let mut req = SingleLiveStillRequest::new(images, seed);
    req.explicit_user_confirmed = confirmed;
    req.width = width;
    req.height = height;
    req.explicit_dims = explicit_dims;
    req.provider = provider_opt;
    req.quant_profile = profile_opt;
    req.upsample = upsample;
    req.mp = mp_opt;
    req.extra_refs = extra_refs;
    req.no_set_ref = no_set_ref;
    req.set_ref_ids = set_ref_ids;
    req.no_object_ref = no_object_ref;
    req.mask_image = mask_opt;
    req.region_bbox = bbox_opt;
    req.shot_id = match parse_nonempty_str_opt(args, "shot", "--shot", false) {
        Ok(v) => v,
        Err(e) => return CommandOutcome::err("live-gpu-still", 2, opts.dry_run, e),
    };
    req.out_path = match parse_nonempty_str_opt(args, "out", "--out", false) {
        Ok(v) => v.map(PathBuf::from),
        Err(e) => return CommandOutcome::err("live-gpu-still", 2, opts.dry_run, e),
    };
    if let Some(pf) = pf_opt {
        req.prompt_file = Some(PathBuf::from(pf));
        req.prompt_style = CorrectionPromptStyle::Verbatim;
    } else if let Some(change) = change_opt {
        req.prompt_text = Some(change);
        req.prompt_style = explicit_style.unwrap_or(CorrectionPromptStyle::CameraCorrection);
    } else if let Some(p) = prompt_opt {
        req.prompt_text = Some(p);
        req.prompt_style = CorrectionPromptStyle::Verbatim;
    }

    match parse_nonempty_str_opt(args, "node", "--node", false) {
        Ok(Some(node)) => req.target_node_id = node,
        Ok(None) => {}
        Err(e) => return CommandOutcome::err("live-gpu-still", 2, opts.dry_run, e),
    }
    match parse_u32_opt(args, "gpu", "--gpu") {
        Ok(Some(g)) => req.target_gpu_index = g,
        Ok(None) => {}
        Err(e) => return CommandOutcome::err("live-gpu-still", 2, opts.dry_run, e),
    }
    match parse_u64_opt(args, "max_wait_secs", "--max-wait-secs") {
        Ok(Some(0)) => {
            return CommandOutcome::err(
                "live-gpu-still",
                2,
                opts.dry_run,
                "--max-wait-secs must be >= 1",
            )
        }
        Ok(Some(secs)) => req.timeouts.max_wait = Duration::from_secs(secs.clamp(1, 86_400)),
        Ok(None) => {}
        Err(e) => return CommandOutcome::err("live-gpu-still", 2, opts.dry_run, e),
    }
    match parse_nonempty_str_opt(args, "endpoint", "--endpoint", false) {
        Ok(Some(ep)) => req = req.with_approved_endpoint(ep),
        Ok(None) => {}
        Err(e) => return CommandOutcome::err("live-gpu-still", 2, opts.dry_run, e),
    }

    if opts.dry_run {
        return match dry_run_single_live_still_job(root, &req) {
            Ok(rep) => {
                let graph_pretty = serde_json::to_string_pretty(&rep.workflow)
                    .unwrap_or_else(|_| "{}".into());
                let human = format!(
                    "live-gpu-still (dry-run): provider={} shot={:?} {} {} target={}:gpu{} endpoint={} {}x{} seed={}\n{}",
                    rep.provider.as_str(),
                    rep.shot_id,
                    format_set_ref_summary(&rep.set_ref_provenance),
                    format_object_ref_summary(&rep.object_ref_provenance),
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
                "live-gpu-still: provider={} candidate={:?} {} {} path={} {}x{} prompt_id={}",
                rep.provider.as_str(),
                rep.candidate_id,
                format_set_ref_summary(&rep.set_ref_provenance),
                format_object_ref_summary(&rep.object_ref_provenance),
                rep.image_rel_path,
                rep.width,
                rep.height,
                rep.prompt_id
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
