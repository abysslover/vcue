//! Hardware-matched pipeline auto-binding (`vcue.hardware_binding/v1`), real-time load-balanced
//! slot selection, and safe cluster metadata persistence (`apply_probe_to_cluster_config`).

use crate::hardware_probe::{
    classify_vram_gib, probe_cluster_slots, HardwareProbePolicy, HardwareProbeResult, HardwareTier,
    LocalGpuSample, ProbedGpuSlot,
};
use crate::models::{
    ModelBackendKind, ModelCatalog, ModelProfile, ModelStage, StillProviderEntry, TtsProviderEntry,
};
use serde::{Deserialize, Serialize};
use std::cmp::Ordering;
use vcue_model::{ClusterTransportConfig, GpuSlotProfile, QualityTier};

pub const SCHEMA_HARDWARE_BINDING: &str = "vcue.hardware_binding/v1";

/// Deterministic binding of a single pipeline stage to a hardware slot and catalog profile.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct StageBinding {
    pub stage: ModelStage,
    pub tier: QualityTier,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub node_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub gpu_index: Option<u32>,
    pub transport: String,
    pub provider: String,
    pub profile_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub quant: Option<String>,
    pub min_vram_gib: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub preferred_resolution: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fallback_reason: Option<String>,
}

/// Deterministic binding of a still-image or TTS provider against probed hardware VRAM.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProviderBinding {
    pub provider: String,
    pub display_name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub node_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub gpu_index: Option<u32>,
    pub transport: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub quant: Option<String>,
    pub min_vram_gib: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub preferred_resolution: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source_provenance: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fallback_reason: Option<String>,
}

/// Complete auto-binding report produced from a [`HardwareProbeResult`] and [`ModelCatalog`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct HardwareBindingReport {
    pub schema: String,
    pub best_hardware_tier: HardwareTier,
    pub max_allocatable_vram_gib: u32,
    pub probe_source: String,
    pub allow_live_gpu: bool,
    pub probed_slots: Vec<ProbedGpuSlot>,
    pub excluded_reserved_slots: Vec<ProbedGpuSlot>,
    pub stage_bindings: Vec<StageBinding>,
    pub recommended_still_provider: ProviderBinding,
    pub recommended_tts_provider: ProviderBinding,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub advisories: Vec<String>,
}

fn cpu_fallback_transport(catalog: &ModelCatalog) -> &'static str {
    match catalog.active_backend {
        ModelBackendKind::LocalFileDrop => "local_file_drop",
        _ => "mock_synthetic",
    }
}

fn profile_min_vram_gib(profile: &ModelProfile) -> u32 {
    profile.min_vram_gib.unwrap_or(profile.estimated_vram_gb)
}

fn has_provenance(prov: Option<&str>) -> bool {
    prov.map(str::trim).is_some_and(|s| !s.is_empty())
}

fn parse_resolution_pixels(res: Option<&str>) -> u64 {
    let Some(raw) = res.map(str::trim).filter(|s| !s.is_empty()) else {
        return 0;
    };
    let lower = raw.to_ascii_lowercase();
    let Some((w_str, h_str)) = lower.split_once('x') else {
        return 0;
    };
    let Ok(w) = w_str.trim().parse::<u64>() else {
        return 0;
    };
    let Ok(h) = h_str.trim().parse::<u64>() else {
        return 0;
    };
    w.saturating_mul(h)
}

fn quant_quality_rank(quant: Option<&str>) -> u8 {
    let Some(q) = quant.map(|s| s.trim().to_ascii_lowercase()) else {
        return 0;
    };
    match q.as_str() {
        "bf16" | "fp32" => 6,
        "fp16" => 5,
        "int8" => 4,
        "fp8" | "fp8mixed" => 3,
        "w4a8" => 2,
        "nvfp4" | "int4" | "q4" => 1,
        _ => 1,
    }
}

fn quality_tier_rank(tier: QualityTier) -> u8 {
    match tier {
        QualityTier::Draft => 1,
        QualityTier::Standard => 2,
        QualityTier::Highlight => 3,
    }
}

/// Real-time load-balanced slot comparator (best slot sorts FIRST / `Ordering::Less`):
/// 1. Highest `free_vram_gib`
/// 2. Lowest `util_pct` (known utilization preferred over unknown)
/// 3. Lowest host `load_1` (`host_load_1_milli`, known preferred over unknown)
/// 4. Highest `total_vram_gib`
/// 5. Deterministic `(node_id ASC, gpu_index ASC)` tie-breaker
fn cmp_slots_load_balanced(a: &ProbedGpuSlot, b: &ProbedGpuSlot) -> Ordering {
    b.free_vram_gib
        .cmp(&a.free_vram_gib)
        .then_with(|| a.util_pct.unwrap_or(u8::MAX).cmp(&b.util_pct.unwrap_or(u8::MAX)))
        .then_with(|| {
            a.host_load_1_milli
                .unwrap_or(u32::MAX)
                .cmp(&b.host_load_1_milli.unwrap_or(u32::MAX))
        })
        .then_with(|| b.total_vram_gib.cmp(&a.total_vram_gib))
        .then_with(|| a.node_id.cmp(&b.node_id))
        .then_with(|| a.gpu_index.cmp(&b.gpu_index))
}

/// Returns all non-reserved slots meeting `min_vram_gib` ranked by real-time load balance
/// (highest `free_vram_gib`, lowest `util_pct`, lowest host `load_1`, deterministic tie-break).
pub fn rank_slots_load_balanced(
    slots: &[ProbedGpuSlot],
    min_vram_gib: u32,
) -> Vec<&ProbedGpuSlot> {
    let mut eligible: Vec<&ProbedGpuSlot> = slots
        .iter()
        .filter(|s| !s.reserved && s.total_vram_gib >= min_vram_gib)
        .collect();
    eligible.sort_by(|a, b| cmp_slots_load_balanced(a, b));
    eligible
}

fn select_best_slot_for_vram(
    slots: &[ProbedGpuSlot],
    required_vram_gib: u32,
) -> Option<&ProbedGpuSlot> {
    rank_slots_load_balanced(slots, required_vram_gib)
        .into_iter()
        .next()
}

fn bind_still_provider(
    probe: &HardwareProbeResult,
    catalog: &ModelCatalog,
    advisories: &mut Vec<String>,
) -> ProviderBinding {
    let max_vram = probe.max_allocatable_vram_gib;
    let fallback_transport = cpu_fallback_transport(catalog);

    let mut compatible: Vec<&StillProviderEntry> = catalog
        .still_providers
        .iter()
        .filter(|p| p.min_vram_gib.unwrap_or(0) <= max_vram)
        .collect();

    compatible.sort_by(|a, b| {
        let a_vram = a.min_vram_gib.unwrap_or(0);
        let b_vram = b.min_vram_gib.unwrap_or(0);
        let a_prov = has_provenance(a.source_provenance.as_deref());
        let b_prov = has_provenance(b.source_provenance.as_deref());
        let a_tier = classify_vram_gib(a_vram);
        let b_tier = classify_vram_gib(b_vram);
        let a_px = parse_resolution_pixels(a.preferred_resolution.as_deref());
        let b_px = parse_resolution_pixels(b.preferred_resolution.as_deref());
        let a_q = quant_quality_rank(a.quant.as_deref());
        let b_q = quant_quality_rank(b.quant.as_deref());

        b_prov
            .cmp(&a_prov)
            .then_with(|| b_tier.cmp(&a_tier))
            .then_with(|| b_px.cmp(&a_px))
            .then_with(|| b_q.cmp(&a_q))
            .then_with(|| b_vram.cmp(&a_vram))
            .then_with(|| b.default.cmp(&a.default))
            .then_with(|| a.id.cmp(&b.id))
    });

    if let Some(best) = compatible.first().copied() {
        let req_vram = best.min_vram_gib.unwrap_or(0);
        let slot = if req_vram > 0 {
            select_best_slot_for_vram(&probe.probed_slots, req_vram)
        } else {
            None
        };
        let highest_catalog_vram = catalog
            .still_providers
            .iter()
            .filter_map(|p| p.min_vram_gib)
            .max()
            .unwrap_or(0);
        let fallback_reason = if req_vram == 0 && max_vram == 0 {
            Some(format!(
                "cpu-only hardware: selected zero-VRAM still provider '{}'",
                best.id
            ))
        } else if req_vram == 0 && highest_catalog_vram > max_vram {
            Some(format!(
                "VRAM {} GiB below local GPU still provider minimums; selected zero-VRAM provider '{}'",
                max_vram, best.id
            ))
        } else if highest_catalog_vram > max_vram && req_vram < highest_catalog_vram {
            advisories.push(format!(
                "still provider '{}' ({} GiB) selected for {} tier (higher-tier providers require up to {} GiB)",
                best.id,
                req_vram,
                probe.best_hardware_tier.as_str(),
                highest_catalog_vram
            ));
            None
        } else {
            None
        };

        let (node_id, gpu_index, transport) = match slot {
            Some(s) => (
                Some(s.node_id.clone()),
                Some(s.gpu_index),
                s.transport.as_str().to_string(),
            ),
            None => (
                None,
                None,
                if req_vram == 0 && best.id.eq_ignore_ascii_case("ideogram-4.6") {
                    "http".to_string()
                } else {
                    fallback_transport.to_string()
                },
            ),
        };

        ProviderBinding {
            provider: best.id.clone(),
            display_name: best.display_name.clone(),
            node_id,
            gpu_index,
            transport,
            quant: best.quant.clone(),
            min_vram_gib: req_vram,
            preferred_resolution: best.preferred_resolution.clone(),
            source_provenance: best.source_provenance.clone(),
            fallback_reason,
        }
    } else {
        let reason = format!(
            "no still provider fits {} GiB VRAM; fell back to {fallback_transport}",
            max_vram
        );
        advisories.push(reason.clone());
        ProviderBinding {
            provider: "mock".to_string(),
            display_name: "Mock Synthetic Still".to_string(),
            node_id: None,
            gpu_index: None,
            transport: fallback_transport.to_string(),
            quant: None,
            min_vram_gib: 0,
            preferred_resolution: None,
            source_provenance: None,
            fallback_reason: Some(reason),
        }
    }
}

fn bind_tts_provider(
    probe: &HardwareProbeResult,
    catalog: &ModelCatalog,
    advisories: &mut Vec<String>,
) -> ProviderBinding {
    let max_vram = probe.max_allocatable_vram_gib;
    let fallback_transport = cpu_fallback_transport(catalog);

    let mut compatible: Vec<&TtsProviderEntry> = catalog
        .tts_providers
        .iter()
        .filter(|p| p.min_vram_gib.unwrap_or(0) <= max_vram)
        .collect();

    compatible.sort_by(|a, b| {
        let a_vram = a.min_vram_gib.unwrap_or(0);
        let b_vram = b.min_vram_gib.unwrap_or(0);
        let a_prov = has_provenance(a.source_provenance.as_deref());
        let b_prov = has_provenance(b.source_provenance.as_deref());
        let a_tier = classify_vram_gib(a_vram);
        let b_tier = classify_vram_gib(b_vram);
        let a_q = quant_quality_rank(a.quant.as_deref());
        let b_q = quant_quality_rank(b.quant.as_deref());
        let a_drop_pref =
            catalog.active_backend == ModelBackendKind::LocalFileDrop && a.id == "drop";
        let b_drop_pref =
            catalog.active_backend == ModelBackendKind::LocalFileDrop && b.id == "drop";

        b_prov
            .cmp(&a_prov)
            .then_with(|| b_tier.cmp(&a_tier))
            .then_with(|| b_q.cmp(&a_q))
            .then_with(|| b_vram.cmp(&a_vram))
            .then_with(|| b_drop_pref.cmp(&a_drop_pref))
            .then_with(|| b.default.cmp(&a.default))
            .then_with(|| a.id.cmp(&b.id))
    });

    if let Some(best) = compatible.first().copied() {
        let req_vram = best.min_vram_gib.unwrap_or(0);
        let slot = if req_vram > 0 {
            select_best_slot_for_vram(&probe.probed_slots, req_vram)
        } else {
            None
        };
        let highest_tts_vram = catalog
            .tts_providers
            .iter()
            .filter_map(|p| p.min_vram_gib)
            .max()
            .unwrap_or(0);
        let fallback_reason = if req_vram == 0 && highest_tts_vram > max_vram {
            Some(format!(
                "VRAM {} GiB below GPU TTS provider requirement ({} GiB); selected '{}'",
                max_vram, highest_tts_vram, best.id
            ))
        } else {
            None
        };
        let (node_id, gpu_index, transport) = match slot {
            Some(s) => (
                Some(s.node_id.clone()),
                Some(s.gpu_index),
                s.transport.as_str().to_string(),
            ),
            None => (
                None,
                None,
                if best.id == "drop" {
                    "local_file_drop".to_string()
                } else {
                    fallback_transport.to_string()
                },
            ),
        };
        ProviderBinding {
            provider: best.id.clone(),
            display_name: best.display_name.clone(),
            node_id,
            gpu_index,
            transport,
            quant: best.quant.clone(),
            min_vram_gib: req_vram,
            preferred_resolution: best.preferred_resolution.clone(),
            source_provenance: best.source_provenance.clone(),
            fallback_reason,
        }
    } else {
        let reason = format!(
            "no TTS provider fits {} GiB VRAM; fell back to {fallback_transport}",
            max_vram
        );
        advisories.push(reason.clone());
        ProviderBinding {
            provider: "mock".to_string(),
            display_name: "Mock Synthetic TTS".to_string(),
            node_id: None,
            gpu_index: None,
            transport: fallback_transport.to_string(),
            quant: None,
            min_vram_gib: 0,
            preferred_resolution: None,
            source_provenance: None,
            fallback_reason: Some(reason),
        }
    }
}

fn bind_stage(
    stage: ModelStage,
    probe: &HardwareProbeResult,
    catalog: &ModelCatalog,
    still_provider: &ProviderBinding,
    tts_provider: &ProviderBinding,
) -> StageBinding {
    let fallback_transport = cpu_fallback_transport(catalog);
    let stage_profiles: Vec<&ModelProfile> = catalog
        .profiles
        .iter()
        .filter(|p| p.stage == stage)
        .collect();

    let highlight_vram = stage_profiles
        .iter()
        .find(|p| p.tier == QualityTier::Highlight)
        .map(|p| profile_min_vram_gib(p))
        .unwrap_or(0);

    let mut fitting: Vec<(&ModelProfile, &ProbedGpuSlot)> = Vec::new();
    for p in &stage_profiles {
        let req = profile_min_vram_gib(p);
        if let Some(slot) = select_best_slot_for_vram(&probe.probed_slots, req) {
            fitting.push((p, slot));
        }
    }

    fitting.sort_by(|(pa, sa), (pb, sb)| {
        let pa_tier = quality_tier_rank(pa.tier);
        let pb_tier = quality_tier_rank(pb.tier);
        let pa_prov = has_provenance(pa.source_provenance.as_deref());
        let pb_prov = has_provenance(pb.source_provenance.as_deref());
        let pa_px = parse_resolution_pixels(pa.preferred_resolution.as_deref())
            .max((pa.width as u64).saturating_mul(pa.height as u64));
        let pb_px = parse_resolution_pixels(pb.preferred_resolution.as_deref())
            .max((pb.width as u64).saturating_mul(pb.height as u64));
        let pa_q = quant_quality_rank(pa.quant.as_deref());
        let pb_q = quant_quality_rank(pb.quant.as_deref());

        pb_tier
            .cmp(&pa_tier)
            .then_with(|| pb_prov.cmp(&pa_prov))
            .then_with(|| pb_px.cmp(&pa_px))
            .then_with(|| pb_q.cmp(&pa_q))
            .then_with(|| cmp_slots_load_balanced(sa, sb))
            .then_with(|| pa.model_id.cmp(&pb.model_id))
    });

    if let Some((profile, slot)) = fitting.first().copied() {
        let min_vram = profile_min_vram_gib(profile);
        let (provider, inherited_quant) = match stage {
            ModelStage::TtsVoice => (tts_provider.provider.clone(), tts_provider.quant.clone()),
            ModelStage::CharacterSheet4View | ModelStage::ShotKeyframe => (
                still_provider.provider.clone(),
                still_provider.quant.clone(),
            ),
            ModelStage::BgmMusic
            | ModelStage::VideoShot
            | ModelStage::VideoRepairBridge
            | ModelStage::AudioPrefilter => ("comfyui".to_string(), None),
        };
        let fallback_reason =
            if profile.tier != QualityTier::Highlight && highlight_vram > slot.total_vram_gib {
                Some(format!(
                    "VRAM {} GiB below Highlight requirement ({} GiB) for '{}'; bound to '{}' tier",
                    slot.total_vram_gib,
                    highlight_vram,
                    stage.as_str(),
                    profile.tier.as_str()
                ))
            } else {
                None
            };
        StageBinding {
            stage,
            tier: profile.tier,
            node_id: Some(slot.node_id.clone()),
            gpu_index: Some(slot.gpu_index),
            transport: slot.transport.as_str().to_string(),
            provider,
            profile_id: profile.model_id.clone(),
            quant: profile.quant.clone().or(inherited_quant),
            min_vram_gib: min_vram,
            preferred_resolution: profile.preferred_resolution.clone().or_else(|| {
                (profile.width > 0 && profile.height > 0)
                    .then(|| format!("{}x{}", profile.width, profile.height))
            }),
            fallback_reason,
        }
    } else {
        let draft = stage_profiles
            .iter()
            .copied()
            .min_by_key(|p| (profile_min_vram_gib(p), quality_tier_rank(p.tier)));
        let (tier, profile_id, quant, min_vram, preferred_resolution) = match draft {
            Some(p) => (
                p.tier,
                p.model_id.clone(),
                p.quant.clone(),
                profile_min_vram_gib(p),
                p.preferred_resolution.clone().or_else(|| {
                    (p.width > 0 && p.height > 0).then(|| format!("{}x{}", p.width, p.height))
                }),
            ),
            None => (
                QualityTier::Draft,
                format!("{}_mock_fallback", stage.as_str()),
                None,
                0,
                None,
            ),
        };
        let provider = match stage {
            ModelStage::TtsVoice => tts_provider.provider.clone(),
            ModelStage::CharacterSheet4View | ModelStage::ShotKeyframe => {
                still_provider.provider.clone()
            }
            _ => fallback_transport.to_string(),
        };
        let fallback_reason = if probe.probed_slots.is_empty() {
            format!(
                "cpu-only hardware (0 GiB allocatable VRAM): bound '{}' to safe {} fallback",
                stage.as_str(),
                fallback_transport
            )
        } else {
            format!(
                "max allocatable VRAM {} GiB below minimum {} GiB for '{}'; bound to {} fallback",
                probe.max_allocatable_vram_gib,
                min_vram,
                stage.as_str(),
                fallback_transport
            )
        };
        StageBinding {
            stage,
            tier,
            node_id: None,
            gpu_index: None,
            transport: fallback_transport.to_string(),
            provider,
            profile_id,
            quant,
            min_vram_gib: min_vram,
            preferred_resolution,
            fallback_reason: Some(fallback_reason),
        }
    }
}

/// Deterministically binds all 7 core pipeline stages, still provider, and TTS provider to the
/// probed hardware slots and [`ModelCatalog`] using real-time load-balanced slot selection.
///
/// Always keeps `allow_live_gpu: false` as the safe default.
pub fn bind_pipeline_for_hardware(
    probe: &HardwareProbeResult,
    catalog: &ModelCatalog,
) -> HardwareBindingReport {
    let mut advisories = probe.warnings.clone();
    if probe.probed_slots.is_empty() {
        advisories.push(
            "no allocatable GPU slots discovered: running in cpu-only mock/local-drop mode"
                .to_string(),
        );
    }
    if !probe.excluded_reserved_slots.is_empty() {
        advisories.push(format!(
            "excluded {} reserved/disabled GPU slot(s) via fail-closed guard",
            probe.excluded_reserved_slots.len()
        ));
    }

    let recommended_still_provider = bind_still_provider(probe, catalog, &mut advisories);
    let recommended_tts_provider = bind_tts_provider(probe, catalog, &mut advisories);

    let stage_bindings: Vec<StageBinding> = ModelStage::ALL
        .iter()
        .map(|&stage| {
            bind_stage(
                stage,
                probe,
                catalog,
                &recommended_still_provider,
                &recommended_tts_provider,
            )
        })
        .collect();

    HardwareBindingReport {
        schema: SCHEMA_HARDWARE_BINDING.to_string(),
        best_hardware_tier: probe.best_hardware_tier,
        max_allocatable_vram_gib: probe.max_allocatable_vram_gib,
        probe_source: probe.probe_source.clone(),
        allow_live_gpu: false,
        probed_slots: probe.probed_slots.clone(),
        excluded_reserved_slots: probe.excluded_reserved_slots.clone(),
        stage_bindings,
        recommended_still_provider,
        recommended_tts_provider,
        advisories,
    }
}

/// Convenience entry point running [`probe_cluster_slots`] followed by [`bind_pipeline_for_hardware`].
pub fn probe_and_bind_pipeline(
    cluster: Option<&ClusterTransportConfig>,
    catalog: &ModelCatalog,
    local_samples: &[LocalGpuSample],
    policy: &HardwareProbePolicy,
) -> Result<HardwareBindingReport, String> {
    let probe = probe_cluster_slots(cluster, local_samples, policy)?;
    Ok(bind_pipeline_for_hardware(&probe, catalog))
}

/// Persists `probed_vram_gib` and `hardware_tier` from allocatable probed slots back onto matching
/// nodes and `gpu_profiles` inside `cluster`.
///
/// Safety invariants:
/// - NEVER mutates `never_gpus`, `node.reserved_gpus`, `node.allow`, `slot.allow`, `slot.role`,
///   or any `GpuSlotProfile::reserved` flag.
/// - NEVER applies probed VRAM metadata from `excluded_reserved_slots`.
pub fn apply_probe_to_cluster_config(
    cluster: &mut ClusterTransportConfig,
    probe: &HardwareProbeResult,
) {
    for node in &mut cluster.nodes {
        let matching: Vec<&ProbedGpuSlot> = probe
            .probed_slots
            .iter()
            .filter(|s| !s.reserved && s.node_id == node.id && !node.is_gpu_reserved(s.gpu_index))
            .collect();
        if matching.is_empty() {
            continue;
        }
        let max_vram = matching
            .iter()
            .map(|s| s.total_vram_gib)
            .max()
            .unwrap_or(0);
        node.probed_vram_gib = Some(max_vram);
        node.hardware_tier = Some(classify_vram_gib(max_vram).as_str().to_string());

        for slot in matching {
            if let Some(existing) = node
                .gpu_profiles
                .iter_mut()
                .find(|p| p.index == slot.gpu_index)
            {
                if !existing.reserved {
                    existing.probed_vram_gib = Some(slot.total_vram_gib);
                    existing.hardware_tier = Some(slot.hardware_tier.as_str().to_string());
                }
            } else {
                node.gpu_profiles.push(GpuSlotProfile {
                    index: slot.gpu_index,
                    endpoint: None,
                    remote_endpoint: None,
                    local_forward_port: None,
                    reserved: false,
                    label: Some(slot.name.clone()),
                    probed_vram_gib: Some(slot.total_vram_gib),
                    hardware_tier: Some(slot.hardware_tier.as_str().to_string()),
                });
            }
        }
        node.gpu_profiles.sort_by_key(|p| p.index);
    }
}
