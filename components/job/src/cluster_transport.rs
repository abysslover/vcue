//! Pure-Rust transport planner and resolver for `vcue_cluster.json` (`http | ssh-tunnel | slurm-srun`).
//!
//! Resolves per-GPU endpoints and deterministic command plans directly from `vcue_cluster.json`
//! without intermediate shell wrappers or Python scripts, while strictly enforcing `reserved_gpus`
//! and built-in/env reserved GPU guards.

use crate::gpu_batch_scheduler::{canonical_gpu_machine_name, gpu_machine_lock_path, GpuMachineLock};
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};
use vcue_model::{
    ClusterTransportConfig, ClusterTransportKind, ComputeClusterConfig, ComputeNodeWithTransport,
    GpuRole, GpuSlot,
};

/// Canonical lock and checkpoint stem keyed by `(node_id, gpu_index)`.
///
/// Preserves legacy single-GPU stems (`"local"` for `("local" | "local_a6000", 0)` and
/// `"gpu1"` for `("gpu1", 0)`) for full backwards compatibility with `go.py` and existing tests;
/// every other `(node_id, gpu_index)` maps to `<sanitized_node_id>_gpu<gpu_index>` so multiple
/// GPUs on the same host (e.g. `gpu=0` and `gpu=1`) lock and checkpoint independently.
pub fn canonical_node_gpu_stem(node_id: &str, gpu_index: u32) -> String {
    let base = canonical_gpu_machine_name(node_id);
    if (base == "local" || base == "gpu1") && gpu_index == 0 {
        base
    } else {
        format!("{base}_gpu{gpu_index}")
    }
}

/// Resolves `$TMPDIR/g9/<node_gpu_stem>.lock` for `(node_id, gpu_index)`.
pub fn node_gpu_lock_path(node_id: &str, gpu_index: u32) -> Result<PathBuf, String> {
    let stem = canonical_node_gpu_stem(node_id, gpu_index);
    gpu_machine_lock_path(&stem).map_err(|e| e.to_string())
}

/// Attempts to acquire an exclusive non-blocking OS `flock` keyed by `(node_id, gpu_index)`.
pub fn try_acquire_node_gpu_lock(node_id: &str, gpu_index: u32) -> Result<GpuMachineLock, String> {
    let path = node_gpu_lock_path(node_id, gpu_index)?;
    GpuMachineLock::try_acquire_path(&path).map_err(|e| e.to_string())
}

/// Acquires an exclusive blocking OS `flock` keyed by `(node_id, gpu_index)`.
pub fn acquire_node_gpu_lock(node_id: &str, gpu_index: u32) -> Result<GpuMachineLock, String> {
    let path = node_gpu_lock_path(node_id, gpu_index)?;
    GpuMachineLock::acquire_path(&path).map_err(|e| e.to_string())
}

/// Resolved transport execution plan derived purely from `vcue_cluster.json`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "kebab-case")]
pub enum TransportPlan {
    Http {
        url: String,
    },
    SshTunnel {
        ssh_host: String,
        remote_endpoint: String,
        local_forward_port: u16,
        ssh_args: Vec<String>,
        local_url: String,
    },
    SlurmSrun {
        ssh_host: String,
        srun_args: Vec<String>,
        endpoint: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        remote_work_dir: Option<String>,
    },
}

impl TransportPlan {
    /// Returns the effective HTTP endpoint URL clients should connect to.
    pub fn effective_url(&self) -> &str {
        match self {
            Self::Http { url } => url.as_str(),
            Self::SshTunnel { local_url, .. } => local_url.as_str(),
            Self::SlurmSrun { endpoint, .. } => endpoint.as_str(),
        }
    }

    pub fn kind(&self) -> ClusterTransportKind {
        match self {
            Self::Http { .. } => ClusterTransportKind::Http,
            Self::SshTunnel { .. } => ClusterTransportKind::SshTunnel,
            Self::SlurmSrun { .. } => ClusterTransportKind::SlurmSrun,
        }
    }
}

/// Complete resolved transport target for a single `(node_id, gpu_index)` slot.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ResolvedGpuTransport {
    pub node_id: String,
    pub gpu_index: u32,
    pub gpu_key: String,
    pub role: GpuRole,
    pub transport: ClusterTransportKind,
    pub endpoint: String,
    pub plan: TransportPlan,
}

/// Loads `vcue_cluster.json` from `path` and resolves `(node_id, gpu_index)`.
pub fn resolve_node_gpu_transport_from_file(
    cluster_path: impl AsRef<Path>,
    node_id: &str,
    gpu_index: u32,
) -> Result<ResolvedGpuTransport, String> {
    let cluster = ClusterTransportConfig::load(cluster_path)?;
    resolve_node_gpu_transport(&cluster, node_id, gpu_index)
}

/// Pure-Rust transport resolver for `(node_id, gpu_index)` in `cluster`.
///
/// Enforces:
/// 1. `reserved_gpus` / `gpu_profiles.reserved` / `never_gpus` / `GpuRole::ReservedLlm` /
///    default & env reserved GPU guards (returning an explicit `ReservedGpuBlocked:` error),
/// 2. Node and slot `allow == true`,
/// 3. Safe host/endpoint validation with zero shell interpolation.
pub fn resolve_node_gpu_transport(
    cluster: &ClusterTransportConfig,
    node_id: &str,
    gpu_index: u32,
) -> Result<ResolvedGpuTransport, String> {
    cluster.validate_gpu_allowed(node_id, gpu_index)?;
    let node = cluster
        .node(node_id)
        .ok_or_else(|| format!("unknown compute node '{node_id}' in vcue_cluster.json"))?;
    let slot = node
        .gpus
        .iter()
        .find(|g| g.index == gpu_index)
        .ok_or_else(|| {
            format!(
                "GPU slot '{}' not declared in vcue_cluster.json",
                ComputeClusterConfig::gpu_key(node_id, gpu_index)
            )
        })?;

    let plan = match node.transport {
        ClusterTransportKind::Http => resolve_http_plan(node, slot, gpu_index)?,
        ClusterTransportKind::SshTunnel => resolve_ssh_tunnel_plan(node, slot, gpu_index)?,
        ClusterTransportKind::SlurmSrun => resolve_slurm_srun_plan(node, slot, gpu_index)?,
    };

    Ok(ResolvedGpuTransport {
        node_id: node.id.clone(),
        gpu_index,
        gpu_key: ComputeClusterConfig::gpu_key(&node.id, gpu_index),
        role: slot.role,
        transport: node.transport,
        endpoint: plan.effective_url().to_string(),
        plan,
    })
}

fn validate_safe_token(label: &str, raw: &str) -> Result<String, String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err(format!("invalid cluster transport {label}: must not be empty"));
    }
    if trimmed.chars().any(|c| c.is_whitespace() || c.is_control()) {
        return Err(format!(
            "invalid cluster transport {label} '{trimmed}': whitespace/control characters forbidden"
        ));
    }
    if trimmed.starts_with('-') {
        return Err(format!(
            "invalid cluster transport {label} '{trimmed}': leading '-' forbidden"
        ));
    }
    Ok(trimmed.to_string())
}

fn validate_http_url(label: &str, raw: &str) -> Result<String, String> {
    let trimmed = raw.trim().trim_end_matches('/');
    if trimmed.is_empty() {
        return Err(format!("invalid cluster transport {label}: empty URL"));
    }
    if trimmed.chars().any(|c| c.is_whitespace() || c.is_control()) {
        return Err(format!(
            "invalid cluster transport {label} '{trimmed}': whitespace/control characters forbidden"
        ));
    }
    let after_scheme = trimmed
        .strip_prefix("http://")
        .or_else(|| trimmed.strip_prefix("https://"))
        .ok_or_else(|| {
            format!("invalid cluster transport {label} '{trimmed}': must start with http:// or https://")
        })?;
    if after_scheme.is_empty() {
        return Err(format!(
            "invalid cluster transport {label} '{trimmed}': missing host"
        ));
    }
    Ok(trimmed.to_string())
}

fn fallback_endpoint_from_node(node: &ComputeNodeWithTransport, slot: &GpuSlot) -> String {
    let host = node.host.trim();
    if host.starts_with("http://") || host.starts_with("https://") {
        let base = host.trim_end_matches('/');
        if let Some(port) = slot.port {
            let after_scheme = base
                .strip_prefix("http://")
                .or_else(|| base.strip_prefix("https://"))
                .unwrap_or(base);
            if after_scheme.contains(':') {
                base.to_string()
            } else {
                format!("{base}:{port}")
            }
        } else {
            base.to_string()
        }
    } else {
        let port = slot.port.unwrap_or(8188);
        format!("http://{host}:{port}")
    }
}

fn parse_host_port_from_url(url: &str) -> Result<(String, u16), String> {
    let after_scheme = url
        .strip_prefix("http://")
        .or_else(|| url.strip_prefix("https://"))
        .ok_or_else(|| format!("invalid remote_endpoint '{url}': must use http:// or https://"))?;
    let authority = after_scheme.split(['/', '?', '#']).next().unwrap_or("");
    let host_port = authority
        .rsplit_once('@')
        .map(|(_, hp)| hp)
        .unwrap_or(authority);
    let (host, port_str) = if let Some(rest) = host_port.strip_prefix('[') {
        let (h, after) = rest
            .split_once(']')
            .ok_or_else(|| format!("invalid IPv6 host in remote_endpoint '{url}'"))?;
        let p = after
            .strip_prefix(':')
            .ok_or_else(|| format!("missing port in remote_endpoint '{url}'"))?;
        (format!("[{h}]"), p)
    } else {
        let (h, p) = host_port
            .rsplit_once(':')
            .ok_or_else(|| format!("missing explicit port in remote_endpoint '{url}'"))?;
        (h.to_string(), p)
    };
    let port = port_str
        .parse::<u16>()
        .map_err(|_| format!("invalid port '{port_str}' in remote_endpoint '{url}'"))?;
    if host.is_empty() || port == 0 {
        return Err(format!("invalid host/port in remote_endpoint '{url}'"));
    }
    Ok((host, port))
}

fn resolve_http_plan(
    node: &ComputeNodeWithTransport,
    slot: &GpuSlot,
    gpu_index: u32,
) -> Result<TransportPlan, String> {
    let raw_url = node
        .endpoint_for_gpu(gpu_index)
        .map(str::to_string)
        .unwrap_or_else(|| fallback_endpoint_from_node(node, slot));
    let url = validate_http_url("endpoint", &raw_url)?;
    Ok(TransportPlan::Http { url })
}

fn resolve_ssh_tunnel_plan(
    node: &ComputeNodeWithTransport,
    slot: &GpuSlot,
    gpu_index: u32,
) -> Result<TransportPlan, String> {
    let raw_ssh_host = node
        .ssh_host
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .or_else(|| {
            let h = node.host.trim();
            if !h.is_empty() && !h.starts_with("http://") && !h.starts_with("https://") {
                Some(h)
            } else {
                None
            }
        })
        .ok_or_else(|| {
            format!(
                "ssh-tunnel node '{}' missing required 'ssh_host'",
                node.id
            )
        })?;
    let ssh_host = validate_safe_token("ssh_host", raw_ssh_host)?;

    let raw_remote = node
        .remote_endpoint_for_gpu(gpu_index)
        .map(str::to_string)
        .or_else(|| slot.port.map(|p| format!("http://127.0.0.1:{p}")))
        .ok_or_else(|| {
            format!(
                "ssh-tunnel node '{}' GPU {} missing required 'remote_endpoint' (or slot.port)",
                node.id, gpu_index
            )
        })?;
    let remote_endpoint = validate_http_url("remote_endpoint", &raw_remote)?;
    let (remote_host, remote_port) = parse_host_port_from_url(&remote_endpoint)?;

    let local_forward_port = node
        .local_forward_port_for_gpu(gpu_index)
        .or(slot.port)
        .unwrap_or(remote_port);
    if local_forward_port == 0 {
        return Err(format!(
            "ssh-tunnel node '{}' GPU {} has invalid local_forward_port 0",
            node.id, gpu_index
        ));
    }

    let forward_spec = format!("127.0.0.1:{local_forward_port}:{remote_host}:{remote_port}");
    let ssh_args = vec![
        "-N".to_string(),
        "-o".to_string(),
        "ExitOnForwardFailure=yes".to_string(),
        "-o".to_string(),
        "BatchMode=yes".to_string(),
        "-L".to_string(),
        forward_spec,
        ssh_host.clone(),
    ];
    let local_url = format!("http://127.0.0.1:{local_forward_port}");

    Ok(TransportPlan::SshTunnel {
        ssh_host,
        remote_endpoint,
        local_forward_port,
        ssh_args,
        local_url,
    })
}

fn resolve_slurm_srun_plan(
    node: &ComputeNodeWithTransport,
    slot: &GpuSlot,
    gpu_index: u32,
) -> Result<TransportPlan, String> {
    let raw_slurm_host = node
        .slurm_host
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .or_else(|| {
            node.ssh_host
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
        })
        .or_else(|| {
            let h = node.host.trim();
            if !h.is_empty() && !h.starts_with("http://") && !h.starts_with("https://") {
                Some(h)
            } else {
                None
            }
        })
        .ok_or_else(|| {
            format!(
                "slurm-srun node '{}' missing required 'slurm_host'",
                node.id
            )
        })?;
    let ssh_host = validate_safe_token("slurm_host", raw_slurm_host)?;

    let mut srun_args = vec!["srun".to_string()];
    if let Some(ref part) = node.slurm_partition {
        let p = validate_safe_token("slurm_partition", part)?;
        srun_args.push("-p".to_string());
        srun_args.push(p);
    }
    if let Some(ref gres) = node.slurm_gres {
        let g = validate_safe_token("slurm_gres", gres)?;
        srun_args.push(format!("--gres={g}"));
    }
    if let Some(mem_gb) = node.slurm_mem_gb {
        if mem_gb == 0 {
            return Err(format!(
                "slurm-srun node '{}' has invalid slurm_mem_gb: 0",
                node.id
            ));
        }
        srun_args.push(format!("--mem={mem_gb}G"));
    }
    if let Some(cpus) = node.slurm_cpus {
        if cpus == 0 {
            return Err(format!(
                "slurm-srun node '{}' has invalid slurm_cpus: 0",
                node.id
            ));
        }
        srun_args.push(format!("--cpus-per-task={cpus}"));
    }
    let remote_work_dir = match node.remote_work_dir.as_deref() {
        Some(dir) if !dir.trim().is_empty() => {
            let safe_dir = validate_safe_token("remote_work_dir", dir)?;
            srun_args.push(format!("--chdir={safe_dir}"));
            Some(safe_dir)
        }
        _ => None,
    };

    let raw_endpoint = node
        .endpoint_for_gpu(gpu_index)
        .map(str::to_string)
        .or_else(|| {
            node.local_forward_port_for_gpu(gpu_index)
                .map(|p| format!("http://127.0.0.1:{p}"))
        })
        .unwrap_or_else(|| fallback_endpoint_from_node(node, slot));
    let endpoint = validate_http_url("endpoint", &raw_endpoint)?;

    Ok(TransportPlan::SlurmSrun {
        ssh_host,
        srun_args,
        endpoint,
        remote_work_dir,
    })
}
