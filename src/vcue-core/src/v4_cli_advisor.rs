//! CLI handlers for `probe-hardware`, `cluster probe`, `pipeline-advisor`, and `catalog-update`.

use crate::cmd_helpers::{parse_bool_flag, parse_cli_flags_for_command};
use crate::commands::{CommandOutcome, DispatchOptions};
use crate::v4_advisor::{
    filter_pending_proposals, probe_hardware_for_workspace, run_pipeline_advisor,
    PipelineAdvisorOutcome, ProbeHardwareOutcome, ProbeHardwareRequest,
};
use serde_json::{json, Value};
use std::path::Path;
use vcue_job::{
    apply_catalog_proposal, list_catalog_proposals, load_workspace_catalog_snapshot,
    review_catalog_proposal, rollback_catalog, CatalogApplyReport, CatalogReviewReport,
    CatalogRollbackReport, HardwareBindingReport,
};

fn opt_str(args: &Value, key: &str) -> Result<Option<String>, String> {
    let Some(val) = args.get(key) else {
        return Ok(None);
    };
    match val {
        Value::Null => Ok(None),
        Value::String(s) => {
            let t = s.trim();
            if t.is_empty() {
                Err(format!("flag --{} must not be empty", key.replace('_', "-")))
            } else {
                Ok(Some(t.to_string()))
            }
        }
        Value::Number(n) => Ok(Some(n.to_string())),
        Value::Bool(_) => Err(format!(
            "flag --{} requires a value",
            key.replace('_', "-")
        )),
        other => Err(format!(
            "flag --{} expects a string value; got '{other}'",
            key.replace('_', "-")
        )),
    }
}

fn opt_u32(args: &Value, key: &str) -> Result<Option<u32>, String> {
    let Some(val) = args.get(key) else {
        return Ok(None);
    };
    if val.is_null() {
        return Ok(None);
    }
    let Some(n) = val.as_u64() else {
        return Err(format!(
            "flag --{} expects a non-negative integer",
            key.replace('_', "-")
        ));
    };
    u32::try_from(n)
        .map(Some)
        .map_err(|_| format!("flag --{} exceeds u32 range", key.replace('_', "-")))
}

fn is_catalog_value_flag(tok: &str) -> bool {
    matches!(
        tok,
        "--root" | "--to" | "--proposal" | "--proposal-id" | "--id" | "--vram" | "--probed-vram"
    )
}

/// Peels positional sub-actions for `cluster` (`probe`) and `catalog-update`
/// (`list|review|apply|rollback` plus optional positional `<proposal_id>`).
pub(crate) fn parse_advisor_cli_args(
    cmd_id: &str,
    rest: &[String],
) -> Option<Result<(DispatchOptions, Value), String>> {
    match cmd_id {
        "cluster" => {
            let (action, flag_slice) = match rest.first() {
                Some(first) if !first.starts_with('-') => (Some(first.clone()), &rest[1..]),
                _ => (None, rest),
            };
            Some(parse_cli_flags_for_command(cmd_id, flag_slice).map(|(o, mut v)| {
                if let (Some(act), Some(m)) = (action, v.as_object_mut()) {
                    m.insert("action".to_string(), json!(act));
                }
                (o, v)
            }))
        }
        "catalog-update" => {
            let (action, after_action) = match rest.first() {
                Some(first) if !first.starts_with('-') => (Some(first.clone()), &rest[1..]),
                _ => (None, rest),
            };
            let mut flag_tokens: Vec<String> = Vec::with_capacity(after_action.len());
            let mut positional_proposal: Option<String> = None;
            let mut i = 0usize;
            while i < after_action.len() {
                let tok = &after_action[i];
                if is_catalog_value_flag(tok) {
                    flag_tokens.push(tok.clone());
                    if i + 1 < after_action.len() && !after_action[i + 1].starts_with("--") {
                        flag_tokens.push(after_action[i + 1].clone());
                        i += 2;
                    } else {
                        i += 1;
                    }
                } else if tok.starts_with("--") {
                    flag_tokens.push(tok.clone());
                    i += 1;
                } else if positional_proposal.is_none()
                    && matches!(action.as_deref(), Some("review" | "apply"))
                {
                    positional_proposal = Some(tok.clone());
                    i += 1;
                } else {
                    flag_tokens.push(tok.clone());
                    i += 1;
                }
            }
            Some(parse_cli_flags_for_command(cmd_id, &flag_tokens).and_then(|(o, mut v)| {
                if let Some(m) = v.as_object_mut() {
                    if let Some(act) = action {
                        m.insert("action".to_string(), json!(act));
                    }
                    if let Some(pid) = positional_proposal {
                        if m.contains_key("proposal_id")
                            || m.contains_key("proposal")
                            || m.contains_key("id")
                        {
                            return Err(
                                "cannot specify both positional <proposal_id> and --id/--proposal"
                                    .to_string(),
                            );
                        }
                        m.insert("proposal_id".to_string(), json!(pid));
                    }
                }
                Ok((o, v))
            }))
        }
        _ => None,
    }
}

fn format_binding_summary(binding: &HardwareBindingReport) -> Vec<String> {
    let mut lines = Vec::new();
    lines.push(format!(
        "  probe_source={} | tier={} | max_allocatable_vram={} GiB | allow_live_gpu={}",
        binding.probe_source,
        binding.best_hardware_tier.as_str(),
        binding.max_allocatable_vram_gib,
        binding.allow_live_gpu
    ));

    if binding.probed_slots.is_empty() {
        lines.push("  allocatable_slots: none (cpu-only fallback)".to_string());
    } else {
        lines.push(format!(
            "  allocatable_slots ({}, load-balanced):",
            binding.probed_slots.len()
        ));
        for s in &binding.probed_slots {
            let util = s
                .util_pct
                .map(|u| format!(" util={u}%"))
                .unwrap_or_default();
            let load = s
                .host_load_1()
                .map(|l| format!(" load1={l:.2}"))
                .unwrap_or_default();
            lines.push(format!(
                "    - {}:gpu{} '{}' {}/{} GiB [{}] via {}{}{}",
                s.node_id,
                s.gpu_index,
                s.name,
                s.free_vram_gib,
                s.total_vram_gib,
                s.hardware_tier.as_str(),
                s.transport.as_str(),
                util,
                load
            ));
        }
    }

    if !binding.excluded_reserved_slots.is_empty() {
        lines.push(format!(
            "  excluded_reserved_slots ({}):",
            binding.excluded_reserved_slots.len()
        ));
        for s in &binding.excluded_reserved_slots {
            lines.push(format!(
                "    - {}:gpu{} ({})",
                s.node_id,
                s.gpu_index,
                s.reserved_reason.as_deref().unwrap_or("reserved")
            ));
        }
    }

    let still = &binding.recommended_still_provider;
    let tts = &binding.recommended_tts_provider;
    lines.push(format!(
        "  still_provider: {} (quant={} res={} via {})",
        still.provider,
        still.quant.as_deref().unwrap_or("none"),
        still.preferred_resolution.as_deref().unwrap_or("auto"),
        still.transport
    ));
    lines.push(format!(
        "  tts_provider: {} (quant={} via {})",
        tts.provider,
        tts.quant.as_deref().unwrap_or("none"),
        tts.transport
    ));
    lines.push(format!("  stage_bindings ({}):", binding.stage_bindings.len()));
    for sb in &binding.stage_bindings {
        let target = match (&sb.node_id, sb.gpu_index) {
            (Some(n), Some(g)) => format!("{n}:gpu{g}"),
            _ => sb.transport.clone(),
        };
        lines.push(format!(
            "    - {}: tier={} profile={} provider={} target={}",
            sb.stage.as_str(),
            sb.tier.as_str(),
            sb.profile_id,
            sb.provider,
            target
        ));
    }
    lines
}

fn format_probe_human(cmd_label: &str, out: &ProbeHardwareOutcome) -> String {
    let mut lines = vec![format!(
        "vcue {cmd_label}: tier={} ({} GiB) | source={} | applied={}{}",
        out.hardware_binding.best_hardware_tier.as_str(),
        out.hardware_binding.max_allocatable_vram_gib,
        out.hardware_binding.probe_source,
        out.applied,
        if out.dry_run { " (dry-run)" } else { "" }
    )];
    lines.extend(format_binding_summary(&out.hardware_binding));
    if out.applied {
        lines.push(format!(
            "  persisted: {} (created={})",
            out.cluster_path, out.cluster_created
        ));
    }
    lines.join("\n")
}

fn run_probe_command(
    cmd_id: &str,
    cmd_label: &str,
    root: &Path,
    args: &Value,
    opts: &DispatchOptions,
) -> CommandOutcome {
    let apply = match parse_bool_flag(args, "apply", "--apply") {
        Ok(b) => b,
        Err(e) => return CommandOutcome::err(cmd_id, 2, opts.dry_run, e),
    };
    let include_remote_ssh =
        match parse_bool_flag(args, "include_remote_ssh", "--include-remote-ssh") {
            Ok(b) => b,
            Err(e) => return CommandOutcome::err(cmd_id, 2, opts.dry_run, e),
        };
    let allow_live_http_probe = match parse_bool_flag(args, "probe_http", "--probe-http") {
        Ok(b) => b,
        Err(e) => return CommandOutcome::err(cmd_id, 2, opts.dry_run, e),
    };

    let req = ProbeHardwareRequest {
        apply,
        dry_run: opts.dry_run,
        include_remote_ssh,
        allow_live_http_probe,
    };

    match probe_hardware_for_workspace(root, &req) {
        Ok(out) => {
            let human = format_probe_human(cmd_label, &out);
            let data = json!({
                "status": if opts.dry_run { "dry_run" } else { "ok" },
                "applied": out.applied,
                "cluster_path": out.cluster_path,
                "cluster_created": out.cluster_created,
                "catalog_version": out.catalog_version,
                "catalog_sha256": out.catalog_sha256,
                "catalog_existed_on_disk": out.catalog_existed_on_disk,
                "hardware_binding": out.hardware_binding,
                "local_probe_error": out.local_probe_error,
            });
            CommandOutcome::ok(cmd_id, opts.dry_run, data, human)
        }
        Err(e) => CommandOutcome::err(cmd_id, 1, opts.dry_run, e),
    }
}

pub(crate) fn cmd_probe_hardware(
    root: &Path,
    args: &Value,
    opts: &DispatchOptions,
) -> CommandOutcome {
    run_probe_command("probe-hardware", "probe-hardware", root, args, opts)
}

pub(crate) fn cmd_cluster(root: &Path, args: &Value, opts: &DispatchOptions) -> CommandOutcome {
    let action = match opt_str(args, "action") {
        Ok(Some(a)) => a.to_ascii_lowercase().replace('_', "-"),
        Ok(None) => "probe".to_string(),
        Err(e) => return CommandOutcome::err("cluster", 2, opts.dry_run, e),
    };
    match action.as_str() {
        "probe" => run_probe_command("cluster", "cluster probe", root, args, opts),
        other => CommandOutcome::err(
            "cluster",
            2,
            opts.dry_run,
            format!("unknown cluster action '{other}' (expected probe)"),
        ),
    }
}

fn format_advisor_human(out: &PipelineAdvisorOutcome) -> String {
    let sha_pfx = &out.catalog_sha256[..12.min(out.catalog_sha256.len())];
    let mut lines = vec![format!(
        "vcue pipeline-advisor: tier={} ({} GiB) | catalog={} (sha256={}) | pending_proposals={}{}",
        out.hardware_binding.best_hardware_tier.as_str(),
        out.hardware_binding.max_allocatable_vram_gib,
        out.catalog_version,
        sha_pfx,
        out.pending_proposals.len(),
        if out.dry_run { " (dry-run)" } else { "" }
    )];
    lines.extend(format_binding_summary(&out.hardware_binding));
    for p in &out.pending_proposals {
        if let Some(ref err) = p.parse_error {
            lines.push(format!("  proposal: {} [PARSE ERROR: {err}]", p.proposal_id));
        } else {
            lines.push(format!(
                "  proposal: {} -> v{} ({} change(s), worker={})",
                p.proposal_id, p.catalog_version, p.change_count, p.worker_id
            ));
        }
    }
    if let Some(ref spec_path) = out.discovery_spec_path {
        lines.push(format!(
            "  discovery_spec: {} (written={})",
            spec_path, out.discovery_spec_written
        ));
    }
    if let Some(ref disp) = out.lico_dispatch {
        lines.push(format!(
            "  lico_dispatch: session={} dispatched={}",
            disp.session, disp.dispatched
        ));
    }
    for w in &out.warnings {
        lines.push(format!("  warning: {w}"));
    }
    lines.join("\n")
}

pub(crate) fn cmd_pipeline_advisor(
    root: &Path,
    args: &Value,
    opts: &DispatchOptions,
) -> CommandOutcome {
    let refresh = match parse_bool_flag(args, "refresh", "--refresh") {
        Ok(b) => b,
        Err(e) => return CommandOutcome::err("pipeline-advisor", 2, opts.dry_run, e),
    };
    let include_remote_ssh =
        match parse_bool_flag(args, "include_remote_ssh", "--include-remote-ssh") {
            Ok(b) => b,
            Err(e) => return CommandOutcome::err("pipeline-advisor", 2, opts.dry_run, e),
        };
    let lico_session = match opt_str(args, "lico_session") {
        Ok(v) => v,
        Err(e) => return CommandOutcome::err("pipeline-advisor", 2, opts.dry_run, e),
    };

    match run_pipeline_advisor(
        root,
        refresh,
        lico_session.as_deref(),
        include_remote_ssh,
        opts.dry_run,
    ) {
        Ok(out) => {
            let human = format_advisor_human(&out);
            let data = json!({
                "status": if opts.dry_run { "dry_run" } else { "ok" },
                "hardware_binding": out.hardware_binding,
                "catalog_version": out.catalog_version,
                "catalog_sha256": out.catalog_sha256,
                "catalog_existed_on_disk": out.catalog_existed_on_disk,
                "pending_proposals": out.pending_proposals,
                "discovery_spec": out.discovery_spec,
                "discovery_spec_path": out.discovery_spec_path,
                "discovery_spec_written": out.discovery_spec_written,
                "lico_dispatch": out.lico_dispatch,
                "warnings": out.warnings,
            });
            CommandOutcome::ok("pipeline-advisor", opts.dry_run, data, human)
        }
        Err(e) => CommandOutcome::err("pipeline-advisor", 1, opts.dry_run, e),
    }
}

fn resolve_proposal_id_arg(args: &Value) -> Result<String, String> {
    for key in ["proposal_id", "proposal", "id"] {
        if let Some(v) = opt_str(args, key)? {
            return Ok(v);
        }
    }
    Err("missing required <proposal_id> (pass positional <proposal_id> or --id <proposal_id>)"
        .to_string())
}

fn resolve_probed_vram_for_catalog(
    root: &Path,
    args: &Value,
) -> Result<Option<u32>, String> {
    if let Some(v) = opt_u32(args, "vram")? {
        return Ok(Some(v));
    }
    if let Some(v) = opt_u32(args, "probed_vram")? {
        return Ok(Some(v));
    }
    let include_remote_ssh =
        parse_bool_flag(args, "include_remote_ssh", "--include-remote-ssh")?;
    let out = probe_hardware_for_workspace(
        root,
        &ProbeHardwareRequest {
            apply: false,
            dry_run: true,
            include_remote_ssh,
            allow_live_http_probe: false,
        },
    )?;
    Ok(Some(out.probe_result.max_allocatable_vram_gib))
}

pub(crate) fn cmd_catalog_update(
    root: &Path,
    args: &Value,
    opts: &DispatchOptions,
) -> CommandOutcome {
    let action = match opt_str(args, "action") {
        Ok(Some(a)) => a.to_ascii_lowercase().replace('_', "-"),
        Ok(None) => "list".to_string(),
        Err(e) => return CommandOutcome::err("catalog-update", 2, opts.dry_run, e),
    };
    match action.as_str() {
        "list" => cmd_catalog_update_list(root, opts),
        "review" => cmd_catalog_update_review(root, args, opts),
        "apply" => cmd_catalog_update_apply(root, args, opts),
        "rollback" => cmd_catalog_update_rollback(root, args, opts),
        other => CommandOutcome::err(
            "catalog-update",
            2,
            opts.dry_run,
            format!("unknown catalog-update action '{other}' (expected list|review|apply|rollback)"),
        ),
    }
}

fn cmd_catalog_update_list(root: &Path, opts: &DispatchOptions) -> CommandOutcome {
    let snap = match load_workspace_catalog_snapshot(root) {
        Ok(s) => s,
        Err(e) => return CommandOutcome::err("catalog-update", 1, opts.dry_run, e),
    };
    let proposals = match list_catalog_proposals(root) {
        Ok(p) => filter_pending_proposals(p),
        Err(e) => return CommandOutcome::err("catalog-update", 1, opts.dry_run, e),
    };
    let catalog_version = snap
        .catalog
        .catalog_version
        .clone()
        .unwrap_or_else(|| "0.0.62".to_string());
    let sha_pfx = &snap.sha256[..12.min(snap.sha256.len())];
    let mut lines = vec![format!(
        "vcue catalog-update list: {} proposal(s) | active={} (sha256={})",
        proposals.len(),
        catalog_version,
        sha_pfx
    )];
    for p in &proposals {
        if let Some(ref err) = p.parse_error {
            lines.push(format!("  - {} [PARSE ERROR: {err}]", p.proposal_id));
        } else {
            lines.push(format!(
                "  - {} -> v{} ({} change(s), worker={}, base={})",
                p.proposal_id,
                p.catalog_version,
                p.change_count,
                p.worker_id,
                &p.base_catalog_sha256[..12.min(p.base_catalog_sha256.len())]
            ));
        }
    }
    CommandOutcome::ok(
        "catalog-update",
        opts.dry_run,
        json!({
            "status": "ok",
            "action": "list",
            "catalog_version": catalog_version,
            "catalog_sha256": snap.sha256,
            "catalog_existed_on_disk": snap.existed_on_disk,
            "count": proposals.len(),
            "proposals": proposals,
        }),
        lines.join("\n"),
    )
}

fn format_review_human(rep: &CatalogReviewReport) -> String {
    let mut lines = vec![format!(
        "vcue catalog-update review {}: target={} | valid={} | recommend={}",
        rep.proposal_id,
        rep.catalog_version,
        rep.valid,
        rep.lico_decision_card.recommend
    )];
    for d in &rep.diffs {
        lines.push(format!(
            "  - [{}] {} ({}): {}",
            d.op.as_str(),
            d.target_summary,
            d.license,
            d.benchmark_summary
        ));
        for fd in &d.field_diffs {
            lines.push(format!(
                "      {}: {} -> {}",
                fd.field,
                fd.before.as_deref().unwrap_or("<none>"),
                fd.after.as_deref().unwrap_or("<none>")
            ));
        }
    }
    for w in &rep.vram_warnings {
        lines.push(format!("  vram_warning: {w}"));
    }
    for err in &rep.validation_errors {
        lines.push(format!("  validation_error: {err}"));
    }
    lines.join("\n")
}

fn cmd_catalog_update_review(
    root: &Path,
    args: &Value,
    opts: &DispatchOptions,
) -> CommandOutcome {
    let proposal_id = match resolve_proposal_id_arg(args) {
        Ok(id) => id,
        Err(e) => return CommandOutcome::err("catalog-update", 2, opts.dry_run, e),
    };
    let probed_vram = match resolve_probed_vram_for_catalog(root, args) {
        Ok(v) => v,
        Err(e) => return CommandOutcome::err("catalog-update", 1, opts.dry_run, e),
    };
    match review_catalog_proposal(root, &proposal_id, probed_vram) {
        Ok(report) => {
            let human = format_review_human(&report);
            CommandOutcome::ok(
                "catalog-update",
                opts.dry_run,
                json!({
                    "status": "ok",
                    "action": "review",
                    "report": report,
                }),
                human,
            )
        }
        Err(e) => CommandOutcome::err("catalog-update", 1, opts.dry_run, e),
    }
}

fn format_apply_human(rep: &CatalogApplyReport) -> String {
    let mut lines = vec![format!(
        "vcue catalog-update apply {}: {} -> {} | applied={}{}",
        rep.proposal_id,
        rep.prev_version,
        rep.new_version,
        rep.applied,
        if rep.dry_run { " (dry-run)" } else { "" }
    )];
    lines.push(format!(
        "  sha256: {} -> {}",
        &rep.prev_sha256[..12.min(rep.prev_sha256.len())],
        &rep.new_catalog_sha256[..12.min(rep.new_catalog_sha256.len())]
    ));
    if let Some(ref arch) = rep.archive_path {
        lines.push(format!("  archive: {arch}"));
    }
    for w in &rep.vram_warnings {
        lines.push(format!("  vram_warning: {w}"));
    }
    lines.join("\n")
}

fn cmd_catalog_update_apply(
    root: &Path,
    args: &Value,
    opts: &DispatchOptions,
) -> CommandOutcome {
    let proposal_id = match resolve_proposal_id_arg(args) {
        Ok(id) => id,
        Err(e) => return CommandOutcome::err("catalog-update", 2, opts.dry_run, e),
    };
    let probed_vram = match resolve_probed_vram_for_catalog(root, args) {
        Ok(v) => v,
        Err(e) => return CommandOutcome::err("catalog-update", 1, opts.dry_run, e),
    };
    match apply_catalog_proposal(root, &proposal_id, opts.dry_run, probed_vram) {
        Ok(report) => {
            let human = format_apply_human(&report);
            CommandOutcome::ok(
                "catalog-update",
                opts.dry_run,
                json!({
                    "status": if opts.dry_run { "dry_run" } else { "ok" },
                    "action": "apply",
                    "report": report,
                }),
                human,
            )
        }
        Err(e) => CommandOutcome::err("catalog-update", 1, opts.dry_run, e),
    }
}

fn format_rollback_human(rep: &CatalogRollbackReport) -> String {
    format!(
        "vcue catalog-update rollback: {} -> {} (sha256={}) | restored={}{} | archive={}",
        rep.previous_version,
        rep.restored_version,
        &rep.restored_sha256[..12.min(rep.restored_sha256.len())],
        rep.restored,
        if rep.dry_run { " (dry-run)" } else { "" },
        rep.archive_path
    )
}

fn cmd_catalog_update_rollback(
    root: &Path,
    args: &Value,
    opts: &DispatchOptions,
) -> CommandOutcome {
    let target = match opt_str(args, "to") {
        Ok(t) => t,
        Err(e) => return CommandOutcome::err("catalog-update", 2, opts.dry_run, e),
    };
    match rollback_catalog(root, target.as_deref(), opts.dry_run) {
        Ok(report) => {
            let human = format_rollback_human(&report);
            CommandOutcome::ok(
                "catalog-update",
                opts.dry_run,
                json!({
                    "status": if opts.dry_run { "dry_run" } else { "ok" },
                    "action": "rollback",
                    "report": report,
                }),
                human,
            )
        }
        Err(e) => CommandOutcome::err("catalog-update", 1, opts.dry_run, e),
    }
}
