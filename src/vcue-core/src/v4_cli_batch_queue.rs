//! CLI handler for `vcue render-batch-queue` (multi-job sequential GPU queue ported from
//! `q.py` + `go.py`, gated by `gpu_policy.json` `max_batch_jobs`).

use crate::commands::{CommandOutcome, DispatchOptions};
use crate::render_batch_queue::{
    discard_batch_active_checkpoint, dry_run_render_batch_queue, inspect_batch_active_checkpoint,
    load_render_batch_job_files, run_render_batch_queue, RenderBatchQueueConfig,
};
use serde_json::{json, Value};
use std::path::{Path, PathBuf};
use std::sync::atomic::AtomicBool;
use std::sync::Arc;
use std::time::Duration;

fn collect_job_files(args: &Value) -> Result<Vec<PathBuf>, String> {
    let Some(val) = args.get("jobs") else {
        return Err("missing required flag --jobs <jobs.json>".to_string());
    };
    let mut out = Vec::new();
    match val {
        Value::String(s) => {
            let trimmed = s.trim();
            if trimmed.is_empty() {
                return Err("flag --jobs requires a non-empty file path".to_string());
            }
            out.push(PathBuf::from(trimmed));
        }
        Value::Array(arr) => {
            for item in arr {
                let s = item
                    .as_str()
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .ok_or_else(|| "each --jobs entry must be a non-empty path".to_string())?;
                out.push(PathBuf::from(s));
            }
        }
        _ => return Err("flag --jobs requires a file path".to_string()),
    }
    if out.is_empty() {
        return Err("at least one --jobs <file.json> is required".to_string());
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

const ALLOWED_RENDER_BATCH_QUEUE_KEYS: &[&str] = &[
    "jobs",
    "node",
    "machine",
    "gpu",
    "endpoint",
    "budget_secs",
    "pause_ms",
    "retry_delay_ms",
    "max_wait_secs",
    "discard_active",
    "confirm_single_click",
];

pub(crate) fn cmd_render_batch_queue(
    root: &Path,
    args: &Value,
    opts: &DispatchOptions,
) -> CommandOutcome {
    if let Some(map) = args.as_object() {
        for key in map.keys() {
            if !ALLOWED_RENDER_BATCH_QUEUE_KEYS.contains(&key.as_str()) {
                return CommandOutcome::err(
                    "render-batch-queue",
                    2,
                    opts.dry_run,
                    format!("unknown flag '--{}'", key.replace('_', "-")),
                );
            }
        }
    }

    let discard_active = args
        .get("discard_active")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    if discard_active {
        let confirmed = args
            .get("confirm_single_click")
            .and_then(Value::as_bool)
            .unwrap_or(false);
        if !confirmed {
            return CommandOutcome::err(
                "render-batch-queue",
                2,
                opts.dry_run,
                "discard active batch checkpoint refused: explicit --confirm-single-click flag is required",
            );
        }
        let machine = args
            .get("machine")
            .or_else(|| args.get("node"))
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or("gpu1");
        if opts.dry_run {
            let had_active = inspect_batch_active_checkpoint(root, machine).unwrap_or(false);
            return CommandOutcome::ok(
                "render-batch-queue",
                true,
                json!({
                    "status": "dry_run",
                    "discard_active": true,
                    "machine": machine,
                    "had_active_job": had_active,
                }),
                format!(
                    "render-batch-queue --discard-active (dry-run): machine={machine} had_active_job={had_active}"
                ),
            );
        }
        return match discard_batch_active_checkpoint(root, machine, confirmed) {
            Ok(discarded) => CommandOutcome::ok(
                "render-batch-queue",
                false,
                json!({
                    "status": "ok",
                    "discard_active": true,
                    "machine": machine,
                    "discarded": discarded,
                }),
                format!(
                    "render-batch-queue --discard-active: machine={machine} discarded={discarded}"
                ),
            ),
            Err(e) => CommandOutcome::err("render-batch-queue", 1, false, e),
        };
    }

    let job_files = match collect_job_files(args) {
        Ok(v) => v,
        Err(e) => return CommandOutcome::err("render-batch-queue", 2, opts.dry_run, e),
    };
    let jobs = match load_render_batch_job_files(root, &job_files) {
        Ok(j) => j,
        Err(e) => return CommandOutcome::err("render-batch-queue", 1, opts.dry_run, e),
    };

    let mut cfg = RenderBatchQueueConfig::default();
    if let Some(node) = args
        .get("node")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        cfg.target_node_id = node.to_string();
        cfg.machine_name = node.to_string();
    }
    if let Some(machine) = args
        .get("machine")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        cfg.machine_name = machine.to_string();
    }
    match parse_u32_opt(args, "gpu", "--gpu") {
        Ok(Some(gpu)) => cfg.target_gpu_index = gpu,
        Ok(None) => {}
        Err(e) => return CommandOutcome::err("render-batch-queue", 2, opts.dry_run, e),
    }
    if let Some(ep) = args
        .get("endpoint")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        cfg = cfg.with_approved_endpoint(ep);
    }
    if let Some(val) = args.get("budget_secs") {
        let Some(budget) = val.as_f64().filter(|v| v.is_finite() && *v > 0.0) else {
            return CommandOutcome::err(
                "render-batch-queue",
                2,
                opts.dry_run,
                "flag --budget-secs requires a positive number",
            );
        };
        cfg.portion_budget_secs = budget;
    }
    match parse_u64_opt(args, "pause_ms", "--pause-ms") {
        Ok(Some(pause_ms)) => cfg.portion_release_pause_ms = pause_ms,
        Ok(None) => {}
        Err(e) => return CommandOutcome::err("render-batch-queue", 2, opts.dry_run, e),
    }
    match parse_u64_opt(args, "retry_delay_ms", "--retry-delay-ms") {
        Ok(Some(retry_ms)) => cfg.retry_delay_ms = retry_ms,
        Ok(None) => {}
        Err(e) => return CommandOutcome::err("render-batch-queue", 2, opts.dry_run, e),
    }
    match parse_u64_opt(args, "max_wait_secs", "--max-wait-secs") {
        Ok(Some(0)) => {
            return CommandOutcome::err(
                "render-batch-queue",
                2,
                opts.dry_run,
                "--max-wait-secs must be >= 1",
            )
        }
        Ok(Some(secs)) => cfg.timeouts.max_wait = Duration::from_secs(secs.clamp(1, 86_400)),
        Ok(None) => {}
        Err(e) => return CommandOutcome::err("render-batch-queue", 2, opts.dry_run, e),
    }

    if opts.dry_run {
        return match dry_run_render_batch_queue(root, &jobs, &cfg) {
            Ok(rep) => {
                let human = format!(
                    "render-batch-queue (dry-run): machine={} target={}:gpu{} endpoint={} total={} to_run={} skipped={} portions={} (max_batch_jobs={})",
                    rep.machine,
                    rep.node_id,
                    rep.gpu_index,
                    rep.endpoint,
                    rep.total_jobs,
                    rep.to_run_jobs,
                    rep.skipped_existing,
                    rep.portion_count,
                    rep.max_batch_jobs
                );
                CommandOutcome::ok(
                    "render-batch-queue",
                    true,
                    json!({ "status": "dry_run", "report": rep }),
                    human,
                )
            }
            Err(e) => CommandOutcome::err("render-batch-queue", 1, true, e),
        };
    }

    let cancel = Arc::new(AtomicBool::new(false));
    match run_render_batch_queue(root, &jobs, &cfg, cancel) {
        Ok(rep) => {
            let all_ok = rep.failed.is_empty() && rep.remaining.is_empty();
            let human = format!(
                "render-batch-queue ({}): completed={} (resumed={}) skipped={} failed={} remaining={} stopped_on_4_errors={}",
                rep.machine,
                rep.completed,
                rep.resumed,
                rep.skipped_existing,
                rep.failed.len(),
                rep.remaining.len(),
                rep.stopped_on_consecutive_errors
            );
            CommandOutcome {
                command: "render-batch-queue".to_string(),
                ok: all_ok,
                exit_code: if all_ok { 0 } else { 1 },
                dry_run: false,
                data: json!({
                    "status": if all_ok { "ok" } else { "incomplete" },
                    "report": rep,
                }),
                human_text: human,
            }
        }
        Err(e) => CommandOutcome::err("render-batch-queue", 1, false, e),
    }
}
