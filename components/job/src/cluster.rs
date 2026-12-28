//! Compute-env multi-node GPU dispatcher enforcing the Reserved Local LLM GPU guard.
//!
//! Routes:
//! - `local_a6000` (General)
//! - `gpu1` (General via Slurm tunnel)
//! - `reserved-llm`: GPU 0 (`AudioLipsync`), GPUs 1-6 (`VideoSegment`), GPU 7 (`ReservedLlm` -> REFUSED)
//! - Plus any runtime `<host>:<gpu>` targets listed in `VCUE_RESERVED_GPUS` (REFUSED)

use crate::{JobError, JobResult};
use serde::{Deserialize, Serialize};
use std::path::Path;
use vcue_model::{
    is_reserved_gpu_key, is_reserved_gpu_target, load_json, ComputeClusterConfig, ComputeNode,
    GpuRole, GpuSlot, SCHEMA_CLUSTER,
};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum WorkloadKind {
    General,
    AudioLipsync,
    VideoSegment,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ResolvedEndpoint {
    pub node_id: String,
    pub gpu_index: u32,
    pub gpu_key: String,
    pub role: GpuRole,
    pub url: String,
    pub via: String,
}

#[derive(Debug, Clone)]
pub struct ClusterDispatcher {
    config: ComputeClusterConfig,
}

impl ClusterDispatcher {
    pub fn load(path: impl AsRef<Path>) -> JobResult<Self> {
        let cfg: ComputeClusterConfig = load_json(path).map_err(|err| {
            let msg = err.to_string();
            if msg.contains("reserved_llm")
                || msg.contains("never_gpus")
                || msg.contains("VCUE_RESERVED_GPUS")
            {
                JobError::ServerRefused(msg)
            } else {
                JobError::Model(err)
            }
        })?;
        Self::new(cfg)
    }

    pub fn new(config: ComputeClusterConfig) -> JobResult<Self> {
        validate_cluster_invariants(&config)?;
        Ok(Self { config })
    }

    pub fn config(&self) -> &ComputeClusterConfig {
        &self.config
    }

    /// List all currently schedulable GPU endpoints for `workload`.
    /// Never includes `ReservedLlm`, `VCUE_RESERVED_GPUS`, `never_gpus`, or disabled nodes/slots.
    pub fn schedulable_slots(&self, workload: WorkloadKind) -> Vec<ResolvedEndpoint> {
        let mut exact = Vec::new();
        let mut general = Vec::new();

        for node in &self.config.nodes {
            if !node.allow
                || self
                    .config
                    .never_gpus
                    .iter()
                    .any(|n| n.eq_ignore_ascii_case(&node.id))
            {
                continue;
            }
            for slot in &node.gpus {
                if !slot.allow || self.config.is_forbidden_gpu(&node.id, slot.index) {
                    continue;
                }
                if slot.role == GpuRole::ReservedLlm {
                    continue;
                }
                let ep = make_endpoint(node, slot);
                match (workload, slot.role) {
                    (WorkloadKind::AudioLipsync, GpuRole::AudioLipsync)
                    | (WorkloadKind::VideoSegment, GpuRole::VideoSegment)
                    | (WorkloadKind::General, GpuRole::General) => exact.push(ep),
                    (WorkloadKind::AudioLipsync, GpuRole::General)
                    | (WorkloadKind::VideoSegment, GpuRole::General) => general.push(ep),
                    _ => {}
                }
            }
        }
        exact.extend(general);
        exact
    }

    /// Dynamically discovers all currently available, allowed GPU endpoints for `workload`
    /// from the validated cluster configuration.
    ///
    /// Delegates to `schedulable_slots`, never hardcodes GPU indices, and strictly excludes
    /// `reserved-llm:gpu7`, `VCUE_RESERVED_GPUS`, `GpuRole::ReservedLlm`, `never_gpus`, and `allow == false` slots.
    pub fn discover_available_gpus(&self, workload: WorkloadKind) -> Vec<ResolvedEndpoint> {
        self.schedulable_slots(workload)
            .into_iter()
            .filter(|ep| {
                !is_reserved_gpu_target(&ep.node_id, ep.gpu_index)
                    && !is_reserved_gpu_key(&ep.gpu_key)
                    && ep.role != GpuRole::ReservedLlm
            })
            .collect()
    }

    /// Resolve a specific `(node_id, gpu_index)` or pick the best allowed slot for `workload`.
    /// Strictly refuses any `ReservedLlm` slot, `VCUE_RESERVED_GPUS` target, `never_gpus` slot, or `allow == false` slot.
    pub fn resolve(
        &self,
        workload: WorkloadKind,
        preferred_node: Option<&str>,
        preferred_gpu: Option<u32>,
    ) -> JobResult<ResolvedEndpoint> {
        if let (Some(node_id), Some(gpu_idx)) = (preferred_node, preferred_gpu) {
            if self.config.is_forbidden_gpu(node_id, gpu_idx) {
                return Err(JobError::ServerRefused(format!(
                    "refused to schedule forbidden/reserved GPU '{}:gpu{}'",
                    node_id, gpu_idx
                )));
            }
            let node = self.config.node(node_id).ok_or_else(|| {
                JobError::ServerRefused(format!("unknown compute node '{node_id}'"))
            })?;
            if !node.allow {
                let why = node.why_not.as_deref().unwrap_or("node allow=false");
                return Err(JobError::ServerRefused(format!(
                    "compute node '{node_id}' is disabled: {why}"
                )));
            }
            let slot = node
                .gpus
                .iter()
                .find(|g| g.index == gpu_idx)
                .ok_or_else(|| {
                    JobError::ServerRefused(format!(
                        "GPU slot '{node_id}:gpu{gpu_idx}' not declared"
                    ))
                })?;
            if slot.role == GpuRole::ReservedLlm {
                return Err(JobError::ServerRefused(format!(
                    "GPU '{node_id}:gpu{gpu_idx}' is reserved for Reserved Local LLM"
                )));
            }
            if !slot.allow {
                return Err(JobError::ServerRefused(format!(
                    "GPU '{node_id}:gpu{gpu_idx}' is disabled (allow=false)"
                )));
            }
            if !role_accepts_workload(slot.role, workload) {
                return Err(JobError::ServerRefused(format!(
                    "GPU '{node_id}:gpu{gpu_idx}' role {:?} cannot run workload {:?}",
                    slot.role, workload
                )));
            }
            return Ok(make_endpoint(node, slot));
        }

        let candidates = self.schedulable_slots(workload);
        if let Some(node_id) = preferred_node {
            if self.config.never_gpus.iter().any(|n| n == node_id) {
                return Err(JobError::ServerRefused(format!(
                    "compute node '{node_id}' is in never_gpus"
                )));
            }
            if let Some(ep) = candidates.iter().find(|e| e.node_id == node_id) {
                return Ok(ep.clone());
            }
            return Err(JobError::ServerRefused(format!(
                "no allowed GPU on node '{node_id}' for workload {:?}",
                workload
            )));
        }

        // Prefer exact-role slots; fall back to default_node if available
        if let Some(ep) = candidates.first() {
            return Ok(ep.clone());
        }
        Err(JobError::ServerRefused(format!(
            "no allowed GPU available for workload {:?}",
            workload
        )))
    }

    /// Distribute `count` parallel jobs round-robin across all schedulable GPUs for `workload`.
    pub fn assign_parallel(
        &self,
        workload: WorkloadKind,
        count: usize,
    ) -> JobResult<Vec<ResolvedEndpoint>> {
        let pool = self.schedulable_slots(workload);
        if pool.is_empty() {
            return Err(JobError::ServerRefused(format!(
                "no schedulable GPUs for parallel workload {:?}",
                workload
            )));
        }
        Ok((0..count).map(|i| pool[i % pool.len()].clone()).collect())
    }
}

fn validate_cluster_invariants(cfg: &ComputeClusterConfig) -> JobResult<()> {
    if cfg.schema != SCHEMA_CLUSTER {
        return Err(JobError::ServerRefused(format!(
            "invalid cluster schema '{}', expected '{}'",
            cfg.schema, SCHEMA_CLUSTER
        )));
    }
    for node in &cfg.nodes {
        for slot in &node.gpus {
            let key = ComputeClusterConfig::gpu_key(&node.id, slot.index);
            if slot.role == GpuRole::ReservedLlm && slot.allow {
                return Err(JobError::ServerRefused(format!(
                    "GPU '{key}' is reserved_llm and cannot have allow=true"
                )));
            }
            if is_reserved_gpu_target(&node.id, slot.index) && slot.allow {
                return Err(JobError::ServerRefused(format!(
                    "GPU '{key}' is blocked by reserved GPU guard (default/VCUE_RESERVED_GPUS) and cannot have allow=true"
                )));
            }
            if cfg.never_gpus.iter().any(|n| n.eq_ignore_ascii_case(&key)) && slot.allow {
                return Err(JobError::ServerRefused(format!(
                    "GPU '{key}' is in never_gpus and cannot have allow=true"
                )));
            }
        }
    }
    Ok(())
}

fn role_accepts_workload(role: GpuRole, workload: WorkloadKind) -> bool {
    match (role, workload) {
        (GpuRole::ReservedLlm, _) => false,
        (GpuRole::General, _) => true,
        (GpuRole::AudioLipsync, WorkloadKind::AudioLipsync) => true,
        (GpuRole::VideoSegment, WorkloadKind::VideoSegment) => true,
        _ => false,
    }
}

fn make_endpoint(node: &ComputeNode, slot: &GpuSlot) -> ResolvedEndpoint {
    let url = if node.host.starts_with("http://") {
        if let Some(p) = slot.port {
            if node.host.matches(':').count() >= 2 {
                node.host.clone()
            } else {
                format!("{}:{p}", node.host.trim_end_matches('/'))
            }
        } else {
            node.host.clone()
        }
    } else {
        let port = slot.port.unwrap_or(8188);
        format!("http://{}:{port}", node.host)
    };
    ResolvedEndpoint {
        node_id: node.id.clone(),
        gpu_index: slot.index,
        gpu_key: ComputeClusterConfig::gpu_key(&node.id, slot.index),
        role: slot.role,
        url,
        via: node.via.clone(),
    }
}
