use serde::{Deserialize, Serialize};
use std::collections::BTreeSet;
use std::path::PathBuf;

/// Default reserved GPU node ID unconditionally excluded from VCUE scheduling.
pub const DEFAULT_RESERVED_GPU_NODE: &str = "reserved-llm";
/// Default reserved GPU index on [`DEFAULT_RESERVED_GPU_NODE`].
pub const DEFAULT_RESERVED_GPU_INDEX: u32 = 7;
/// Default canonical reserved GPU key (`reserved-llm:gpu7`).
pub const DEFAULT_RESERVED_GPU_KEY: &str = "reserved-llm:gpu7";
/// Runtime environment variable listing additional comma-separated `<host>:<gpu>` targets to block.
pub const ENV_VCUE_RESERVED_GPUS: &str = "VCUE_RESERVED_GPUS";
/// Optional environment variable overriding the local GPU policy JSON file path.
pub const ENV_VCUE_GPU_POLICY_PATH: &str = "VCUE_GPU_POLICY_PATH";
/// Default local GPU policy filename under `$XDG_CONFIG_HOME/vcue/` or `$HOME/.config/vcue/`.
pub const GPU_POLICY_FILENAME: &str = "gpu_policy.json";

/// Local machine-specific GPU safety policy stored outside the repository
/// (`~/.config/vcue/gpu_policy.json` or `$VCUE_GPU_POLICY_PATH`).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct LocalGpuPolicy {
    #[serde(default)]
    pub reserved_gpus: Vec<String>,
}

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

/// Resolves the local GPU policy file path (`$VCUE_GPU_POLICY_PATH` ->
/// `$XDG_CONFIG_HOME/vcue/gpu_policy.json` -> `$HOME/.config/vcue/gpu_policy.json`).
pub fn default_gpu_policy_path() -> Option<PathBuf> {
    if let Ok(raw) = std::env::var(ENV_VCUE_GPU_POLICY_PATH) {
        let trimmed = raw.trim();
        if !trimmed.is_empty() {
            return Some(PathBuf::from(trimmed));
        }
    }
    if let Ok(xdg) = std::env::var("XDG_CONFIG_HOME") {
        let trimmed = xdg.trim();
        if !trimmed.is_empty() {
            return Some(PathBuf::from(trimmed).join("vcue").join(GPU_POLICY_FILENAME));
        }
    }
    if let Ok(home) = std::env::var("HOME") {
        let trimmed = home.trim();
        if !trimmed.is_empty() {
            return Some(
                PathBuf::from(trimmed)
                    .join(".config")
                    .join("vcue")
                    .join(GPU_POLICY_FILENAME),
            );
        }
    }
    None
}

/// Reads `VCUE_RESERVED_GPUS` from the current process environment.
pub fn env_reserved_gpus() -> Vec<String> {
    match std::env::var(ENV_VCUE_RESERVED_GPUS) {
        Ok(raw) => parse_reserved_gpus_env(&raw),
        Err(_) => Vec::new(),
    }
}

/// Loads and merges reserved GPU entries from `VCUE_RESERVED_GPUS` and the local policy file
/// (`~/.config/vcue/gpu_policy.json` or `$VCUE_GPU_POLICY_PATH`).
/// Returns `Err` (fail-closed) if the policy file exists but cannot be read or parsed.
pub fn load_local_reserved_gpus() -> Result<Vec<String>, String> {
    let mut merged = BTreeSet::new();
    for entry in env_reserved_gpus() {
        merged.insert(entry);
    }
    if let Some(path) = default_gpu_policy_path() {
        if path.exists() {
            let text = std::fs::read_to_string(&path).map_err(|err| {
                format!(
                    "fail-closed: unable to read local GPU policy '{}': {err}",
                    path.display()
                )
            })?;
            let policy: LocalGpuPolicy = serde_json::from_str(&text).map_err(|err| {
                format!(
                    "fail-closed: invalid local GPU policy JSON '{}': {err}",
                    path.display()
                )
            })?;
            for raw in policy.reserved_gpus {
                let norm = raw.trim().to_ascii_lowercase();
                if !norm.is_empty() {
                    merged.insert(norm);
                }
            }
        }
    }
    Ok(merged.into_iter().collect())
}

/// Fail-closed gate for live GPU submission: requires at least one non-empty reserved GPU entry
/// from either `VCUE_RESERVED_GPUS` or `~/.config/vcue/gpu_policy.json` (`$VCUE_GPU_POLICY_PATH`).
pub fn validate_reserved_gpu_policy_configured() -> Result<Vec<String>, String> {
    let entries = load_local_reserved_gpus()?;
    if entries.is_empty() {
        let hint_path = default_gpu_policy_path()
            .map(|p| p.display().to_string())
            .unwrap_or_else(|| "~/.config/vcue/gpu_policy.json".to_string());
        return Err(format!(
            "live GPU submission refused (fail-closed): no local reserved GPU policy configured; set {ENV_VCUE_RESERVED_GPUS} or create '{hint_path}' with {{\"reserved_gpus\": [\"<host>:gpu<idx>\"]}}"
        ));
    }
    Ok(entries)
}

fn is_reserved_in_list(entries: &[String], node_id: &str, gpu_index: u32) -> bool {
    let node_lower = node_id.trim().to_ascii_lowercase();
    let key_gpu = format!("{node_lower}:gpu{gpu_index}");
    let key_plain = format!("{node_lower}:{gpu_index}");
    entries
        .iter()
        .any(|entry| entry == &key_gpu || entry == &key_plain || entry == &node_lower)
}

fn is_key_reserved_in_list(entries: &[String], gpu_key: &str) -> bool {
    let lower = gpu_key.trim().to_ascii_lowercase();
    if lower.is_empty() {
        return false;
    }
    if entries.iter().any(|entry| entry == &lower) {
        return true;
    }
    if let Some((node, rest)) = lower.rsplit_once(':') {
        let idx_str = rest.strip_prefix("gpu").unwrap_or(rest);
        if let Ok(idx) = idx_str.parse::<u32>() {
            return is_reserved_in_list(entries, node, idx);
        }
    }
    false
}

/// Returns `true` if `(node_id, gpu_index)` is the built-in default reserved GPU (`reserved-llm:gpu7`).
pub fn is_default_reserved_gpu(node_id: &str, gpu_index: u32) -> bool {
    node_id.trim().eq_ignore_ascii_case(DEFAULT_RESERVED_GPU_NODE)
        && gpu_index == DEFAULT_RESERVED_GPU_INDEX
}

/// Returns `true` if `(node_id, gpu_index)` matches an entry in `VCUE_RESERVED_GPUS` or the local
/// GPU policy file (case-insensitive). Fails closed (`true`) if the policy file is corrupt.
pub fn is_env_reserved_gpu(node_id: &str, gpu_index: u32) -> bool {
    match load_local_reserved_gpus() {
        Ok(entries) => is_reserved_in_list(&entries, node_id, gpu_index),
        Err(_) => true,
    }
}

/// Returns `true` if `(node_id, gpu_index)` is unconditionally blocked by default,
/// `VCUE_RESERVED_GPUS`, or `~/.config/vcue/gpu_policy.json`.
pub fn is_reserved_gpu_target(node_id: &str, gpu_index: u32) -> bool {
    is_default_reserved_gpu(node_id, gpu_index) || is_env_reserved_gpu(node_id, gpu_index)
}

/// Returns `true` if a canonical GPU key (`<host>:gpu<idx>` or `<host>:<idx>`) is reserved.
/// Fails closed (`true`) if the local policy file exists and is corrupt.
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
    match load_local_reserved_gpus() {
        Ok(entries) => is_key_reserved_in_list(&entries, &lower),
        Err(_) => true,
    }
}

/// Fail-closed validation for any live GPU submission target.
/// Refuses:
/// 1. `GpuRole::ReservedLlm` or built-in default `reserved-llm:gpu7`,
/// 2. Any submission when BOTH `VCUE_RESERVED_GPUS` and `~/.config/vcue/gpu_policy.json` are
///    unset/empty (or the policy file is malformed),
/// 3. Any target matching an entry in the configured local reserved GPU policy.
pub fn validate_live_gpu_target(
    node_id: &str,
    gpu_index: u32,
    gpu_key: &str,
    role: GpuRole,
) -> Result<(), String> {
    if role == GpuRole::ReservedLlm
        || is_default_reserved_gpu(node_id, gpu_index)
        || gpu_key.trim().eq_ignore_ascii_case(DEFAULT_RESERVED_GPU_KEY)
    {
        return Err(format!(
            "forbidden reserved GPU endpoint '{gpu_key}' (reserved-llm:gpu7 / ReservedLlm unconditionally blocked)"
        ));
    }
    let configured = validate_reserved_gpu_policy_configured()?;
    if is_reserved_in_list(&configured, node_id, gpu_index)
        || is_key_reserved_in_list(&configured, gpu_key)
    {
        return Err(format!(
            "forbidden reserved GPU endpoint '{gpu_key}' (blocked by local reserved GPU policy / {ENV_VCUE_RESERVED_GPUS})"
        ));
    }
    Ok(())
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
