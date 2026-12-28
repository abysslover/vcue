//! CLI handler for `vcue render-batch-queue` (multi-job sequential GPU queue ported from
//! `q.py` + `go.py`, gated by `gpu_policy.json` `max_batch_jobs`).

use crate::commands::{CommandOutcome, DispatchOptions};
use crate::render_batch_queue::{
    dry_run_render_batch_queue, load_render_batch_job_files, run_render_batch_queue,
    RenderBatchQueueConfig,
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
    if let Some(gpu) = args.get("gpu").and_then(Value::as_u64) {
        cfg.target_gpu_index = gpu as u32;
    }
    if let Some(ep) = args
        .get("endpoint")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        cfg = cfg.with_approved_endpoint(ep);
    }
    if let Some(budget) = args.get("budget_secs").and_then(Value::as_f64) {
        cfg.portion_budget_secs = budget;
    }
    if let Some(pause_ms) = args.get("pause_ms").and_then(Value::as_u64) {
        cfg.portion_release_pause_ms = pause_ms;
    }
    if let Some(retry_ms) = args.get("retry_delay_ms").and_then(Value::as_u64) {
        cfg.retry_delay_ms = retry_ms;
    }
    if let Some(secs) = args.get("max_wait_secs").and_then(Value::as_u64) {
        cfg.timeouts.max_wait = Duration::from_secs(secs.clamp(1, 86_400));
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
