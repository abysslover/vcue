//! Zero-config GPU VRAM probing (`ncue json` + `nvidia-smi` fallback), tier classification,
//! and fail-closed reserved-GPU filtering for VCUE hardware auto-binding (`vcue_cluster.json`).

use crate::http::parse_http_url;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::{BTreeMap, BTreeSet};
use std::fmt;
use std::io::{Read, Write};
use std::net::{TcpStream, ToSocketAddrs};
use std::path::PathBuf;
use std::process::Command;
use std::time::Duration;
use vcue_model::{
    is_blocked_local_18191_url, is_default_reserved_gpu, load_local_reserved_gpus,
    ClusterTransportConfig, ClusterTransportKind, ComputeClusterConfig, ComputeNodeWithTransport,
    GpuRole, GpuSlot, LocalGpuPolicy,
};

/// Alias for [`ClusterTransportConfig`] matching forward architecture documentation.
pub type RichClusterConfig = ClusterTransportConfig;

pub const PROBE_SOURCE_NCUE_JSON: &str = "ncue-json";
pub const PROBE_SOURCE_NVIDIA_SMI: &str = "nvidia-smi";
pub const PROBE_SOURCE_CLUSTER_CONFIG: &str = "cluster-config";
pub const PROBE_SOURCE_CPU_FALLBACK: &str = "cpu-fallback";

/// Canonical normalized VRAM hardware tier.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub enum HardwareTier {
    #[serde(rename = "cpu-only")]
    CpuOnly,
    #[serde(rename = "12gb")]
    Gb12,
    #[serde(rename = "16gb")]
    Gb16,
    #[serde(rename = "24gb")]
    Gb24,
    #[serde(rename = "48gb+")]
    Gb48Plus,
}

impl HardwareTier {
    pub const ALL: [HardwareTier; 5] = [
        HardwareTier::CpuOnly,
        HardwareTier::Gb12,
        HardwareTier::Gb16,
        HardwareTier::Gb24,
        HardwareTier::Gb48Plus,
    ];

    pub fn as_str(self) -> &'static str {
        match self {
            Self::CpuOnly => "cpu-only",
            Self::Gb12 => "12gb",
            Self::Gb16 => "16gb",
            Self::Gb24 => "24gb",
            Self::Gb48Plus => "48gb+",
        }
    }

    pub fn from_str_lossy(raw: &str) -> Self {
        match raw.trim().to_ascii_lowercase().as_str() {
            "cpu-only" | "cpu_only" | "cpu" | "0" | "0gb" | "0gib" => Self::CpuOnly,
            "12gb" | "12gib" | "12" => Self::Gb12,
            "16gb" | "16gib" | "16" => Self::Gb16,
            "24gb" | "24gib" | "24" => Self::Gb24,
            "48gb+" | "48gb" | "48gib" | "48+" | "48" => Self::Gb48Plus,
            other => {
                let digits: String = other.chars().take_while(|c| c.is_ascii_digit()).collect();
                digits.parse::<u32>().map_or(Self::CpuOnly, classify_vram_gib)
            }
        }
    }

    pub fn classify_vram_gib(vram_gib: u32) -> Self {
        classify_vram_gib(vram_gib)
    }
}

impl fmt::Display for HardwareTier {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// Classifies measured VRAM in GiB into a canonical [`HardwareTier`].
pub fn classify_vram_gib(vram_gib: u32) -> HardwareTier {
    match vram_gib {
        0 => HardwareTier::CpuOnly,
        1..=13 => HardwareTier::Gb12,
        14..=20 => HardwareTier::Gb16,
        21..=36 => HardwareTier::Gb24,
        _ => HardwareTier::Gb48Plus,
    }
}

fn default_probe_source_nvidia() -> String { PROBE_SOURCE_NVIDIA_SMI.to_string() }
fn default_probe_source_cluster() -> String { PROBE_SOURCE_CLUSTER_CONFIG.to_string() }

/// Raw GPU telemetry sample parsed from `ncue json` or `nvidia-smi` CSV output.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LocalGpuSample {
    #[serde(default, skip_serializing_if = "Option::is_none")] pub node_id: Option<String>,
    pub gpu_index: u32,
    pub name: String,
    pub total_vram_mib: u64,
    pub free_vram_mib: u64,
    pub total_vram_gib: u32,
    pub free_vram_gib: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")] pub util_pct: Option<u8>,
    #[serde(default, skip_serializing_if = "Option::is_none")] pub host_load_1_milli: Option<u32>,
    #[serde(default = "default_probe_source_nvidia")] pub probe_source: String,
}

/// Outcome of probing local/host GPUs via `ncue json` (preferred) with `nvidia-smi` fallback.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LocalProbeOutcome {
    pub available: bool,
    pub samples: Vec<LocalGpuSample>,
    pub best_tier: HardwareTier,
    pub probe_source: String,
    #[serde(default, skip_serializing_if = "Option::is_none")] pub error: Option<String>,
}

/// Probed GPU slot with hardware tier, transport metadata, telemetry, and fail-closed reservation state.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProbedGpuSlot {
    pub node_id: String,
    pub gpu_index: u32,
    pub name: String,
    pub total_vram_gib: u32,
    pub free_vram_gib: u32,
    pub hardware_tier: HardwareTier,
    pub transport: ClusterTransportKind,
    #[serde(default, skip_serializing_if = "Option::is_none")] pub endpoint: Option<String>,
    pub reserved: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")] pub reserved_reason: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")] pub util_pct: Option<u8>,
    #[serde(default, skip_serializing_if = "Option::is_none")] pub host_load_1_milli: Option<u32>,
    #[serde(default = "default_probe_source_cluster")] pub probe_source: String,
}

impl ProbedGpuSlot {
    pub fn host_load_1(&self) -> Option<f64> {
        self.host_load_1_milli.map(|m| m as f64 / 1000.0)
    }
}

/// Policy configuration controlling reserved-GPU filtering and optional live HTTP probing.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct HardwareProbePolicy {
    #[serde(default)] pub reserved_entries: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")] pub policy_path: Option<PathBuf>,
    #[serde(default)] pub use_process_env: bool,
    #[serde(default)] pub allow_live_http_probe: bool,
}

impl HardwareProbePolicy {
    pub fn from_env() -> Self {
        Self { use_process_env: true, ..Self::default() }
    }
    pub fn from_policy_path(path: impl Into<PathBuf>) -> Self {
        Self { policy_path: Some(path.into()), ..Self::default() }
    }
    pub fn offline_with_reserved(entries: impl IntoIterator<Item = impl Into<String>>) -> Self {
        Self { reserved_entries: entries.into_iter().map(Into::into).collect(), ..Self::default() }
    }
    pub fn with_live_http_probe(mut self, allow: bool) -> Self {
        self.allow_live_http_probe = allow;
        self
    }
}

/// Aggregated result of probing and fail-closed reserved-GPU filtering.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct HardwareProbeResult {
    pub best_hardware_tier: HardwareTier,
    pub max_allocatable_vram_gib: u32,
    pub probe_source: String,
    pub probed_slots: Vec<ProbedGpuSlot>,
    pub excluded_reserved_slots: Vec<ProbedGpuSlot>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")] pub policy_reserved_entries: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")] pub warnings: Vec<String>,
}

fn mib_to_gib_rounded(mib: u64) -> u32 {
    if mib == 0 { return 0; }
    let gib = (mib.saturating_add(512)) / 1024;
    if gib == 0 { 1 } else { gib.min(u32::MAX as u64) as u32 }
}

fn mib_to_gib_floor(mib: u64) -> u32 { (mib / 1024).min(u32::MAX as u64) as u32 }

fn load_to_milli(val: Option<&Value>) -> Option<u32> {
    let f = val.and_then(Value::as_f64)?;
    (f.is_finite() && f >= 0.0).then(|| (f * 1000.0).round().min(u32::MAX as f64) as u32)
}

fn parse_util_pct(val: Option<&Value>) -> Option<u8> {
    let v = val?;
    if let Some(u) = v.as_u64() { return Some(u.min(100) as u8); }
    let f = v.as_f64()?;
    (f.is_finite() && f >= 0.0).then(|| f.round().clamp(0.0, 100.0) as u8)
}

fn parse_mib_token(raw: &str) -> Option<u64> {
    let trimmed = raw
        .trim()
        .trim_end_matches("MiB")
        .trim_end_matches("MB")
        .trim_end_matches("mib")
        .trim_end_matches("mb")
        .trim();
    if trimmed.is_empty() { return None; }
    if let Ok(v) = trimmed.parse::<u64>() { return Some(v); }
    let f = trimmed.parse::<f64>().ok()?;
    (f.is_finite() && f >= 0.0).then(|| f.round() as u64)
}

fn parse_ncue_gpu_entry(gpu: &Value, node_id: Option<String>, load_milli: Option<u32>) -> Option<LocalGpuSample> {
    let gpu_index = gpu.get("index")?.as_u64()?.try_into().ok()?;
    let name = gpu
        .get("name")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or("GPU")
        .to_string();
    let total_vram_mib = gpu.get("mem_total_mib")?.as_u64()?;
    let free_vram_mib = if let Some(used) = gpu.get("mem_used_mib").and_then(Value::as_u64) {
        total_vram_mib.saturating_sub(used)
    } else if let Some(free) = gpu.get("mem_free_mib").and_then(Value::as_u64) {
        free.min(total_vram_mib)
    } else {
        return None;
    };
    let total_vram_gib = mib_to_gib_rounded(total_vram_mib);
    let free_vram_gib = mib_to_gib_floor(free_vram_mib).min(total_vram_gib);
    Some(LocalGpuSample {
        node_id,
        gpu_index,
        name,
        total_vram_mib,
        free_vram_mib,
        total_vram_gib,
        free_vram_gib,
        util_pct: parse_util_pct(gpu.get("util_pct")),
        host_load_1_milli: load_milli,
        probe_source: PROBE_SOURCE_NCUE_JSON.to_string(),
    })
}

/// Pure-Rust parser for `ncue json` multi-node/GPU telemetry snapshots.
/// Skips any `.nodes[]` entry whose `status` is `"blocked"` (or not `"ok"`/`"online"`/`"idle"`) fail-closed.
pub fn parse_ncue_json_snapshot(raw: &str) -> Result<Vec<LocalGpuSample>, String> {
    let root: Value = serde_json::from_str(raw.trim())
        .map_err(|e| format!("invalid ncue json snapshot: {e}"))?;
    if !root.is_object() {
        return Err("invalid ncue json snapshot: expected top-level JSON object".to_string());
    }
    let local_load = load_to_milli(root.get("local").and_then(|l| l.get("load_1")));
    let mut out = Vec::new();
    if let Some(gpus) = root.get("gpus").and_then(Value::as_array) {
        let mut by_idx = BTreeMap::new();
        for gpu in gpus {
            if let Some(s) = parse_ncue_gpu_entry(gpu, None, local_load) {
                by_idx.insert(s.gpu_index, s);
            }
        }
        out.extend(by_idx.into_values());
    }
    if let Some(nodes) = root.get("nodes").and_then(Value::as_array) {
        for node in nodes {
            let status = node
                .get("status")
                .and_then(Value::as_str)
                .map(|s| s.trim().to_ascii_lowercase())
                .unwrap_or_else(|| "blocked".to_string());
            if status == "blocked" || !matches!(status.as_str(), "ok" | "online" | "idle") { continue; }
            let Some(alias) = node.get("alias").and_then(Value::as_str).map(str::trim).filter(|s| !s.is_empty()) else {
                continue;
            };
            let node_load = load_to_milli(node.get("load_1"));
            if let Some(gpus) = node.get("gpus").and_then(Value::as_array) {
                let mut by_idx = BTreeMap::new();
                for gpu in gpus {
                    if let Some(s) = parse_ncue_gpu_entry(gpu, Some(alias.to_string()), node_load) {
                        by_idx.insert(s.gpu_index, s);
                    }
                }
                out.extend(by_idx.into_values());
            }
        }
    }
    Ok(out)
}

/// Pure-Rust parser for `nvidia-smi --query-gpu=index,name,memory.total,memory.free --format=csv,noheader,nounits`.
pub fn parse_nvidia_smi_csv(raw: &str) -> Vec<LocalGpuSample> {
    let mut by_index = BTreeMap::new();
    for line in raw.lines() {
        let trimmed = line.trim().trim_end_matches('\r').trim();
        let Some((idx_str, rest)) = trimmed.split_once(',') else { continue };
        let Ok(gpu_index) = idx_str.trim().parse::<u32>() else { continue };
        let Some((rest_before_free, free_str)) = rest.rsplit_once(',') else { continue };
        let Some((name_raw, total_str)) = rest_before_free.rsplit_once(',') else { continue };
        let name = name_raw.trim().trim_matches('"').trim();
        if name.is_empty() { continue; }
        let Some(total_vram_mib) = parse_mib_token(total_str) else { continue };
        let Some(raw_free_mib) = parse_mib_token(free_str) else { continue };
        let free_vram_mib = raw_free_mib.min(total_vram_mib);
        let total_vram_gib = mib_to_gib_rounded(total_vram_mib);
        let free_vram_gib = mib_to_gib_floor(free_vram_mib).min(total_vram_gib);
        by_index.insert(
            gpu_index,
            LocalGpuSample {
                node_id: None,
                gpu_index,
                name: name.to_string(),
                total_vram_mib,
                free_vram_mib,
                total_vram_gib,
                free_vram_gib,
                util_pct: None,
                host_load_1_milli: None,
                probe_source: PROBE_SOURCE_NVIDIA_SMI.to_string(),
            },
        );
    }
    by_index.into_values().collect()
}

/// Probes host (and optionally cluster SSH) GPUs preferring `ncue json`, falling back to
/// `nvidia-smi`, then `CpuOnly`. Never panics and never invokes `.sh` or Python wrappers.
pub fn probe_host_and_cluster_gpus(include_remote_ssh: bool) -> LocalProbeOutcome {
    let mut ncue_cmd = Command::new("ncue");
    ncue_cmd.arg("json");
    if !include_remote_ssh { ncue_cmd.arg("--no-probe-ssh"); }
    if let Ok(out) = ncue_cmd.output() {
        if out.status.success() {
            if let Ok(samples) = parse_ncue_json_snapshot(&String::from_utf8_lossy(&out.stdout)) {
                if !samples.is_empty() {
                    let max_gib = samples.iter().map(|s| s.total_vram_gib).max().unwrap_or(0);
                    return LocalProbeOutcome {
                        available: true,
                        samples,
                        best_tier: classify_vram_gib(max_gib),
                        probe_source: PROBE_SOURCE_NCUE_JSON.to_string(),
                        error: None,
                    };
                }
            }
        }
    }
    match Command::new("nvidia-smi")
        .args(["--query-gpu=index,name,memory.total,memory.free", "--format=csv,noheader,nounits"])
        .output()
    {
        Ok(out) if out.status.success() => {
            let samples = parse_nvidia_smi_csv(&String::from_utf8_lossy(&out.stdout));
            let max_gib = samples.iter().map(|s| s.total_vram_gib).max().unwrap_or(0);
            let available = !samples.is_empty();
            LocalProbeOutcome {
                available,
                samples,
                best_tier: classify_vram_gib(max_gib),
                probe_source: if available { PROBE_SOURCE_NVIDIA_SMI } else { PROBE_SOURCE_CPU_FALLBACK }.to_string(),
                error: None,
            }
        }
        Ok(out) => {
            let stderr = String::from_utf8_lossy(&out.stderr).trim().to_string();
            let detail = if stderr.is_empty() {
                format!("nvidia-smi exited with status {}", out.status)
            } else {
                format!("nvidia-smi failed ({}): {stderr}", out.status)
            };
            LocalProbeOutcome {
                available: false,
                samples: Vec::new(),
                best_tier: HardwareTier::CpuOnly,
                probe_source: PROBE_SOURCE_CPU_FALLBACK.to_string(),
                error: Some(detail),
            }
        }
        Err(err) => LocalProbeOutcome {
            available: false,
            samples: Vec::new(),
            best_tier: HardwareTier::CpuOnly,
            probe_source: PROBE_SOURCE_CPU_FALLBACK.to_string(),
            error: Some(format!("nvidia-smi unavailable: {err}")),
        },
    }
}

/// Probes local GPUs preferring `ncue json --no-probe-ssh`, falling back to `nvidia-smi`, then `CpuOnly`.
pub fn probe_local_gpus() -> LocalProbeOutcome {
    probe_host_and_cluster_gpus(false)
}

fn resolve_policy_reserved_entries(policy: &HardwareProbePolicy) -> Result<Vec<String>, String> {
    let mut merged = BTreeSet::new();
    for entry in &policy.reserved_entries {
        let norm = entry.trim().to_ascii_lowercase();
        if !norm.is_empty() { merged.insert(norm); }
    }
    if let Some(ref path) = policy.policy_path {
        if path.exists() {
            let text = std::fs::read_to_string(path).map_err(|err| {
                format!("fail-closed: unable to read local GPU policy '{}': {err}", path.display())
            })?;
            let parsed: LocalGpuPolicy = serde_json::from_str(&text).map_err(|err| {
                format!("fail-closed: invalid local GPU policy JSON '{}': {err}", path.display())
            })?;
            for raw in parsed.reserved_gpus {
                let norm = raw.trim().to_ascii_lowercase();
                if !norm.is_empty() { merged.insert(norm); }
            }
        }
    }
    if policy.use_process_env {
        merged.extend(load_local_reserved_gpus()?);
    }
    Ok(merged.into_iter().collect())
}

fn matches_reserved_entry(entries: &[String], node_id: &str, gpu_index: u32) -> bool {
    let n = node_id.trim().to_ascii_lowercase();
    let targets = [format!("{n}:gpu{gpu_index}"), format!("{n}:{gpu_index}"), n, format!("*:gpu{gpu_index}"), format!("*:{gpu_index}")];
    entries.iter().any(|entry| targets.iter().any(|t| entry == t))
}

fn evaluate_reservation_reason(
    slot: &ProbedGpuSlot,
    cluster: Option<&ClusterTransportConfig>,
    policy_entries: &[String],
) -> Option<String> {
    if slot.reserved {
        return Some(slot.reserved_reason.clone().unwrap_or_else(|| "ReservedGpuBlocked: slot marked reserved".to_string()));
    }
    if is_default_reserved_gpu(&slot.node_id, slot.gpu_index) {
        return Some(format!("ReservedGpuBlocked: built-in reserved GPU guard ({}:gpu{})", slot.node_id, slot.gpu_index));
    }
    if matches_reserved_entry(policy_entries, &slot.node_id, slot.gpu_index) {
        return Some(format!("ReservedGpuBlocked: '{}:gpu{}' blocked by local GPU policy / VCUE_RESERVED_GPUS", slot.node_id, slot.gpu_index));
    }
    let cfg = cluster?;
    let key = ComputeClusterConfig::gpu_key(&slot.node_id, slot.gpu_index);
    if cfg.never_gpus.iter().any(|n| n.eq_ignore_ascii_case(&key) || n.eq_ignore_ascii_case(&slot.node_id)) {
        return Some(format!("ReservedGpuBlocked: '{key}' listed in cluster never_gpus"));
    }
    let node = cfg.node(&slot.node_id)?;
    if node.is_gpu_reserved(slot.gpu_index) {
        return Some(format!("ReservedGpuBlocked: '{key}' listed in node reserved_gpus / gpu_profiles"));
    }
    if let Some(declared) = node.gpus.iter().find(|g| g.index == slot.gpu_index) {
        if declared.role == GpuRole::ReservedLlm {
            return Some(format!("ReservedGpuBlocked: '{key}' has role reserved_llm"));
        }
        if !declared.allow {
            return Some(format!("GPU '{key}' disabled (allow=false) in vcue_cluster.json"));
        }
    }
    if !node.allow {
        let why = node.why_not.as_deref().map(str::trim).filter(|s| !s.is_empty()).unwrap_or("node allow=false");
        return Some(format!("compute node '{}' disabled in vcue_cluster.json ({why})", node.id));
    }
    None
}

fn summarize_probe_source(slots: &[ProbedGpuSlot]) -> String {
    if slots.iter().any(|s| s.probe_source == PROBE_SOURCE_NCUE_JSON) {
        PROBE_SOURCE_NCUE_JSON.to_string()
    } else if slots.iter().any(|s| s.probe_source == PROBE_SOURCE_NVIDIA_SMI) {
        PROBE_SOURCE_NVIDIA_SMI.to_string()
    } else if !slots.is_empty() {
        PROBE_SOURCE_CLUSTER_CONFIG.to_string()
    } else {
        PROBE_SOURCE_CPU_FALLBACK.to_string()
    }
}

/// Fail-closed reserved-GPU filter, VRAM tier classifier, and real-time load-balanced sorter.
pub fn filter_and_classify_slots(
    raw_slots: Vec<ProbedGpuSlot>,
    cluster: Option<&ClusterTransportConfig>,
    policy: &HardwareProbePolicy,
) -> Result<HardwareProbeResult, String> {
    let policy_entries = resolve_policy_reserved_entries(policy)?;
    let (mut probed_slots, mut excluded_reserved_slots, mut warnings) = (Vec::new(), Vec::new(), Vec::new());

    for mut slot in raw_slots {
        let effective_vram = if slot.total_vram_gib > 0 { slot.total_vram_gib } else { slot.free_vram_gib };
        slot.hardware_tier = classify_vram_gib(effective_vram);
        if let Some(reason) = evaluate_reservation_reason(&slot, cluster, &policy_entries) {
            slot.reserved = true;
            slot.reserved_reason = Some(reason);
            excluded_reserved_slots.push(slot);
        } else {
            slot.reserved = false;
            slot.reserved_reason = None;
            if slot.total_vram_gib > 0 && slot.free_vram_gib > 0 && slot.free_vram_gib.saturating_mul(2) < slot.total_vram_gib {
                warnings.push(format!(
                    "GPU '{}:gpu{}' has low free VRAM ({} / {} GiB)",
                    slot.node_id, slot.gpu_index, slot.free_vram_gib, slot.total_vram_gib
                ));
            }
            probed_slots.push(slot);
        }
    }

    probed_slots.sort_by(|a, b| {
        b.free_vram_gib
            .cmp(&a.free_vram_gib)
            .then_with(|| a.util_pct.unwrap_or(u8::MAX).cmp(&b.util_pct.unwrap_or(u8::MAX)))
            .then_with(|| a.host_load_1_milli.unwrap_or(u32::MAX).cmp(&b.host_load_1_milli.unwrap_or(u32::MAX)))
            .then_with(|| b.total_vram_gib.cmp(&a.total_vram_gib))
            .then_with(|| a.node_id.cmp(&b.node_id))
            .then_with(|| a.gpu_index.cmp(&b.gpu_index))
    });
    excluded_reserved_slots.sort_by(|a, b| a.node_id.cmp(&b.node_id).then_with(|| a.gpu_index.cmp(&b.gpu_index)));

    let max_allocatable_vram_gib = probed_slots.iter().map(|s| s.total_vram_gib).max().unwrap_or(0);
    Ok(HardwareProbeResult {
        best_hardware_tier: classify_vram_gib(max_allocatable_vram_gib),
        max_allocatable_vram_gib,
        probe_source: summarize_probe_source(&probed_slots),
        probed_slots,
        excluded_reserved_slots,
        policy_reserved_entries: policy_entries,
        warnings,
    })
}

fn is_local_cluster_node(node: &ComputeNodeWithTransport) -> bool {
    let id = node.id.trim().to_ascii_lowercase();
    let host = node.host.trim().to_ascii_lowercase();
    id == "local"
        || id == "local_a6000"
        || (node.transport == ClusterTransportKind::Http
            && (host == "127.0.0.1" || host == "localhost" || host.starts_with("http://127.0.0.1") || host.starts_with("http://localhost")))
}

fn resolve_declared_endpoint(node: &ComputeNodeWithTransport, slot: Option<&GpuSlot>, gpu_index: u32) -> Option<String> {
    match node.transport {
        ClusterTransportKind::SshTunnel => node
            .local_forward_port_for_gpu(gpu_index)
            .or_else(|| slot.and_then(|s| s.port))
            .filter(|&p| p > 0)
            .map(|p| format!("http://127.0.0.1:{p}"))
            .or_else(|| node.endpoint_for_gpu(gpu_index).map(str::to_string)),
        ClusterTransportKind::Http | ClusterTransportKind::SlurmSrun => node
            .endpoint_for_gpu(gpu_index)
            .map(str::to_string)
            .or_else(|| node.local_forward_port_for_gpu(gpu_index).filter(|&p| p > 0).map(|p| format!("http://127.0.0.1:{p}")))
            .or_else(|| {
                let h = node.host.trim();
                if h.is_empty() { return None; }
                if h.starts_with("http://") || h.starts_with("https://") {
                    Some(h.trim_end_matches('/').to_string())
                } else {
                    Some(format!("http://{h}:{}", slot.and_then(|s| s.port).unwrap_or(8188)))
                }
            }),
    }
}

fn probe_http_comfy_system_stats(url: &str, timeout: Duration) -> Result<(u32, u32), String> {
    if is_blocked_local_18191_url(url)? {
        return Err(format!("live HTTP probe skipped for blocked local :18191 endpoint '{url}'"));
    }
    let parsed = parse_http_url(url).map_err(|e| e.to_string())?;
    let addr_str = format!("{}:{}", parsed.host, parsed.port);
    let sock_addr = addr_str.to_socket_addrs().map_err(|e| format!("resolve {addr_str}: {e}"))?.next()
        .ok_or_else(|| format!("no socket addr for {addr_str}"))?;
    let mut stream = TcpStream::connect_timeout(&sock_addr, timeout).map_err(|e| format!("connect {addr_str}: {e}"))?;
    let _ = stream.set_read_timeout(Some(timeout));
    let _ = stream.set_write_timeout(Some(timeout));
    let path = if parsed.base_path.is_empty() { "/system_stats".to_string() } else { format!("{}/system_stats", parsed.base_path) };
    let req = format!("GET {path} HTTP/1.1\r\nHost: {}:{}\r\nConnection: close\r\nAccept: application/json\r\n\r\n", parsed.host, parsed.port);
    stream.write_all(req.as_bytes()).map_err(|e| format!("write HTTP probe: {e}"))?;
    let mut buf = Vec::new();
    stream.read_to_end(&mut buf).map_err(|e| format!("read HTTP probe: {e}"))?;
    let sep = buf.windows(4).position(|w| w == b"\r\n\r\n").ok_or_else(|| "malformed HTTP response from /system_stats".to_string())?;
    let val: Value = serde_json::from_slice(&buf[sep + 4..]).map_err(|e| format!("invalid /system_stats JSON: {e}"))?;
    let first = val.get("devices").and_then(Value::as_array).and_then(|arr| arr.first()).ok_or_else(|| "/system_stats missing device entry".to_string())?;
    let total_bytes = first.get("vram_total").and_then(Value::as_u64).ok_or_else(|| "/system_stats device missing 'vram_total'".to_string())?;
    let free_bytes = first.get("vram_free").and_then(Value::as_u64).unwrap_or(total_bytes).min(total_bytes);
    let total_gib = mib_to_gib_rounded(total_bytes / (1024 * 1024));
    Ok((total_gib, mib_to_gib_floor(free_bytes / (1024 * 1024)).min(total_gib)))
}

fn slot_from_sample(node_id: String, s: &LocalGpuSample) -> ProbedGpuSlot {
    ProbedGpuSlot {
        node_id,
        gpu_index: s.gpu_index,
        name: s.name.clone(),
        total_vram_gib: s.total_vram_gib,
        free_vram_gib: s.free_vram_gib,
        hardware_tier: classify_vram_gib(s.total_vram_gib),
        transport: ClusterTransportKind::Http,
        endpoint: None,
        reserved: false,
        reserved_reason: None,
        util_pct: s.util_pct,
        host_load_1_milli: s.host_load_1_milli,
        probe_source: s.probe_source.clone(),
    }
}

/// Combines local/`ncue json` probed GPU samples and optional `vcue_cluster.json` declarations
/// across `http`, `ssh-tunnel`, and `slurm-srun` transports, then applies fail-closed filtering.
pub fn probe_cluster_slots(
    cluster: Option<&ClusterTransportConfig>,
    local_samples: &[LocalGpuSample],
    policy: &HardwareProbePolicy,
) -> Result<HardwareProbeResult, String> {
    let (mut raw_slots, mut extra_warnings) = (Vec::new(), Vec::new());
    let mut local_only: BTreeMap<u32, &LocalGpuSample> = BTreeMap::new();
    let mut by_node_samples: BTreeMap<String, BTreeMap<u32, &LocalGpuSample>> = BTreeMap::new();
    for s in local_samples {
        match s.node_id.as_deref().map(str::trim).filter(|n| !n.is_empty()) {
            None | Some("local") => { local_only.insert(s.gpu_index, s); }
            Some(node) => { by_node_samples.entry(node.to_string()).or_default().insert(s.gpu_index, s); }
        }
    }

    if let Some(cfg) = cluster {
        let mut attached_local = false;
        let mut attached_nodes = BTreeSet::new();
        for node in &cfg.nodes {
            let local_node = is_local_cluster_node(node);
            if local_node { attached_local = true; }
            let node_samples = if local_node { Some(&local_only) } else { by_node_samples.get(&node.id) };
            if node_samples.is_some() && !local_node { attached_nodes.insert(node.id.clone()); }
            let mut indices: BTreeSet<u32> = node.gpus.iter().map(|g| g.index)
                .chain(node.gpu_profiles.iter().map(|p| p.index))
                .chain(node.reserved_gpus.iter().copied())
                .collect();
            if let Some(map) = node_samples { indices.extend(map.keys().copied()); }

            for gpu_index in indices {
                let declared_slot = node.gpus.iter().find(|g| g.index == gpu_index);
                let profile = node.slot_profile(gpu_index);
                let sample = node_samples.and_then(|m| m.get(&gpu_index).copied());
                let endpoint = resolve_declared_endpoint(node, declared_slot, gpu_index);
                let name = sample.map(|s| s.name.clone())
                    .or_else(|| declared_slot.map(|s| s.name.clone()))
                    .or_else(|| profile.and_then(|p| p.label.clone()))
                    .unwrap_or_else(|| format!("gpu-{gpu_index}"));
                let (mut total_vram_gib, mut free_vram_gib, util_pct, host_load_1_milli, probe_source) =
                    if let Some(s) = sample {
                        (s.total_vram_gib, s.free_vram_gib, s.util_pct, s.host_load_1_milli, s.probe_source.clone())
                    } else {
                        let v = profile.and_then(|p| p.probed_vram_gib)
                            .or_else(|| declared_slot.map(|s| s.vram_gb).filter(|&v| v > 0))
                            .or(node.probed_vram_gib)
                            .unwrap_or(0);
                        (v, v, None, None, PROBE_SOURCE_CLUSTER_CONFIG.to_string())
                    };
                if policy.allow_live_http_probe && node.transport == ClusterTransportKind::Http
                    && !node.is_gpu_reserved(gpu_index) && node.allow
                    && declared_slot.map(|s| s.allow && s.role != GpuRole::ReservedLlm).unwrap_or(true)
                {
                    if let Some(ref ep) = endpoint {
                        match probe_http_comfy_system_stats(ep, Duration::from_secs(1)) {
                            Ok((lt, lf)) if lt > 0 => { total_vram_gib = lt; free_vram_gib = lf; }
                            Ok(_) => {}
                            Err(err) => extra_warnings.push(format!("HTTP probe skipped/failed for '{}:gpu{}' ({ep}): {err}", node.id, gpu_index)),
                        }
                    }
                }
                raw_slots.push(ProbedGpuSlot {
                    node_id: node.id.clone(), gpu_index, name, total_vram_gib, free_vram_gib,
                    hardware_tier: classify_vram_gib(total_vram_gib), transport: node.transport, endpoint,
                    reserved: false, reserved_reason: None, util_pct, host_load_1_milli, probe_source,
                });
            }
        }
        if !attached_local {
            raw_slots.extend(local_only.values().map(|s| slot_from_sample("local".to_string(), s)));
        }
        for (node_id, map) in by_node_samples {
            if !attached_nodes.contains(&node_id) {
                raw_slots.extend(map.values().map(|s| slot_from_sample(node_id.clone(), s)));
            }
        }
    } else {
        raw_slots.extend(local_only.values().map(|s| slot_from_sample("local".to_string(), s)));
        for (node_id, map) in by_node_samples {
            raw_slots.extend(map.values().map(|s| slot_from_sample(node_id.clone(), s)));
        }
    }

    let mut result = filter_and_classify_slots(raw_slots, cluster, policy)?;
    result.warnings.extend(extra_warnings);
    Ok(result)
}
