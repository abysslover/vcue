//! Non-blocking Hardware Auto-Binding & Pipeline Advisor cache for the Diagnostics overlay.
//!
//! NEVER invokes `nvidia-smi` or `ncue` on the UI paint thread:
//! - `compute_diag_advisor_summary(workspace_dir, false)` reads `vcue_cluster.json`,
//!   `vcue_models.json`, and `.vcue/catalog-proposals/*.json` purely in-process.
//! - Live GPU probing (`probe_host_and_cluster_gpus(false)`) runs exclusively on a one-shot
//!   background thread (`request_diag_advisor_probe_async`) and delivers results via a
//!   non-blocking `mpsc::Receiver` polled on `WorkbenchState::poll_diag_advisor`.

use crate::state::WorkbenchState;
use crate::workspace::{load_real_jobs, scan_candidate_videos};
use std::collections::BTreeMap;
use std::path::Path;
use std::sync::mpsc::{self, Receiver};
use std::thread;
use vcue_job::{
    bind_pipeline_for_hardware, list_catalog_proposals, load_workspace_catalog_snapshot,
    probe_and_bind_pipeline, probe_host_and_cluster_gpus, rank_slots_load_balanced,
    HardwareBindingReport, HardwareProbePolicy, HardwareProbeResult, HardwareTier, ModelCatalog,
    ProviderBinding, PROBE_SOURCE_CPU_FALLBACK,
};
use vcue_model::{
    load_json, ClusterTransportConfig, ClusterTransportKind, ComputeClusterConfig,
    ComputeNodeWithTransport,
};

/// Cached Hardware Auto-Binding & Pipeline Advisor snapshot rendered inside Diagnostics (`진단 [d]`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DiagHardwareAdvisorSummary {
    pub hardware_tier: String,
    pub max_allocatable_vram_gib: u32,
    pub probe_source: String,
    pub allocatable_slot_count: usize,
    pub excluded_reserved_count: usize,
    pub recommended_still: Option<String>,
    pub recommended_tts: Option<String>,
    pub catalog_version: String,
    pub pending_proposals: Vec<String>,
    pub load_balanced_lead_slot: Option<String>,
}

impl Default for DiagHardwareAdvisorSummary {
    fn default() -> Self {
        Self {
            hardware_tier: HardwareTier::CpuOnly.as_str().to_string(),
            max_allocatable_vram_gib: 0,
            probe_source: PROBE_SOURCE_CPU_FALLBACK.to_string(),
            allocatable_slot_count: 0,
            excluded_reserved_count: 0,
            recommended_still: None,
            recommended_tts: None,
            catalog_version: "0.0.62".to_string(),
            pending_proposals: Vec::new(),
            load_balanced_lead_slot: None,
        }
    }
}

/// Non-blocking cache + background probe channel stored on `WorkbenchState`.
pub struct DiagAdvisorCache {
    pub summary: DiagHardwareAdvisorSummary,
    pub live_probed_once: bool,
    rx: Option<Receiver<(u64, DiagHardwareAdvisorSummary)>>,
    req_id: u64,
}

impl Default for DiagAdvisorCache {
    fn default() -> Self {
        Self {
            summary: DiagHardwareAdvisorSummary::default(),
            live_probed_once: false,
            rx: None,
            req_id: 0,
        }
    }
}

impl DiagAdvisorCache {
    pub fn is_busy(&self) -> bool {
        self.rx.is_some()
    }

    pub fn cancel(&mut self) {
        self.req_id = self.req_id.saturating_add(1);
        self.rx = None;
    }

    pub fn set_summary(&mut self, summary: DiagHardwareAdvisorSummary) {
        self.summary = summary;
    }
}

fn format_still_binding(binding: &ProviderBinding) -> Option<String> {
    if binding.provider.trim().is_empty() {
        return None;
    }
    let mut parts = Vec::new();
    if let Some(q) = binding
        .quant
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        parts.push(q.to_string());
    }
    if let Some(res) = binding
        .preferred_resolution
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        parts.push(res.to_string());
    }
    if parts.is_empty() {
        Some(binding.provider.clone())
    } else {
        Some(format!("{} ({})", binding.provider, parts.join(", ")))
    }
}

fn format_tts_binding(binding: &ProviderBinding, catalog: &ModelCatalog) -> Option<String> {
    if binding.provider.trim().is_empty() {
        return None;
    }
    let sr_hz = catalog
        .tts_provider(&binding.provider)
        .map(|entry| entry.sample_rate)
        .filter(|&hz| hz > 0);
    if let Some(hz) = sr_hz {
        let rate = if hz % 1000 == 0 {
            format!("{}kHz", hz / 1000)
        } else {
            format!("{hz}Hz")
        };
        Some(format!("{} ({rate})", binding.provider))
    } else if let Some(q) = binding
        .quant
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        Some(format!("{} ({q})", binding.provider))
    } else {
        Some(binding.provider.clone())
    }
}

fn format_lead_slot(report: &HardwareBindingReport) -> Option<String> {
    let lead = rank_slots_load_balanced(&report.probed_slots, 0)
        .into_iter()
        .next()?;
    Some(format!(
        "{}:gpu{} (free {} GiB)",
        lead.node_id, lead.gpu_index, lead.free_vram_gib
    ))
}

fn summary_from_report(
    report: &HardwareBindingReport,
    catalog: &ModelCatalog,
    pending_proposals: Vec<String>,
) -> DiagHardwareAdvisorSummary {
    let catalog_version = catalog
        .catalog_version
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or("0.0.62")
        .to_string();

    DiagHardwareAdvisorSummary {
        hardware_tier: report.best_hardware_tier.as_str().to_string(),
        max_allocatable_vram_gib: report.max_allocatable_vram_gib,
        probe_source: report.probe_source.clone(),
        allocatable_slot_count: report.probed_slots.len(),
        excluded_reserved_count: report.excluded_reserved_slots.len(),
        recommended_still: format_still_binding(&report.recommended_still_provider),
        recommended_tts: format_tts_binding(&report.recommended_tts_provider, catalog),
        catalog_version,
        pending_proposals,
        load_balanced_lead_slot: format_lead_slot(report),
    }
}

fn cpu_fallback_report(catalog: &ModelCatalog) -> HardwareBindingReport {
    let probe = HardwareProbeResult {
        best_hardware_tier: HardwareTier::CpuOnly,
        max_allocatable_vram_gib: 0,
        probe_source: PROBE_SOURCE_CPU_FALLBACK.to_string(),
        probed_slots: Vec::new(),
        excluded_reserved_slots: Vec::new(),
        policy_reserved_entries: Vec::new(),
        warnings: Vec::new(),
    };
    bind_pipeline_for_hardware(&probe, catalog)
}

fn read_pending_proposals(workspace_dir: Option<&Path>) -> Vec<String> {
    let Some(dir) = workspace_dir else {
        return Vec::new();
    };
    list_catalog_proposals(dir)
        .unwrap_or_default()
        .into_iter()
        .filter(|p| p.parse_error.is_none())
        .map(|p| p.proposal_id)
        .collect()
}

fn read_workspace_catalog(workspace_dir: Option<&Path>) -> ModelCatalog {
    let Some(dir) = workspace_dir else {
        return ModelCatalog::default_pre_gpu();
    };
    load_workspace_catalog_snapshot(dir)
        .map(|snap| snap.catalog)
        .unwrap_or_else(|_| ModelCatalog::default_pre_gpu())
}

fn read_workspace_cluster(workspace_dir: Option<&Path>) -> Option<ClusterTransportConfig> {
    let path = workspace_dir?.join("vcue_cluster.json");
    if !path.is_file() {
        return None;
    }
    load_json::<ClusterTransportConfig>(&path).ok()
}

fn transport_cluster_from_base(cluster: &ComputeClusterConfig) -> ClusterTransportConfig {
    ClusterTransportConfig {
        schema: cluster.schema.clone(),
        default_node: cluster.default_node.clone(),
        never_gpus: cluster.never_gpus.clone(),
        nodes: cluster
            .nodes
            .iter()
            .map(|n| ComputeNodeWithTransport {
                id: n.id.clone(),
                host: n.host.clone(),
                via: n.via.clone(),
                allow: n.allow,
                gpus: n.gpus.clone(),
                why_not: n.why_not.clone(),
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
                probed_vram_gib: None,
                hardware_tier: None,
            })
            .collect(),
    }
}

/// Computes a Hardware Auto-Binding & Pipeline Advisor summary.
///
/// - When `live_probe == false`, runs purely in-process (zero subprocesses, zero env mutation):
///   reads workspace `vcue_cluster.json`, `vcue_models.json`, and `.vcue/catalog-proposals/*.json`.
/// - When `live_probe == true` (MUST only be invoked on a background thread), runs
///   `probe_host_and_cluster_gpus(false)` and binds against local policy + workspace files.
pub fn compute_diag_advisor_summary(
    workspace_dir: Option<&Path>,
    live_probe: bool,
) -> DiagHardwareAdvisorSummary {
    let cluster = read_workspace_cluster(workspace_dir);
    let catalog = read_workspace_catalog(workspace_dir);
    let pending_proposals = read_pending_proposals(workspace_dir);

    let report = if live_probe {
        let local_outcome = probe_host_and_cluster_gpus(false);
        let policy = HardwareProbePolicy::from_env();
        probe_and_bind_pipeline(cluster.as_ref(), &catalog, &local_outcome.samples, &policy)
            .unwrap_or_else(|_| cpu_fallback_report(&catalog))
    } else {
        let policy = HardwareProbePolicy::default();
        probe_and_bind_pipeline(cluster.as_ref(), &catalog, &[], &policy)
            .unwrap_or_else(|_| cpu_fallback_report(&catalog))
    };

    summary_from_report(&report, &catalog, pending_proposals)
}

impl WorkbenchState {
    pub fn diag_advisor_summary(&self) -> &DiagHardwareAdvisorSummary {
        &self.diag_advisor.summary
    }

    pub fn set_diag_advisor_summary(&mut self, summary: DiagHardwareAdvisorSummary) {
        self.diag_advisor.set_summary(summary);
    }

    /// Fast in-process offline refresh from workspace files (never spawns subprocesses).
    pub fn refresh_diag_advisor_offline(&mut self) {
        if self.is_demo {
            self.reset_diag_advisor_for_demo();
            return;
        }
        self.diag_advisor.summary =
            compute_diag_advisor_summary(Some(&self.workspace_dir), false);
    }

    pub(crate) fn reset_diag_advisor_for_workspace(&mut self) {
        self.diag_advisor.cancel();
        self.diag_advisor.live_probed_once = false;
        self.refresh_diag_advisor_offline();
    }

    pub(crate) fn reset_diag_advisor_for_demo(&mut self) {
        self.diag_advisor.cancel();
        self.diag_advisor.live_probed_once = false;
        let rich = transport_cluster_from_base(&self.cluster);
        let policy = HardwareProbePolicy::default();
        let report = probe_and_bind_pipeline(Some(&rich), &self.model_catalog, &[], &policy)
            .unwrap_or_else(|_| cpu_fallback_report(&self.model_catalog));
        self.diag_advisor.summary = summary_from_report(&report, &self.model_catalog, Vec::new());
    }

    /// Spawns a non-blocking one-shot background thread running `probe_host_and_cluster_gpus(false)`
    /// and pipeline binding, delivering the updated snapshot via `poll_diag_advisor`.
    pub fn request_diag_advisor_probe_async(&mut self) {
        if self.is_demo {
            self.reset_diag_advisor_for_demo();
            return;
        }
        self.diag_advisor.req_id = self.diag_advisor.req_id.saturating_add(1);
        let req_id = self.diag_advisor.req_id;
        let ws_dir = self.workspace_dir.clone();
        let (tx, rx) = mpsc::channel();
        self.diag_advisor.rx = Some(rx);
        let spawned = thread::Builder::new()
            .name("vcue-diag-advisor".to_string())
            .spawn(move || {
                let summary = compute_diag_advisor_summary(Some(&ws_dir), true);
                let _ = tx.send((req_id, summary));
            });
        if spawned.is_err() {
            self.diag_advisor.rx = None;
        }
    }

    /// Non-blocking poll for background hardware advisor probe completion.
    pub fn poll_diag_advisor(&mut self) -> bool {
        let Some(ref rx) = self.diag_advisor.rx else {
            return false;
        };
        match rx.try_recv() {
            Ok((id, summary)) => {
                self.diag_advisor.rx = None;
                if id == self.diag_advisor.req_id {
                    self.diag_advisor.summary = summary;
                    self.diag_advisor.live_probed_once = true;
                    return true;
                }
                false
            }
            Err(mpsc::TryRecvError::Empty) => false,
            Err(mpsc::TryRecvError::Disconnected) => {
                self.diag_advisor.rx = None;
                false
            }
        }
    }

    pub(crate) fn action_toggle_diagnostics(&mut self) {
        self.show_diagnostics = !self.show_diagnostics;
        if self.show_diagnostics {
            if !self.is_demo {
                self.jobs = load_real_jobs(&self.workspace_dir);
                if self.diag_advisor.live_probed_once {
                    let catalog = read_workspace_catalog(Some(&self.workspace_dir));
                    self.diag_advisor.summary.catalog_version = catalog
                        .catalog_version
                        .as_deref()
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                        .unwrap_or("0.0.62")
                        .to_string();
                    self.diag_advisor.summary.pending_proposals =
                        read_pending_proposals(Some(&self.workspace_dir));
                } else {
                    self.refresh_diag_advisor_offline();
                    if self.v0.async_io_enabled && !self.diag_advisor.is_busy() {
                        self.request_diag_advisor_probe_async();
                    }
                }
            } else {
                self.reset_diag_advisor_for_demo();
            }
        }
        self.status_line = if self.show_diagnostics {
            self.i18n.t("diag.title").to_string()
        } else {
            self.i18n.t("status.ready").to_string()
        };
    }

    pub(crate) fn action_refresh_cluster(&mut self) {
        if !self.is_demo {
            self.jobs = load_real_jobs(&self.workspace_dir);
            self.candidate_files = scan_candidate_videos(&self.workspace_dir);
            self.refresh_change_impact_async();
            if self.v0.async_io_enabled {
                self.request_diag_advisor_probe_async();
            } else {
                self.refresh_diag_advisor_offline();
            }
        } else {
            self.reset_diag_advisor_for_demo();
        }
        self.status_line = format!("Refreshed jobs ({})", self.jobs.len());
    }
}
