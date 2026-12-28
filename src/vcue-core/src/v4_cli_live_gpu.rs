//! CLI handler for `vcue live-gpu-shot` enforcing single-click confirmation,
//! `allow_live_gpu`, reserved GPU policy, single approved endpoint policy (permanently
//! blocking `:18191`), and production external workflow template requirements.

use crate::commands::{CommandOutcome, DispatchOptions};
use crate::v4_live_gpu::{
    discard_active_live_gpu_record, inspect_active_live_gpu_job, submit_single_live_gpu_job,
    LiveGpuRenderMode, SingleLiveGpuJobRequest,
};
use crate::v4_live_gpu_workflow::{
    resolve_workflow_template_path, validate_workflow_template_requirement,
};
use crate::v4_pipeline_backends::load_or_default_catalog;
use serde_json::{json, Value};
use std::path::{Path, PathBuf};
use std::sync::atomic::AtomicBool;
use std::sync::Arc;
use std::time::Duration;
use vcue_job::{resolve_live_gpu_endpoint, validate_no_reserved_gpu};
use vcue_model::{ComputeClusterConfig, QualityTier};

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

pub(crate) fn cmd_live_gpu_shot(
    root: &Path,
    args: &Value,
    opts: &DispatchOptions,
) -> CommandOutcome {
    let confirmed = args
        .get("confirm_single_click")
        .and_then(|v| v.as_bool())
        .unwrap_or(false);
    if !confirmed {
        return CommandOutcome::err(
            "live-gpu-shot",
            2,
            opts.dry_run,
            "live GPU submission refused: explicit --confirm-single-click flag is required",
        );
    }
    let discard_active = args
        .get("discard_active")
        .and_then(|v| v.as_bool())
        .unwrap_or(false);
    if discard_active {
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
    let Some(shot_id) = args
        .get("shot")
        .and_then(|v| v.as_str())
        .map(str::trim)
        .filter(|s| !s.is_empty())
    else {
        return CommandOutcome::err(
            "live-gpu-shot",
            2,
            opts.dry_run,
            "missing required flag --shot <id>",
        );
    };
    let tier = match args.get("tier").and_then(|v| v.as_str()) {
        Some(raw) => match parse_tier_arg(raw) {
            Ok(t) => t,
            Err(e) => return CommandOutcome::err("live-gpu-shot", 2, opts.dry_run, e),
        },
        None => QualityTier::Draft,
    };

    let mut req = SingleLiveGpuJobRequest::draft_shot(shot_id).with_explicit_user_click();
    req.tier = tier;
    if let Some(g) = args
        .get("guidance")
        .and_then(|v| v.as_str())
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        req.mode = LiveGpuRenderMode::GuidedI2vOrV2v {
            guidance_path: PathBuf::from(g),
        };
    }
    if let Some(tpl) = args
        .get("workflow_template")
        .and_then(|v| v.as_str())
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        req.workflow_template_path = Some(PathBuf::from(tpl));
    }
    if let Some(secs) = args.get("max_wait_secs").and_then(|v| v.as_u64()) {
        req.timeouts.max_wait = Duration::from_secs(secs.clamp(1, 86_400));
    }
    if let Some(ep) = args
        .get("endpoint")
        .and_then(|v| v.as_str())
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        req = req.with_approved_endpoint(ep);
    }

    if opts.dry_run {
        let catalog = match load_or_default_catalog(root) {
            Ok(c) => c,
            Err(e) => return CommandOutcome::err("live-gpu-shot", 1, true, e),
        };
        if !catalog.allow_live_gpu {
            return CommandOutcome::err(
                "live-gpu-shot",
                1,
                true,
                "live GPU submission refused: ModelCatalog.allow_live_gpu is false",
            );
        }
        let gpu_key = ComputeClusterConfig::gpu_key(&req.target_node_id, req.target_gpu_index);
        if let Err(e) = validate_no_reserved_gpu(
            &req.target_node_id,
            req.target_gpu_index,
            &gpu_key,
            req.target_gpu_role,
        ) {
            return CommandOutcome::err("live-gpu-shot", 1, true, e.to_string());
        }
        let resolved_ep = match resolve_live_gpu_endpoint(&req.target_endpoint, &req.approved_endpoint) {
            Ok(ep) => ep,
            Err(e) => return CommandOutcome::err("live-gpu-shot", 1, true, e.to_string()),
        };
        let tpl_opt = resolve_workflow_template_path(root, req.workflow_template_path.as_deref());
        let require_tpl = cfg!(not(feature = "test-loopback")) || req.require_external_workflow_template;
        if let Err(e) = validate_workflow_template_requirement(tpl_opt.as_deref(), require_tpl) {
            return CommandOutcome::err("live-gpu-shot", 1, true, e);
        }
        let data = json!({
            "status": "dry_run",
            "shot_id": shot_id,
            "tier": tier.as_str(),
            "endpoint": resolved_ep,
            "max_wait_secs": req.timeouts.max_wait.as_secs(),
            "allow_live_gpu": catalog.allow_live_gpu,
        });
        let human = format!(
            "live-gpu-shot (dry-run): shot={} tier={} endpoint={}",
            shot_id,
            tier.as_str(),
            resolved_ep
        );
        return CommandOutcome::ok("live-gpu-shot", true, data, human);
    }

    let cancel = Arc::new(AtomicBool::new(false));
    match submit_single_live_gpu_job(root, &req, cancel) {
        Ok(report) => {
            let human = format!(
                "live-gpu-shot ({}): take={} path={} frames={}/{} mismatch={} prompt_id={}",
                report.shot_id,
                report.take_id,
                report.video_rel_path,
                report.frame_count,
                report.expected_frame_count,
                report.frame_count_mismatch,
                report.prompt_id
            );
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
