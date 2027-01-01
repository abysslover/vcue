//! CLI handler for `vcue render-batch-queue` (multi-job sequential GPU queue ported from
//! `q.py` + `go.py`, gated by `gpu_policy.json` `max_batch_jobs`).

use crate::cmd_helpers::parse_bool_flag;
use crate::commands::{CommandOutcome, DispatchOptions};
use crate::render_batch_queue::{
    discard_batch_active_checkpoint, discard_batch_active_checkpoints, dry_run_render_batch_queue,
    inspect_batch_active_checkpoint, load_render_batch_job_files, run_render_batch_queue,
    run_render_batch_queue_multi, RenderBatchQueueConfig,
};
use crate::render_batch_resume::discard_batch_active_checkpoint_for_gpu;
use crate::v4_live_gpu_lock::canonical_node_gpu_stem;
use crate::voice_silence_warn::append_voice_silence_warnings_human;
use serde_json::{json, Value};
use std::path::{Path, PathBuf};
use std::sync::atomic::AtomicBool;
use std::sync::Arc;
use std::time::Duration;
use vcue_job::canonical_gpu_machine_name;

fn reject_dash_value(flag: &str, val: &str) -> Result<String, String> {
    let trimmed = val.trim();
    if trimmed.is_empty() {
        return Err(format!("flag {flag} requires a non-empty value"));
    }
    if trimmed.starts_with('-') {
        return Err(format!(
            "flag {flag} value '{trimmed}' must not start with '-'"
        ));
    }
    Ok(trimmed.to_string())
}

fn parse_nonempty_str_opt(args: &Value, key: &str, flag: &str) -> Result<Option<String>, String> {
    let Some(val) = args.get(key) else {
        return Ok(None);
    };
    let s = match val {
        Value::String(s) => s.as_str(),
        _ => return Err(format!("flag {flag} requires a string value")),
    };
    reject_dash_value(flag, s).map(Some)
}

fn collect_job_files(args: &Value) -> Result<Vec<PathBuf>, String> {
    let Some(val) = args.get("jobs") else {
        return Err("missing required flag --jobs <jobs.json>".to_string());
    };
    let mut out = Vec::new();
    match val {
        Value::String(s) => {
            out.push(PathBuf::from(reject_dash_value("--jobs", s)?));
        }
        Value::Array(arr) => {
            for item in arr {
                let s = item
                    .as_str()
                    .ok_or_else(|| "each --jobs entry must be a non-empty path".to_string())?;
                out.push(PathBuf::from(reject_dash_value("--jobs", s)?));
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
    "cluster",
    "endpoint",
    "local_node",
    "local_endpoint",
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

    let discard_active = match parse_bool_flag(args, "discard_active", "--discard-active") {
        Ok(v) => v,
        Err(e) => return CommandOutcome::err("render-batch-queue", 2, opts.dry_run, e),
    };
    let confirmed = match parse_bool_flag(args, "confirm_single_click", "--confirm-single-click") {
        Ok(v) => v,
        Err(e) => return CommandOutcome::err("render-batch-queue", 2, opts.dry_run, e),
    };
    if discard_active {
        if !confirmed {
            return CommandOutcome::err(
                "render-batch-queue",
                2,
                opts.dry_run,
                "discard active batch checkpoint refused: explicit --confirm-single-click flag is required",
            );
        }
        let machine_opt = match parse_nonempty_str_opt(args, "machine", "--machine") {
            Ok(Some(m)) => Some(m),
            Ok(None) => match parse_nonempty_str_opt(args, "node", "--node") {
                Ok(n) => n,
                Err(e) => return CommandOutcome::err("render-batch-queue", 2, opts.dry_run, e),
            },
            Err(e) => return CommandOutcome::err("render-batch-queue", 2, opts.dry_run, e),
        };
        let raw_machine = machine_opt.as_deref().unwrap_or("gpu1");
        if raw_machine.eq_ignore_ascii_case("both") {
            let targets = ["local", "gpu1"];
            if opts.dry_run {
                let mut per_machine = Vec::new();
                let mut any_active = false;
                for m in targets {
                    let had = inspect_batch_active_checkpoint(root, m).unwrap_or(false);
                    any_active |= had;
                    per_machine.push(json!({ "machine": m, "had_active_job": had }));
                }
                return CommandOutcome::ok(
                    "render-batch-queue",
                    true,
                    json!({
                        "status": "dry_run",
                        "discard_active": true,
                        "machine": "both",
                        "had_active_job": any_active,
                        "machines": per_machine,
                    }),
                    format!(
                        "render-batch-queue --discard-active (dry-run): machine=both had_active_job={any_active}"
                    ),
                );
            }
            return match discard_batch_active_checkpoints(root, &targets, confirmed) {
                Ok(results) => {
                    let any_discarded = results.iter().any(|(_, d, _)| *d);
                    let per_machine: Vec<Value> = results
                        .iter()
                        .map(|(m, d, bp)| {
                            json!({
                                "machine": m,
                                "discarded": d,
                                "corrupt_backup": bp.as_ref().map(|p| p.display().to_string()),
                            })
                        })
                        .collect();
                    let human = format!(
                        "render-batch-queue --discard-active: machine=both discarded={any_discarded} (local={}, gpu1={})",
                        results.first().map(|(_, d, _)| *d).unwrap_or(false),
                        results.get(1).map(|(_, d, _)| *d).unwrap_or(false),
                    );
                    CommandOutcome::ok(
                        "render-batch-queue",
                        false,
                        json!({
                            "status": "ok",
                            "discard_active": true,
                            "machine": "both",
                            "discarded": any_discarded,
                            "machines": per_machine,
                        }),
                        human,
                    )
                }
                Err(e) => CommandOutcome::err("render-batch-queue", 1, false, e),
            };
        }

        let gpu_opt = match parse_u32_opt(args, "gpu", "--gpu") {
            Ok(v) => v,
            Err(e) => return CommandOutcome::err("render-batch-queue", 2, opts.dry_run, e),
        };
        let machine = match gpu_opt {
            Some(gpu_idx) => canonical_node_gpu_stem(raw_machine, gpu_idx),
            None => canonical_gpu_machine_name(raw_machine),
        };
        if opts.dry_run {
            let had_active = inspect_batch_active_checkpoint(root, &machine).unwrap_or(false);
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
        let discard_res = match gpu_opt {
            Some(gpu_idx) => {
                discard_batch_active_checkpoint_for_gpu(root, raw_machine, gpu_idx, confirmed)
            }
            None => discard_batch_active_checkpoint(root, &machine, confirmed),
        };
        return match discard_res {
            Ok((discarded, backup_opt)) => {
                let human = if let Some(ref bp) = backup_opt {
                    format!(
                        "render-batch-queue --discard-active: machine={machine} discarded={discarded} corrupt_backup={}",
                        bp.display()
                    )
                } else {
                    format!(
                        "render-batch-queue --discard-active: machine={machine} discarded={discarded}"
                    )
                };
                CommandOutcome::ok(
                    "render-batch-queue",
                    false,
                    json!({
                        "status": "ok",
                        "discard_active": true,
                        "machine": machine,
                        "discarded": discarded,
                        "corrupt_backup": backup_opt.map(|p| p.display().to_string()),
                    }),
                    human,
                )
            }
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
    let node_explicit = match parse_nonempty_str_opt(args, "node", "--node") {
        Ok(Some(node)) => {
            cfg.machine_name = canonical_gpu_machine_name(&node);
            cfg.target_node_id = node;
            true
        }
        Ok(None) => false,
        Err(e) => return CommandOutcome::err("render-batch-queue", 2, opts.dry_run, e),
    };
    let machine_arg = match parse_nonempty_str_opt(args, "machine", "--machine") {
        Ok(v) => v,
        Err(e) => return CommandOutcome::err("render-batch-queue", 2, opts.dry_run, e),
    };
    let run_both = machine_arg
        .as_deref()
        .is_some_and(|m| m.eq_ignore_ascii_case("both"));
    if let Some(ref machine) = machine_arg {
        if !run_both {
            let m_canon = canonical_gpu_machine_name(machine);
            if node_explicit {
                let n_canon = canonical_gpu_machine_name(&cfg.target_node_id);
                if m_canon != n_canon {
                    return CommandOutcome::err(
                        "render-batch-queue",
                        2,
                        opts.dry_run,
                        format!(
                            "conflicting flags: --machine '{machine}' does not match --node '{}'",
                            cfg.target_node_id
                        ),
                    );
                }
            } else {
                cfg.target_node_id = if m_canon == "local" {
                    "local_a6000".to_string()
                } else {
                    m_canon.clone()
                };
            }
            cfg.machine_name = m_canon;
        }
    }
    let local_node_arg = match parse_nonempty_str_opt(args, "local_node", "--local-node") {
        Ok(v) => v,
        Err(e) => return CommandOutcome::err("render-batch-queue", 2, opts.dry_run, e),
    };
    let local_endpoint_arg =
        match parse_nonempty_str_opt(args, "local_endpoint", "--local-endpoint") {
            Ok(v) => v,
            Err(e) => return CommandOutcome::err("render-batch-queue", 2, opts.dry_run, e),
        };
    if !run_both && (local_node_arg.is_some() || local_endpoint_arg.is_some()) {
        return CommandOutcome::err(
            "render-batch-queue",
            2,
            opts.dry_run,
            "--local-node and --local-endpoint can only be used with --machine both",
        );
    }
    match parse_u32_opt(args, "gpu", "--gpu") {
        Ok(Some(gpu)) => cfg.target_gpu_index = gpu,
        Ok(None) => {}
        Err(e) => return CommandOutcome::err("render-batch-queue", 2, opts.dry_run, e),
    }
    match parse_nonempty_str_opt(args, "cluster", "--cluster") {
        Ok(Some(cluster_path)) => cfg = cfg.with_cluster_path(cluster_path),
        Ok(None) => {}
        Err(e) => return CommandOutcome::err("render-batch-queue", 2, opts.dry_run, e),
    }
    match parse_nonempty_str_opt(args, "endpoint", "--endpoint") {
        Ok(Some(ep)) => cfg = cfg.with_approved_endpoint(ep),
        Ok(None) => {}
        Err(e) => return CommandOutcome::err("render-batch-queue", 2, opts.dry_run, e),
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

    if run_both {
        let primary_canon = canonical_gpu_machine_name(&cfg.target_node_id);
        if primary_canon == "local" {
            return CommandOutcome::err(
                "render-batch-queue",
                2,
                opts.dry_run,
                format!(
                    "conflicting flags: --machine both requires a non-local primary --node (got '{}')",
                    cfg.target_node_id
                ),
            );
        }
        let local_node = local_node_arg.unwrap_or_else(|| "local_a6000".to_string());
        if canonical_gpu_machine_name(&local_node) != "local" {
            return CommandOutcome::err(
                "render-batch-queue",
                2,
                opts.dry_run,
                format!(
                    "conflicting flags: --machine both requires a local --local-node ('local' or 'local_a6000', got '{local_node}')"
                ),
            );
        }
        cfg.machine_name = primary_canon;
        let mut local_cfg = cfg.clone();
        local_cfg.machine_name = "local".to_string();
        local_cfg.target_node_id = local_node;
        local_cfg.target_gpu_index = 0;
        local_cfg.target_endpoint.clear();
        local_cfg.approved_endpoint.clear();
        if let Some(ep) = local_endpoint_arg {
            local_cfg = local_cfg.with_approved_endpoint(ep);
        }
        if opts.dry_run {
            let gpu1_rep = match dry_run_render_batch_queue(root, &jobs, &cfg) {
                Ok(r) => r,
                Err(e) => return CommandOutcome::err("render-batch-queue", 1, true, e),
            };
            let local_rep = match dry_run_render_batch_queue(root, &jobs, &local_cfg) {
                Ok(r) => r,
                Err(e) => return CommandOutcome::err("render-batch-queue", 1, true, e),
            };
            if gpu1_rep.endpoint.trim_end_matches('/') == local_rep.endpoint.trim_end_matches('/') {
                return CommandOutcome::err(
                    "render-batch-queue",
                    2,
                    true,
                    format!(
                        "conflicting endpoints: --machine both resolved both machines to '{}'",
                        gpu1_rep.endpoint
                    ),
                );
            }
            let mut human = format!(
                "render-batch-queue (dry-run both): gpu1={} local={} total={} to_run={} portions={}",
                gpu1_rep.endpoint,
                local_rep.endpoint,
                gpu1_rep.total_jobs,
                gpu1_rep.to_run_jobs,
                gpu1_rep.portion_count,
            );
            append_voice_silence_warnings_human(&mut human, &gpu1_rep.voice_silence_warnings);
            let mut data = json!({ "status": "dry_run", "machines": [local_rep, gpu1_rep] });
            if !gpu1_rep.voice_silence_warnings.is_empty() {
                data["voice_silence_warnings"] = json!(gpu1_rep.voice_silence_warnings);
            }
            return CommandOutcome::ok("render-batch-queue", true, data, human);
        }
        let cancel = Arc::new(AtomicBool::new(false));
        return match run_render_batch_queue_multi(root, &jobs, &[local_cfg, cfg], cancel) {
            Ok(rep) => {
                let all_ok = rep.failed.is_empty()
                    && rep.remaining.is_empty()
                    && rep.machines.iter().all(|m| m.fatal_error.is_none());
                let mut human = format!(
                    "render-batch-queue (both): completed={} (resumed={}) skipped={} failed={} remaining={}",
                    rep.completed, rep.resumed, rep.skipped_existing, rep.failed.len(), rep.remaining.len()
                );
                if !rep.notes.is_empty() {
                    human.push_str(&format!(" | {}", rep.notes.join("; ")));
                }
                append_voice_silence_warnings_human(&mut human, &rep.voice_silence_warnings);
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
        };
    }

    if opts.dry_run {
        return match dry_run_render_batch_queue(root, &jobs, &cfg) {
            Ok(rep) => {
                let mut human = format!(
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
                if let Some(ref plan) = rep.transport_plan {
                    human.push_str(&format!(" transport={}", plan.kind().as_str()));
                }
                append_voice_silence_warnings_human(&mut human, &rep.voice_silence_warnings);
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
            let mut human = format!(
                "render-batch-queue ({}): completed={} (resumed={}) skipped={} failed={} remaining={} stopped_on_4_errors={}",
                rep.machine,
                rep.completed,
                rep.resumed,
                rep.skipped_existing,
                rep.failed.len(),
                rep.remaining.len(),
                rep.stopped_on_consecutive_errors
            );
            if !rep.notes.is_empty() {
                human.push_str(&format!(" | {}", rep.notes.join("; ")));
            }
            append_voice_silence_warnings_human(&mut human, &rep.voice_silence_warnings);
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
