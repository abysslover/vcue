//! Layer-2 hardware probing, `vcue_cluster.json` safe metadata persistence, and Lico
//! `vcue-worker` pipeline advisor orchestration.

use crate::v4_lico_bridge::{concise_lico_failure_reason, find_lico_bin};
use crate::v4_remarks_ops::{get_remarks_lico_session, normalize_lico_session_name};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};
use std::env;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use vcue_job::{
    apply_probe_to_cluster_config, bind_pipeline_for_hardware, build_vcue_worker_discovery_spec,
    classify_vram_gib, list_catalog_proposals, load_workspace_catalog_snapshot,
    parse_ncue_json_snapshot, parse_nvidia_smi_csv, probe_cluster_slots,
    probe_host_and_cluster_gpus, CatalogProposalSummary, HardwareBindingReport,
    HardwareProbePolicy, HardwareProbeResult, HardwareTier, LocalGpuSample, LocalProbeOutcome,
    ProbedGpuSlot, VcueWorkerDiscoverySpec, PROBE_SOURCE_CPU_FALLBACK, PROBE_SOURCE_NCUE_JSON,
    PROBE_SOURCE_NVIDIA_SMI, PROPOSALS_REL_DIR,
};
use vcue_model::{
    is_reserved_gpu_target, save_json_atomic, ClusterTransportConfig, ClusterTransportKind,
    ComputeClusterConfig, ComputeNodeWithTransport, GpuRole, GpuSlot, GpuSlotProfile,
    SCHEMA_CLUSTER,
};

pub const ENV_VCUE_PROBE_MOCK_CSV: &str = "VCUE_PROBE_MOCK_CSV";
pub const ENV_VCUE_PROBE_MOCK_NCUE_JSON: &str = "VCUE_PROBE_MOCK_NCUE_JSON";
pub const ENV_VCUE_PROBE_OFFLINE: &str = "VCUE_PROBE_OFFLINE";
pub const DISCOVERY_SPEC_FILENAME: &str = "_last_discovery_spec.json";
pub const CLUSTER_CONFIG_FILENAME: &str = "vcue_cluster.json";

#[derive(Debug, Clone, Default)]
pub struct ProbeHardwareRequest {
    pub apply: bool,
    pub dry_run: bool,
    pub include_remote_ssh: bool,
    pub allow_live_http_probe: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ProbeHardwareOutcome {
    pub applied: bool,
    pub dry_run: bool,
    pub cluster_path: String,
    pub cluster_created: bool,
    pub catalog_version: String,
    pub catalog_sha256: String,
    pub catalog_existed_on_disk: bool,
    pub probe_result: HardwareProbeResult,
    pub hardware_binding: HardwareBindingReport,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub local_probe_error: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct LicoDiscoveryDispatch {
    pub session: String,
    pub dispatched: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub warning: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PipelineAdvisorOutcome {
    pub dry_run: bool,
    pub hardware_binding: HardwareBindingReport,
    pub catalog_version: String,
    pub catalog_sha256: String,
    pub catalog_existed_on_disk: bool,
    pub pending_proposals: Vec<CatalogProposalSummary>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub discovery_spec: Option<VcueWorkerDiscoverySpec>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub discovery_spec_path: Option<String>,
    pub discovery_spec_written: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub lico_dispatch: Option<LicoDiscoveryDispatch>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub warnings: Vec<String>,
}

fn is_env_truthy(name: &str) -> bool {
    matches!(
        env::var(name).ok().as_deref().map(str::trim),
        Some("1") | Some("true") | Some("TRUE") | Some("yes") | Some("YES")
    )
}

/// Probes host/cluster GPUs while honoring deterministic test/offline overrides:
/// `VCUE_PROBE_MOCK_NCUE_JSON` > `VCUE_PROBE_MOCK_CSV` > `VCUE_PROBE_OFFLINE=1` > live probe.
pub fn probe_local_samples_with_env(include_remote_ssh: bool) -> Result<LocalProbeOutcome, String> {
    if let Ok(raw_json) = env::var(ENV_VCUE_PROBE_MOCK_NCUE_JSON) {
        let trimmed = raw_json.trim();
        if !trimmed.is_empty() {
            let samples = parse_ncue_json_snapshot(trimmed)?;
            let max_gib = samples.iter().map(|s| s.total_vram_gib).max().unwrap_or(0);
            let available = !samples.is_empty();
            return Ok(LocalProbeOutcome {
                available,
                samples,
                best_tier: classify_vram_gib(max_gib),
                probe_source: if available {
                    PROBE_SOURCE_NCUE_JSON
                } else {
                    PROBE_SOURCE_CPU_FALLBACK
                }
                .to_string(),
                error: None,
            });
        }
    }
    if let Ok(raw_csv) = env::var(ENV_VCUE_PROBE_MOCK_CSV) {
        let trimmed = raw_csv.trim();
        if !trimmed.is_empty() {
            let samples = parse_nvidia_smi_csv(trimmed);
            let max_gib = samples.iter().map(|s| s.total_vram_gib).max().unwrap_or(0);
            let available = !samples.is_empty();
            return Ok(LocalProbeOutcome {
                available,
                samples,
                best_tier: classify_vram_gib(max_gib),
                probe_source: if available {
                    PROBE_SOURCE_NVIDIA_SMI
                } else {
                    PROBE_SOURCE_CPU_FALLBACK
                }
                .to_string(),
                error: None,
            });
        }
    }
    if is_env_truthy(ENV_VCUE_PROBE_OFFLINE) {
        return Ok(LocalProbeOutcome {
            available: false,
            samples: Vec::new(),
            best_tier: HardwareTier::CpuOnly,
            probe_source: PROBE_SOURCE_CPU_FALLBACK.to_string(),
            error: None,
        });
    }
    Ok(probe_host_and_cluster_gpus(include_remote_ssh))
}

/// Filters out internal advisor discovery metadata (`_last_discovery_spec.json`) when listing
/// pending proposals from `.vcue/catalog-proposals/`.
pub fn filter_pending_proposals(
    proposals: Vec<CatalogProposalSummary>,
) -> Vec<CatalogProposalSummary> {
    let suffix = format!("/{DISCOVERY_SPEC_FILENAME}");
    proposals
        .into_iter()
        .filter(|p| {
            p.proposal_id != "_last_discovery_spec"
                && !p.file_path.ends_with(&suffix)
                && p.file_path != DISCOVERY_SPEC_FILENAME
        })
        .collect()
}

/// Constructs a safe, fail-closed `ClusterTransportConfig` when `vcue_cluster.json` does not
/// yet exist and `--apply` is requested. Never weakens `reserved_gpus` or `never_gpus`.
fn bootstrap_cluster_config_from_probe(
    probe: &HardwareProbeResult,
) -> Result<ClusterTransportConfig, String> {
    let mut never_set: BTreeSet<String> = BTreeSet::new();
    never_set.insert("reserved-llm:gpu7".to_string());
    for entry in &probe.policy_reserved_entries {
        let norm = entry.trim().to_string();
        if !norm.is_empty() {
            never_set.insert(norm);
        }
    }
    for slot in &probe.excluded_reserved_slots {
        if slot
            .reserved_reason
            .as_deref()
            .unwrap_or("")
            .contains("ReservedGpuBlocked")
        {
            never_set.insert(ComputeClusterConfig::gpu_key(&slot.node_id, slot.gpu_index));
        }
    }
    let never_lower: BTreeSet<String> = never_set.iter().map(|s| s.to_ascii_lowercase()).collect();

    let mut by_node: BTreeMap<String, Vec<&ProbedGpuSlot>> = BTreeMap::new();
    for slot in probe
        .probed_slots
        .iter()
        .chain(probe.excluded_reserved_slots.iter())
    {
        by_node.entry(slot.node_id.clone()).or_default().push(slot);
    }

    let mut nodes: Vec<ComputeNodeWithTransport> = Vec::new();
    for (node_id, slots) in by_node {
        let mut by_idx: BTreeMap<u32, &ProbedGpuSlot> = BTreeMap::new();
        for s in slots {
            by_idx
                .entry(s.gpu_index)
                .and_modify(|existing| {
                    if s.reserved {
                        *existing = s;
                    }
                })
                .or_insert(s);
        }

        let transport = by_idx
            .values()
            .next()
            .map(|s| s.transport)
            .unwrap_or(ClusterTransportKind::Http);
        let via = match transport {
            ClusterTransportKind::Http => "direct",
            ClusterTransportKind::SshTunnel => "ssh_tunnel",
            ClusterTransportKind::SlurmSrun => "slurm",
        }
        .to_string();
        let host = if node_id == "local" || node_id == "local_a6000" {
            "127.0.0.1".to_string()
        } else {
            node_id.clone()
        };

        let mut gpus = Vec::new();
        let mut reserved_gpus = Vec::new();
        let mut gpu_profiles = Vec::new();
        let mut gpu_endpoints = BTreeMap::new();

        for (&idx, s) in &by_idx {
            let key_lower = ComputeClusterConfig::gpu_key(&node_id, idx).to_ascii_lowercase();
            let is_res = s.reserved
                || is_reserved_gpu_target(&node_id, idx)
                || never_lower.contains(&key_lower);
            if is_res {
                reserved_gpus.push(idx);
                gpu_profiles.push(GpuSlotProfile {
                    index: idx,
                    endpoint: None,
                    remote_endpoint: None,
                    local_forward_port: None,
                    reserved: true,
                    label: Some(s.name.clone()),
                    probed_vram_gib: None,
                    hardware_tier: None,
                });
            }
            if let Some(ref ep) = s.endpoint {
                if !is_res {
                    gpu_endpoints.insert(idx, ep.clone());
                }
            }
            gpus.push(GpuSlot {
                index: idx,
                name: s.name.clone(),
                vram_gb: s.total_vram_gib,
                role: if is_res {
                    GpuRole::ReservedLlm
                } else {
                    GpuRole::General
                },
                allow: !is_res,
                port: None,
            });
        }

        let node_blocked = never_lower.contains(&node_id.to_ascii_lowercase());
        let node_allow = !node_blocked && gpus.iter().any(|g| g.allow);
        nodes.push(ComputeNodeWithTransport {
            id: node_id,
            host,
            via,
            allow: node_allow,
            gpus,
            why_not: (!node_allow)
                .then(|| "No allocatable non-reserved GPU slots on node".to_string()),
            transport,
            endpoint: None,
            reserved_gpus,
            ssh_host: None,
            remote_endpoint: None,
            local_forward_port: None,
            slurm_host: None,
            slurm_partition: None,
            slurm_gres: None,
            slurm_mem_gb: None,
            slurm_cpus: None,
            remote_work_dir: None,
            gpu_endpoints,
            gpu_profiles,
            probed_vram_gib: None,
            hardware_tier: None,
        });
    }

    if nodes.is_empty() {
        nodes.push(ComputeNodeWithTransport {
            id: "local".to_string(),
            host: "127.0.0.1".to_string(),
            via: "direct".to_string(),
            allow: false,
            gpus: Vec::new(),
            why_not: Some("No allocatable GPU detected (cpu-only)".to_string()),
            transport: ClusterTransportKind::Http,
            endpoint: None,
            reserved_gpus: Vec::new(),
            ssh_host: None,
            remote_endpoint: None,
            local_forward_port: None,
            slurm_host: None,
            slurm_partition: None,
            slurm_gres: None,
            slurm_mem_gb: None,
            slurm_cpus: None,
            remote_work_dir: None,
            gpu_endpoints: BTreeMap::new(),
            gpu_profiles: Vec::new(),
            probed_vram_gib: Some(0),
            hardware_tier: Some(HardwareTier::CpuOnly.as_str().to_string()),
        });
    }

    let default_node = probe
        .probed_slots
        .first()
        .map(|s| s.node_id.clone())
        .unwrap_or_else(|| nodes[0].id.clone());

    let mut cfg = ClusterTransportConfig {
        schema: SCHEMA_CLUSTER.to_string(),
        default_node,
        nodes,
        never_gpus: never_set.into_iter().collect(),
    };
    apply_probe_to_cluster_config(&mut cfg, probe);

    // Enforce all ClusterTransportConfig TryFrom reserved invariants before persisting.
    let val = serde_json::to_value(&cfg)
        .map_err(|e| format!("failed to serialize bootstrapped cluster config: {e}"))?;
    serde_json::from_value::<ClusterTransportConfig>(val)
        .map_err(|e| format!("bootstrapped cluster config failed invariant check: {e}"))
}

/// Deterministic hardware probe + auto-binding helper accepting injected [`LocalGpuSample`]s
/// and [`HardwareProbePolicy`], with optional atomic persistence to `vcue_cluster.json`.
pub fn probe_hardware_with_samples(
    root: &Path,
    req: &ProbeHardwareRequest,
    samples: &[LocalGpuSample],
    local_probe_error: Option<String>,
    policy: &HardwareProbePolicy,
) -> Result<ProbeHardwareOutcome, String> {
    let cluster_path = root.join(CLUSTER_CONFIG_FILENAME);
    let existing_cluster = if cluster_path.is_file() {
        Some(ClusterTransportConfig::load(&cluster_path)?)
    } else {
        None
    };

    let catalog_snap = load_workspace_catalog_snapshot(root)?;
    let catalog_version = catalog_snap
        .catalog
        .catalog_version
        .clone()
        .unwrap_or_else(|| "0.0.62".to_string());

    let probe_result = probe_cluster_slots(existing_cluster.as_ref(), samples, policy)?;
    let hardware_binding = bind_pipeline_for_hardware(&probe_result, &catalog_snap.catalog);

    let mut applied = false;
    let mut cluster_created = false;
    if req.apply && !req.dry_run {
        let updated = match existing_cluster {
            Some(mut cfg) => {
                apply_probe_to_cluster_config(&mut cfg, &probe_result);
                cfg
            }
            None => {
                cluster_created = true;
                bootstrap_cluster_config_from_probe(&probe_result)?
            }
        };
        save_json_atomic(&cluster_path, &updated)
            .map_err(|e| format!("failed to write {}: {e}", cluster_path.display()))?;
        applied = true;
    }

    Ok(ProbeHardwareOutcome {
        applied,
        dry_run: req.dry_run,
        cluster_path: cluster_path.display().to_string(),
        cluster_created,
        catalog_version,
        catalog_sha256: catalog_snap.sha256,
        catalog_existed_on_disk: catalog_snap.existed_on_disk,
        probe_result,
        hardware_binding,
        local_probe_error,
    })
}

/// Runs hardware probing and pipeline auto-binding for a workspace using environment policy
/// and live (or env-mocked) GPU samples.
pub fn probe_hardware_for_workspace(
    root: &Path,
    req: &ProbeHardwareRequest,
) -> Result<ProbeHardwareOutcome, String> {
    let local = probe_local_samples_with_env(req.include_remote_ssh)?;
    let policy = HardwareProbePolicy::from_env().with_live_http_probe(req.allow_live_http_probe);
    probe_hardware_with_samples(root, req, &local.samples, local.error, &policy)
}

fn dispatch_discovery_prompt_to_lico(
    session: &str,
    spec: &VcueWorkerDiscoverySpec,
) -> LicoDiscoveryDispatch {
    let Some(lico_bin) = find_lico_bin() else {
        return LicoDiscoveryDispatch {
            session: session.to_string(),
            dispatched: false,
            warning: Some(
                "lico CLI not found; discovery spec written locally without live session dispatch"
                    .to_string(),
            ),
        };
    };

    let sha_tag = &spec.base_catalog_sha256[..10.min(spec.base_catalog_sha256.len())];
    let req_id = format!("vcue_advisor_{sha_tag}_{}", spec.hardware_tier);
    let mut child = match Command::new(&lico_bin)
        .args(["session", "send", session, "-", "--request-id", &req_id])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
    {
        Ok(c) => c,
        Err(e) => {
            return LicoDiscoveryDispatch {
                session: session.to_string(),
                dispatched: false,
                warning: Some(format!(
                    "failed to spawn lico CLI for discovery dispatch: {e}"
                )),
            };
        }
    };

    if let Some(mut stdin) = child.stdin.take() {
        let _ = stdin.write_all(spec.prompt_text.as_bytes());
    }

    match child.wait_with_output() {
        Ok(output) if output.status.success() => LicoDiscoveryDispatch {
            session: session.to_string(),
            dispatched: true,
            warning: None,
        },
        Ok(output) => {
            let stdout = String::from_utf8_lossy(&output.stdout);
            let stderr = String::from_utf8_lossy(&output.stderr);
            let reason = concise_lico_failure_reason(output.status.code(), &stdout, &stderr);
            LicoDiscoveryDispatch {
                session: session.to_string(),
                dispatched: false,
                warning: Some(format!("lico session send warning ({reason})")),
            }
        }
        Err(e) => LicoDiscoveryDispatch {
            session: session.to_string(),
            dispatched: false,
            warning: Some(format!("failed waiting for lico CLI: {e}")),
        },
    }
}

/// Runs the pipeline advisor workflow: hardware probe + binding + pending catalog proposals +
/// optional `--refresh` discovery spec persistence and read-only Lico `vcue-worker` dispatch.
pub fn run_pipeline_advisor(
    root: &Path,
    refresh: bool,
    lico_session_override: Option<&str>,
    include_remote_ssh: bool,
    dry_run: bool,
) -> Result<PipelineAdvisorOutcome, String> {
    let probe_out = probe_hardware_for_workspace(
        root,
        &ProbeHardwareRequest {
            apply: false,
            dry_run,
            include_remote_ssh,
            allow_live_http_probe: false,
        },
    )?;

    let pending_proposals = filter_pending_proposals(list_catalog_proposals(root)?);
    let mut warnings = Vec::new();
    let mut discovery_spec = None;
    let mut discovery_spec_path = None;
    let mut discovery_spec_written = false;
    let mut lico_dispatch = None;

    if refresh {
        let tier = probe_out.hardware_binding.best_hardware_tier.as_str();
        let probed_vram = Some(probe_out.hardware_binding.max_allocatable_vram_gib);
        let spec = build_vcue_worker_discovery_spec(root, tier, probed_vram)?;
        let rel_path = format!("{PROPOSALS_REL_DIR}/{DISCOVERY_SPEC_FILENAME}");
        let abs_path: PathBuf = root.join(&rel_path);

        if !dry_run {
            save_json_atomic(&abs_path, &spec)
                .map_err(|e| format!("failed to write {}: {e}", abs_path.display()))?;
            discovery_spec_written = true;
        }

        let target_session = lico_session_override
            .and_then(normalize_lico_session_name)
            .or_else(|| get_remarks_lico_session(root).ok().flatten());

        if let Some(session) = target_session {
            if !dry_run {
                let disp = dispatch_discovery_prompt_to_lico(&session, &spec);
                if let Some(ref w) = disp.warning {
                    warnings.push(w.clone());
                }
                lico_dispatch = Some(disp);
            } else {
                lico_dispatch = Some(LicoDiscoveryDispatch {
                    session,
                    dispatched: false,
                    warning: Some("dry-run: skipped live Lico session dispatch".to_string()),
                });
            }
        }

        discovery_spec = Some(spec);
        discovery_spec_path = Some(rel_path);
    }

    Ok(PipelineAdvisorOutcome {
        dry_run,
        hardware_binding: probe_out.hardware_binding,
        catalog_version: probe_out.catalog_version,
        catalog_sha256: probe_out.catalog_sha256,
        catalog_existed_on_disk: probe_out.catalog_existed_on_disk,
        pending_proposals,
        discovery_spec,
        discovery_spec_path,
        discovery_spec_written,
        lico_dispatch,
        warnings,
    })
}
