//! Backwards-compatible transport profile schema for `vcue_cluster.json`.
//!
//! Supports `http`, `ssh-tunnel`, and `slurm-srun` profiles per node plus optional per-GPU
//! slot overrides (`gpu_endpoints`, `gpu_profiles`) and node-level `reserved_gpus` guards.

use crate::{
    is_reserved_gpu_target, load_json, ComputeClusterConfig, ComputeNode, GpuRole, GpuSlot,
};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;

/// Native cluster transport mode configured in `vcue_cluster.json`.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum ClusterTransportKind {
    #[default]
    Http,
    #[serde(alias = "ssh_tunnel")]
    SshTunnel,
    #[serde(alias = "slurm_srun")]
    SlurmSrun,
}

impl ClusterTransportKind {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Http => "http",
            Self::SshTunnel => "ssh-tunnel",
            Self::SlurmSrun => "slurm-srun",
        }
    }
}

/// Optional per-GPU slot override declared inside a node's `gpu_profiles` array.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct GpuSlotProfile {
    pub index: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub endpoint: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub remote_endpoint: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub local_forward_port: Option<u16>,
    #[serde(default)]
    pub reserved: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub label: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub probed_vram_gib: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub hardware_tier: Option<String>,
}

/// Compute node representation with optional native transport and per-GPU profile fields.
///
/// Every transport field carries `#[serde(default)]`, so existing `vcue_cluster.json` files
/// without these fields deserialize cleanly with zero breakage.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ComputeNodeWithTransport {
    pub id: String,
    pub host: String,
    pub via: String,
    pub allow: bool,
    #[serde(default)]
    pub gpus: Vec<GpuSlot>,
    #[serde(default)]
    pub why_not: Option<String>,
    #[serde(default)]
    pub transport: ClusterTransportKind,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub endpoint: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub reserved_gpus: Vec<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ssh_host: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub remote_endpoint: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub local_forward_port: Option<u16>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub slurm_host: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub slurm_partition: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub slurm_gres: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub slurm_mem_gb: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub slurm_cpus: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub remote_work_dir: Option<String>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub gpu_endpoints: BTreeMap<u32, String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub gpu_profiles: Vec<GpuSlotProfile>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub probed_vram_gib: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub hardware_tier: Option<String>,
}

impl ComputeNodeWithTransport {
    /// Projects this node into the base [`ComputeNode`] struct.
    pub fn to_compute_node(&self) -> ComputeNode {
        ComputeNode {
            id: self.id.clone(),
            host: self.host.clone(),
            via: self.via.clone(),
            allow: self.allow,
            gpus: self.gpus.clone(),
            why_not: self.why_not.clone(),
        }
    }

    /// Returns the matching per-GPU profile entry if declared.
    pub fn slot_profile(&self, gpu_index: u32) -> Option<&GpuSlotProfile> {
        self.gpu_profiles.iter().find(|p| p.index == gpu_index)
    }

    /// Returns `true` if `gpu_index` is hard-reserved by `reserved_gpus` or `gpu_profiles`.
    pub fn is_gpu_reserved(&self, gpu_index: u32) -> bool {
        self.reserved_gpus.contains(&gpu_index)
            || self
                .gpu_profiles
                .iter()
                .any(|p| p.index == gpu_index && p.reserved)
    }

    /// Resolves the preferred endpoint override for `gpu_index`:
    /// `gpu_profiles[gpu_index].endpoint` -> `gpu_endpoints[gpu_index]` -> `node.endpoint`.
    pub fn endpoint_for_gpu(&self, gpu_index: u32) -> Option<&str> {
        if let Some(ep) = self
            .slot_profile(gpu_index)
            .and_then(|p| p.endpoint.as_deref())
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            return Some(ep);
        }
        if let Some(ep) = self
            .gpu_endpoints
            .get(&gpu_index)
            .map(String::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            return Some(ep);
        }
        self.endpoint
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
    }

    /// Resolves the remote target URL for `ssh-tunnel` on `gpu_index`.
    pub fn remote_endpoint_for_gpu(&self, gpu_index: u32) -> Option<&str> {
        if let Some(ep) = self
            .slot_profile(gpu_index)
            .and_then(|p| p.remote_endpoint.as_deref())
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            return Some(ep);
        }
        self.remote_endpoint
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
    }

    /// Resolves the local tunnel forward port for `ssh-tunnel` on `gpu_index`.
    pub fn local_forward_port_for_gpu(&self, gpu_index: u32) -> Option<u16> {
        self.slot_profile(gpu_index)
            .and_then(|p| p.local_forward_port)
            .or(self.local_forward_port)
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct ClusterTransportConfigRaw {
    pub schema: String,
    pub default_node: String,
    pub nodes: Vec<ComputeNodeWithTransport>,
    #[serde(default)]
    pub never_gpus: Vec<String>,
}

/// Full round-trippable `vcue_cluster.json` configuration preserving native transport profiles.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(try_from = "ClusterTransportConfigRaw")]
pub struct ClusterTransportConfig {
    pub schema: String,
    pub default_node: String,
    pub nodes: Vec<ComputeNodeWithTransport>,
    pub never_gpus: Vec<String>,
}

impl ClusterTransportConfig {
    pub fn load(path: impl AsRef<Path>) -> Result<Self, String> {
        let p = path.as_ref();
        load_json::<Self>(p).map_err(|err| format!("invalid {}: {err}", p.display()))
    }

    pub fn node(&self, id: &str) -> Option<&ComputeNodeWithTransport> {
        self.nodes.iter().find(|n| n.id == id)
    }

    /// Returns `true` if `(node_id, gpu_index)` is blocked by the reserved GPU policy,
    /// `never_gpus`, node `reserved_gpus`, `gpu_profiles.reserved`, or `GpuRole::ReservedLlm`.
    pub fn is_reserved_gpu(&self, node_id: &str, gpu_index: u32) -> bool {
        if is_reserved_gpu_target(node_id, gpu_index) {
            return true;
        }
        let key = ComputeClusterConfig::gpu_key(node_id, gpu_index);
        if self
            .never_gpus
            .iter()
            .any(|n| n.eq_ignore_ascii_case(&key) || n.eq_ignore_ascii_case(node_id))
        {
            return true;
        }
        if let Some(node) = self.node(node_id) {
            if node.is_gpu_reserved(gpu_index) {
                return true;
            }
            if let Some(slot) = node.gpus.iter().find(|g| g.index == gpu_index) {
                if slot.role == GpuRole::ReservedLlm {
                    return true;
                }
            }
        }
        false
    }

    /// Validates that `(node_id, gpu_index)` is not reserved/forbidden and is explicitly allowed.
    /// Emits an explicit `ReservedGpuBlocked:` error prefix whenever any reserved guard triggers.
    pub fn validate_gpu_allowed(&self, node_id: &str, gpu_index: u32) -> Result<(), String> {
        let key = ComputeClusterConfig::gpu_key(node_id, gpu_index);
        if let Some(node) = self.node(node_id) {
            if node.is_gpu_reserved(gpu_index) {
                return Err(format!(
                    "ReservedGpuBlocked: GPU '{key}' is listed in reserved_gpus / gpu_profiles in vcue_cluster.json"
                ));
            }
        }
        if self.is_reserved_gpu(node_id, gpu_index) {
            return Err(format!(
                "ReservedGpuBlocked: forbidden reserved/blocked GPU '{key}' blocked by vcue_cluster.json"
            ));
        }
        let node = self
            .node(node_id)
            .ok_or_else(|| format!("unknown compute node '{node_id}' in vcue_cluster.json"))?;
        if !node.allow {
            let why = node
                .why_not
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .unwrap_or("node allow=false");
            return Err(format!(
                "compute node '{node_id}' is disabled (allow=false) in vcue_cluster.json: {why}"
            ));
        }
        let slot = node
            .gpus
            .iter()
            .find(|g| g.index == gpu_index)
            .ok_or_else(|| format!("GPU slot '{key}' not declared in vcue_cluster.json"))?;
        if slot.role == GpuRole::ReservedLlm {
            return Err(format!(
                "ReservedGpuBlocked: GPU '{key}' (role reserved_llm) blocked by vcue_cluster.json"
            ));
        }
        if !slot.allow {
            return Err(format!(
                "GPU '{key}' is disabled (allow=false) in vcue_cluster.json"
            ));
        }
        Ok(())
    }

    /// Projects this transport-enriched configuration into the legacy [`ComputeClusterConfig`].
    pub fn to_base_config(&self) -> Result<ComputeClusterConfig, String> {
        let mut never: BTreeSet<String> = self
            .never_gpus
            .iter()
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty())
            .collect();
        for node in &self.nodes {
            for &idx in &node.reserved_gpus {
                never.insert(ComputeClusterConfig::gpu_key(&node.id, idx));
            }
            for prof in &node.gpu_profiles {
                if prof.reserved {
                    never.insert(ComputeClusterConfig::gpu_key(&node.id, prof.index));
                }
            }
        }
        let base = ComputeClusterConfig {
            schema: self.schema.clone(),
            default_node: self.default_node.clone(),
            nodes: self.nodes.iter().map(|n| n.to_compute_node()).collect(),
            never_gpus: never.into_iter().collect(),
        };
        Ok(base)
    }
}

pub(crate) fn validate_node_reserved_invariants(
    node_id: &str,
    gpus: &[GpuSlot],
    reserved_gpus: &[u32],
    gpu_profiles: &[GpuSlotProfile],
    never_lower: &BTreeSet<String>,
) -> Result<(), String> {
    let reserved_set: BTreeSet<u32> = reserved_gpus
        .iter()
        .copied()
        .chain(gpu_profiles.iter().filter(|p| p.reserved).map(|p| p.index))
        .collect();
    for slot in gpus {
        let key = ComputeClusterConfig::gpu_key(node_id, slot.index);
        let key_lower = key.to_ascii_lowercase();
        if slot.role == GpuRole::ReservedLlm && slot.allow {
            return Err(format!(
                "ReservedGpuBlocked: GPU '{key}' has role reserved_llm and cannot have allow=true"
            ));
        }
        if reserved_set.contains(&slot.index) && slot.allow {
            return Err(format!(
                "ReservedGpuBlocked: GPU '{key}' is in reserved_gpus and cannot have allow=true"
            ));
        }
        if is_reserved_gpu_target(node_id, slot.index) && slot.allow {
            return Err(format!(
                "ReservedGpuBlocked: GPU '{key}' is blocked by reserved GPU guard (default/VCUE_RESERVED_GPUS) and cannot have allow=true"
            ));
        }
        if never_lower.contains(&key_lower) && slot.allow {
            return Err(format!(
                "ReservedGpuBlocked: GPU '{key}' is in never_gpus and cannot have allow=true"
            ));
        }
    }
    Ok(())
}

impl TryFrom<ClusterTransportConfigRaw> for ClusterTransportConfig {
    type Error = String;

    fn try_from(raw: ClusterTransportConfigRaw) -> Result<Self, Self::Error> {
        let never_lower: BTreeSet<String> = raw
            .never_gpus
            .iter()
            .map(|s| s.trim().to_ascii_lowercase())
            .collect();
        for node in &raw.nodes {
            let node_lower = node.id.trim().to_ascii_lowercase();
            if never_lower.contains(&node_lower) && node.allow {
                return Err(format!(
                    "ReservedGpuBlocked: compute node '{}' is in never_gpus and cannot have allow=true",
                    node.id
                ));
            }
            validate_node_reserved_invariants(
                &node.id,
                &node.gpus,
                &node.reserved_gpus,
                &node.gpu_profiles,
                &never_lower,
            )?;
        }
        Ok(Self {
            schema: raw.schema,
            default_node: raw.default_node,
            nodes: raw.nodes,
            never_gpus: raw.never_gpus,
        })
    }
}
