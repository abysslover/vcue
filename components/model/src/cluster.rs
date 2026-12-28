use serde::{Deserialize, Serialize};
use std::collections::BTreeSet;

/// Default reserved GPU node ID unconditionally excluded from VCUE scheduling.
pub const DEFAULT_RESERVED_GPU_NODE: &str = "reserved-llm";
/// Default reserved GPU index on [`DEFAULT_RESERVED_GPU_NODE`].
pub const DEFAULT_RESERVED_GPU_INDEX: u32 = 7;
/// Default canonical reserved GPU key (`reserved-llm:gpu7`).
pub const DEFAULT_RESERVED_GPU_KEY: &str = "reserved-llm:gpu7";
/// Runtime environment variable listing additional comma-separated `<host>:<gpu>` targets to block.
pub const ENV_VCUE_RESERVED_GPUS: &str = "VCUE_RESERVED_GPUS";

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum GpuRole {
    General,
    AudioLipsync,
    VideoSegment,
    /// Strictly reserved for Reserved Local LLM (e.g. reserved-llm:gpu7); never schedulable by vcue.
    ReservedLlm,
}

/// Parses a comma-separated `VCUE_RESERVED_GPUS` value into normalized lowercase entries.
pub fn parse_reserved_gpus_env(raw: &str) -> Vec<String> {
    raw.split(',')
        .map(|item| item.trim().to_ascii_lowercase())
        .filter(|item| !item.is_empty())
        .collect()
}

/// Reads `VCUE_RESERVED_GPUS` from the current process environment.
pub fn env_reserved_gpus() -> Vec<String> {
    match std::env::var(ENV_VCUE_RESERVED_GPUS) {
        Ok(raw) => parse_reserved_gpus_env(&raw),
        Err(_) => Vec::new(),
    }
}

fn is_reserved_in_list(entries: &[String], node_id: &str, gpu_index: u32) -> bool {
    let node_lower = node_id.trim().to_ascii_lowercase();
    let key_gpu = format!("{node_lower}:gpu{gpu_index}");
    let key_plain = format!("{node_lower}:{gpu_index}");
    entries
        .iter()
        .any(|entry| entry == &key_gpu || entry == &key_plain || entry == &node_lower)
}

/// Returns `true` if `(node_id, gpu_index)` is the built-in default reserved GPU (`reserved-llm:gpu7`).
pub fn is_default_reserved_gpu(node_id: &str, gpu_index: u32) -> bool {
    node_id.trim().eq_ignore_ascii_case(DEFAULT_RESERVED_GPU_NODE)
        && gpu_index == DEFAULT_RESERVED_GPU_INDEX
}

/// Returns `true` if `(node_id, gpu_index)` matches an entry in `VCUE_RESERVED_GPUS` (case-insensitive).
pub fn is_env_reserved_gpu(node_id: &str, gpu_index: u32) -> bool {
    is_reserved_in_list(&env_reserved_gpus(), node_id, gpu_index)
}

/// Returns `true` if `(node_id, gpu_index)` is unconditionally blocked by default or `VCUE_RESERVED_GPUS`.
pub fn is_reserved_gpu_target(node_id: &str, gpu_index: u32) -> bool {
    is_default_reserved_gpu(node_id, gpu_index) || is_env_reserved_gpu(node_id, gpu_index)
}

/// Returns `true` if a canonical GPU key (`<host>:gpu<idx>` or `<host>:<idx>`) is reserved.
pub fn is_reserved_gpu_key(gpu_key: &str) -> bool {
    let lower = gpu_key.trim().to_ascii_lowercase();
    if lower.is_empty() {
        return false;
    }
    if lower == DEFAULT_RESERVED_GPU_KEY {
        return true;
    }
    if let Some((node, rest)) = lower.rsplit_once(':') {
        let idx_str = rest.strip_prefix("gpu").unwrap_or(rest);
        if let Ok(idx) = idx_str.parse::<u32>() {
            if is_reserved_gpu_target(node, idx) {
                return true;
            }
        }
    }
    env_reserved_gpus().iter().any(|entry| entry == &lower)
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct GpuSlot {
    pub index: u32,
    pub name: String,
    pub vram_gb: u32,
    pub role: GpuRole,
    pub allow: bool,
    #[serde(default)]
    pub port: Option<u16>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ComputeNode {
    pub id: String,
    pub host: String,
    pub via: String,
    pub allow: bool,
    #[serde(default)]
    pub gpus: Vec<GpuSlot>,
    #[serde(default)]
    pub why_not: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct ComputeClusterConfigRaw {
    pub schema: String,
    pub default_node: String,
    pub nodes: Vec<ComputeNode>,
    #[serde(default)]
    pub never_gpus: Vec<String>,
}

/// Multi-node compute-env GPU cluster config enforcing the Reserved Local LLM GPU guard.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(try_from = "ComputeClusterConfigRaw")]
pub struct ComputeClusterConfig {
    pub schema: String,
    pub default_node: String,
    pub nodes: Vec<ComputeNode>,
    pub never_gpus: Vec<String>,
}

impl ComputeClusterConfig {
    /// Canonical identifier `<node_id>:gpu<index>` used in `never_gpus`.
    pub fn gpu_key(node_id: &str, gpu_index: u32) -> String {
        format!("{node_id}:gpu{gpu_index}")
    }

    pub fn node(&self, id: &str) -> Option<&ComputeNode> {
        self.nodes.iter().find(|n| n.id == id)
    }

    /// Returns true if `(node_id, gpu_index)` is strictly forbidden by default reserved GPU guard,
    /// `VCUE_RESERVED_GPUS`, `never_gpus`, or `GpuRole::ReservedLlm`.
    pub fn is_forbidden_gpu(&self, node_id: &str, gpu_index: u32) -> bool {
        if is_reserved_gpu_target(node_id, gpu_index) {
            return true;
        }
        let key = Self::gpu_key(node_id, gpu_index);
        if self
            .never_gpus
            .iter()
            .any(|n| n.eq_ignore_ascii_case(&key) || n.eq_ignore_ascii_case(node_id))
        {
            return true;
        }
        if let Some(node) = self.node(node_id) {
            if let Some(slot) = node.gpus.iter().find(|g| g.index == gpu_index) {
                if slot.role == GpuRole::ReservedLlm {
                    return true;
                }
            }
        }
        false
    }
}

impl TryFrom<ComputeClusterConfigRaw> for ComputeClusterConfig {
    type Error = String;

    fn try_from(raw: ComputeClusterConfigRaw) -> Result<Self, Self::Error> {
        let never: BTreeSet<String> = raw
            .never_gpus
            .iter()
            .map(|s| s.trim().to_ascii_lowercase())
            .collect();
        for node in &raw.nodes {
            let node_lower = node.id.trim().to_ascii_lowercase();
            if never.contains(&node_lower) && node.allow {
                return Err(format!(
                    "compute node '{}' is in never_gpus and cannot have allow=true",
                    node.id
                ));
            }
            for slot in &node.gpus {
                let key = ComputeClusterConfig::gpu_key(&node.id, slot.index);
                let key_lower = key.to_ascii_lowercase();
                if slot.role == GpuRole::ReservedLlm && slot.allow {
                    return Err(format!(
                        "GPU '{}' has role reserved_llm and cannot have allow=true",
                        key
                    ));
                }
                if is_reserved_gpu_target(&node.id, slot.index) && slot.allow {
                    return Err(format!(
                        "GPU '{}' is blocked by reserved GPU guard (default/VCUE_RESERVED_GPUS) and cannot have allow=true",
                        key
                    ));
                }
                if never.contains(&key_lower) && slot.allow {
                    return Err(format!(
                        "GPU '{}' is in never_gpus and cannot have allow=true",
                        key
                    ));
                }
            }
        }
        Ok(Self {
            schema: raw.schema,
            default_node: raw.default_node,
            nodes: raw.nodes,
            never_gpus: raw.never_gpus,
        })
    }
}
