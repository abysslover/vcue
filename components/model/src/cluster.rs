use serde::{Deserialize, Serialize};
use std::collections::BTreeSet;
use std::net::{IpAddr, Ipv4Addr};
use std::path::PathBuf;
use std::str::FromStr;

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
/// Local ComfyUI port (`:18191`), blocked by default unless explicitly opt-in via
/// `gpu_policy.json` `"approved_local_endpoint": "http://127.0.0.1:18191"`.
pub const FORBIDDEN_LOCAL_18191_PORT: u16 = 18191;
/// Exact canonical URL permitted for local `:18191` ONLY when explicitly configured in
/// `gpu_policy.json` as `"approved_local_endpoint": "http://127.0.0.1:18191"`.
pub const CANONICAL_LOCAL_18191_ENDPOINT: &str = "http://127.0.0.1:18191";

/// Local machine-specific GPU safety policy stored outside the repository
/// (`~/.config/vcue/gpu_policy.json` or `$VCUE_GPU_POLICY_PATH`).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct LocalGpuPolicy {
    #[serde(default)]
    pub reserved_gpus: Vec<String>,
    #[serde(default)]
    pub approved_endpoint: Option<String>,
    #[serde(default)]
    pub approved_local_endpoint: Option<String>,
    #[serde(default)]
    pub max_batch_jobs: Option<u32>,
}

/// Alias for [`LocalGpuPolicy`] matching external policy documentation.
pub type LocalGpuPolicyFile = LocalGpuPolicy;

/// Permanently returns `true` for ANY URL targeting port `18191` on loopback or unspecified
/// addresses (`127.0.0.1`, `127.x.x.x`, `localhost`, `localhost.`, `*.localhost`, `[::1]`,
/// `::1`, `0.0.0.0`, `0`, `[::]`, `::`, IPv4-mapped/compatible IPv6, and shorthand IPv4).
pub fn is_forbidden_local_18191_url(url: &str) -> bool {
    let trimmed = url.trim();
    if trimmed.is_empty() {
        return false;
    }

    let after_scheme = if let Some(idx) = trimmed.find("://") {
        let scheme = &trimmed[..idx];
        if scheme.eq_ignore_ascii_case("http") || scheme.eq_ignore_ascii_case("https") {
            &trimmed[idx + 3..]
        } else {
            return false;
        }
    } else {
        trimmed
    };

    let authority = after_scheme
        .split(['/', '?', '#'])
        .next()
        .unwrap_or("")
        .trim();
    if authority.is_empty() {
        return false;
    }

    let host_port = authority
        .rsplit_once('@')
        .map(|(_, hp)| hp)
        .unwrap_or(authority);

    let (raw_host, port_str) = if let Some(rest) = host_port.strip_prefix('[') {
        let Some((ipv6_host, after_bracket)) = rest.split_once(']') else {
            return false;
        };
        let Some(port_part) = after_bracket.strip_prefix(':') else {
            return false;
        };
        (ipv6_host, port_part)
    } else {
        let Some((h, p)) = host_port.rsplit_once(':') else {
            return false;
        };
        (h, p)
    };

    let Ok(port) = port_str.parse::<u16>() else {
        return false;
    };
    if port != FORBIDDEN_LOCAL_18191_PORT {
        return false;
    }

    is_loopback_or_unspecified_host(raw_host)
}

fn is_loopback_or_unspecified_host(raw_host: &str) -> bool {
    let host = raw_host.split('%').next().unwrap_or("").trim();
    if host.is_empty() {
        return false;
    }

    let lower = host.to_ascii_lowercase();
    let trimmed_dot = lower.trim_end_matches('.');
    if trimmed_dot == "localhost"
        || trimmed_dot.ends_with(".localhost")
        || trimmed_dot == "0"
    {
        return true;
    }

    if let Ok(ip) = IpAddr::from_str(host) {
        return match ip {
            IpAddr::V4(v4) => v4.is_loopback() || v4.is_unspecified(),
            IpAddr::V6(v6) => {
                v6.is_loopback()
                    || v6.is_unspecified()
                    || v6
                        .to_ipv4_mapped()
                        .map(|v4| v4.is_loopback() || v4.is_unspecified())
                        .unwrap_or(false)
                    || v6
                        .to_ipv4()
                        .map(|v4| v4.is_loopback() || v4.is_unspecified())
                        .unwrap_or(false)
            }
        };
    }

    if let Some(v4) = parse_shorthand_ipv4(&lower) {
        return v4.is_loopback() || v4.is_unspecified();
    }

    false
}

fn parse_shorthand_ipv4(host: &str) -> Option<Ipv4Addr> {
    if let Ok(num) = host.parse::<u32>() {
        return Some(Ipv4Addr::from(num));
    }
    if let Some(hex) = host.strip_prefix("0x") {
        if let Ok(num) = u32::from_str_radix(hex, 16) {
            return Some(Ipv4Addr::from(num));
        }
    }
    let parts: Vec<&str> = host.split('.').collect();
    if parts.len() == 2 {
        let a = parts[0].parse::<u8>().ok()?;
        let rest = parts[1].parse::<u32>().ok()?;
        if rest <= 0x00ff_ffff {
            return Some(Ipv4Addr::from(((a as u32) << 24) | rest));
        }
    }
    None
}

/// Strictly validates a configured live endpoint URL: MUST be `http://127.0.0.1:<port>` with
/// `1..=65535`, zero path/query/fragment/userinfo, and NEVER `:18191`.
pub fn parse_approved_live_endpoint_url(raw: &str) -> Result<String, String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err("fail-closed: approved_endpoint must not be empty".to_string());
    }
    if is_forbidden_local_18191_url(trimmed) {
        return Err(format!(
            "fail-closed: approved_endpoint '{raw}' refused: local port {FORBIDDEN_LOCAL_18191_PORT} is permanently blocked"
        ));
    }
    if trimmed.contains(['*', '@', '?', '#']) || trimmed.chars().any(char::is_whitespace) {
        return Err(format!(
            "fail-closed: approved_endpoint '{raw}' contains forbidden wildcard/userinfo/query/fragment/whitespace"
        ));
    }
    let rest = trimmed.strip_prefix("http://").ok_or_else(|| {
        format!(
            "fail-closed: approved_endpoint '{raw}' must strictly use http://127.0.0.1:<port>"
        )
    })?;
    if rest.contains('/') {
        return Err(format!(
            "fail-closed: approved_endpoint '{raw}' must not include any path segments"
        ));
    }
    let (host, port_str) = rest.split_once(':').ok_or_else(|| {
        format!(
            "fail-closed: approved_endpoint '{raw}' must include an explicit numeric port"
        )
    })?;
    if host != "127.0.0.1" {
        return Err(format!(
            "fail-closed: approved_endpoint '{raw}' refused: host '{host}' must be exact 127.0.0.1"
        ));
    }
    let port: u16 = port_str.parse().map_err(|_| {
        format!("fail-closed: approved_endpoint '{raw}' has invalid port '{port_str}'")
    })?;
    if port == 0 {
        return Err(format!(
            "fail-closed: approved_endpoint '{raw}' refused: port 0 is forbidden"
        ));
    }
    if port == FORBIDDEN_LOCAL_18191_PORT {
        return Err(format!(
            "fail-closed: approved_endpoint '{raw}' refused: local port {FORBIDDEN_LOCAL_18191_PORT} is permanently blocked"
        ));
    }
    Ok(format!("http://127.0.0.1:{port}"))
}

fn read_local_gpu_policy_file() -> Result<Option<LocalGpuPolicy>, String> {
    let Some(path) = default_gpu_policy_path() else {
        return Ok(None);
    };
    if !path.exists() {
        return Ok(None);
    }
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
    Ok(Some(policy))
}

/// Fail-closed loader for the single production-approved live ComfyUI endpoint from
/// `gpu_policy.json` (`$VCUE_GPU_POLICY_PATH` / `~/.config/vcue/gpu_policy.json`).
/// Refuses missing/unreadable/corrupt policy files, missing/empty `approved_endpoint`,
/// non-`http://127.0.0.1:<port>` URLs, and unconditionally rejects `:18191`.
pub fn load_approved_live_endpoint_from_policy() -> Result<String, String> {
    let hint_path = default_gpu_policy_path()
        .map(|p| p.display().to_string())
        .unwrap_or_else(|| "~/.config/vcue/gpu_policy.json".to_string());
    let Some(policy) = read_local_gpu_policy_file()? else {
        return Err(format!(
            "fail-closed: local GPU policy file missing at '{hint_path}'; configure {{\"reserved_gpus\": [...], \"approved_endpoint\": \"http://127.0.0.1:<port>\"}}"
        ));
    };
    let raw = policy
        .approved_endpoint
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| {
            format!(
                "fail-closed: local GPU policy '{hint_path}' is missing required 'approved_endpoint'"
            )
        })?;
    parse_approved_live_endpoint_url(raw)
}

/// Optional policy endpoint loader for `test-loopback` dev/test builds:
/// fails closed if the policy file exists and is unreadable/corrupt OR if `approved_endpoint`
/// is present and invalid/`:18191`, and returns `Ok(None)` when `approved_endpoint` is omitted.
pub fn load_optional_approved_live_endpoint_from_policy() -> Result<Option<String>, String> {
    let Some(policy) = read_local_gpu_policy_file()? else {
        return Ok(None);
    };
    let Some(raw) = policy
        .approved_endpoint
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    else {
        return Ok(None);
    };
    parse_approved_live_endpoint_url(raw).map(Some)
}

/// Strictly validates `approved_local_endpoint`: MUST be the exact canonical string
/// `"http://127.0.0.1:18191"` (rejecting `localhost`, `0.0.0.0`, IPv6, trailing slash,
/// whitespace, userinfo, query/fragment, or any other port/alias).
pub fn parse_approved_local_endpoint_url(raw: &str) -> Result<String, String> {
    if raw == CANONICAL_LOCAL_18191_ENDPOINT {
        Ok(CANONICAL_LOCAL_18191_ENDPOINT.to_string())
    } else {
        Err(format!(
            "fail-closed: approved_local_endpoint '{raw}' refused: must be exact '{CANONICAL_LOCAL_18191_ENDPOINT}'"
        ))
    }
}

/// Fail-closed loader for `approved_local_endpoint` in `gpu_policy.json`.
/// - Returns `Ok(Some("http://127.0.0.1:18191"))` ONLY when the policy file exists, parses
///   cleanly, AND sets `"approved_local_endpoint": "http://127.0.0.1:18191"`.
/// - Returns `Ok(None)` when the policy file is missing or omits `approved_local_endpoint`.
/// - Returns `Err(...)` when the policy file is unreadable/corrupt OR `approved_local_endpoint`
///   has any value other than exact `"http://127.0.0.1:18191"`.
pub fn load_optional_approved_local_endpoint_from_policy() -> Result<Option<String>, String> {
    let Some(policy) = read_local_gpu_policy_file()? else {
        return Ok(None);
    };
    let Some(raw) = policy.approved_local_endpoint.as_deref() else {
        return Ok(None);
    };
    parse_approved_local_endpoint_url(raw).map(Some)
}

/// Returns `Ok(false)` ONLY if `url` is not a `:18191` loopback/unspecified URL OR if `url` is
/// exact `"http://127.0.0.1:18191"` AND `gpu_policy.json` explicitly configures
/// `"approved_local_endpoint": "http://127.0.0.1:18191"`.
/// Returns `Ok(true)` (blocked) for every other `:18191` alias (`localhost`, `0.0.0.0`, IPv6,
/// `127.0.0.2`, paths) or when `approved_local_endpoint` is absent; returns `Err(...)` if the
/// policy file is unreadable/corrupt or has an invalid `approved_local_endpoint`.
pub fn is_blocked_local_18191_url(url: &str) -> Result<bool, String> {
    if !is_forbidden_local_18191_url(url) {
        return Ok(false);
    }
    if url != CANONICAL_LOCAL_18191_ENDPOINT {
        return Ok(true);
    }
    match load_optional_approved_local_endpoint_from_policy()? {
        Some(ep) if ep == CANONICAL_LOCAL_18191_ENDPOINT => Ok(false),
        _ => Ok(true),
    }
}

/// Fail-closed loader for `max_batch_jobs` in `gpu_policy.json` (`$VCUE_GPU_POLICY_PATH` /
/// `~/.config/vcue/gpu_policy.json`). Required before any multi-job batch queue submission.
/// Refuses missing/unreadable/corrupt policy files, missing `max_batch_jobs`, or `0`.
pub fn load_max_batch_jobs_from_policy() -> Result<usize, String> {
    let hint_path = default_gpu_policy_path()
        .map(|p| p.display().to_string())
        .unwrap_or_else(|| "~/.config/vcue/gpu_policy.json".to_string());
    let Some(policy) = read_local_gpu_policy_file()? else {
        return Err(format!(
            "fail-closed: local GPU policy file missing at '{hint_path}'; configure \"max_batch_jobs\" before running batch queue"
        ));
    };
    let Some(limit) = policy.max_batch_jobs else {
        return Err(format!(
            "fail-closed: local GPU policy '{hint_path}' is missing required positive 'max_batch_jobs'"
        ));
    };
    if limit == 0 {
        return Err(format!(
            "fail-closed: local GPU policy '{hint_path}' has invalid 'max_batch_jobs': 0 (must be >= 1)"
        ));
    }
    Ok(limit as usize)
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
    if let Some(policy) = read_local_gpu_policy_file()? {
        for raw in policy.reserved_gpus {
            let norm = raw.trim().to_ascii_lowercase();
            if !norm.is_empty() {
                merged.insert(norm);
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

    /// Validates that `(node_id, gpu_index)` is BOTH not forbidden AND explicitly enabled
    /// (`node.allow == true` and `slot.allow == true`) in this cluster configuration.
    pub fn validate_gpu_allowed(&self, node_id: &str, gpu_index: u32) -> Result<(), String> {
        let key = Self::gpu_key(node_id, gpu_index);
        if self.is_forbidden_gpu(node_id, gpu_index) {
            return Err(format!(
                "forbidden reserved/blocked GPU '{key}' blocked by vcue_cluster.json"
            ));
        }
        let node = self.node(node_id).ok_or_else(|| {
            format!("unknown compute node '{node_id}' in vcue_cluster.json")
        })?;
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
            .ok_or_else(|| {
                format!("GPU slot '{key}' not declared in vcue_cluster.json")
            })?;
        if slot.role == GpuRole::ReservedLlm {
            return Err(format!(
                "forbidden reserved GPU '{key}' (role reserved_llm) blocked by vcue_cluster.json"
            ));
        }
        if !slot.allow {
            return Err(format!(
                "GPU '{key}' is disabled (allow=false) in vcue_cluster.json"
            ));
        }
        Ok(())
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
