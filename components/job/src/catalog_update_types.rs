//! Strict data contracts (`vcue.catalog_proposal/v1`, `vcue.worker_discovery/v1`) plus pure
//! catalog merge, side-by-side diff, and Lico Dashboard decision card builders.

use crate::models::{
    ModelBackendKind, ModelCatalog, ModelProfile, ModelStage, StillProviderEntry, TtsProviderEntry,
};
use serde::{Deserialize, Serialize};
use vcue_model::QualityTier;

pub const SCHEMA_CATALOG_PROPOSAL: &str = "vcue.catalog_proposal/v1";
pub const SCHEMA_WORKER_DISCOVERY: &str = "vcue.worker_discovery/v1";
pub const PROPOSALS_REL_DIR: &str = ".vcue/catalog-proposals";
pub const HISTORY_REL_DIR: &str = ".vcue/catalog-history";
pub const HISTORY_LEDGER_FILE: &str = "ledger.jsonl";

#[derive(Debug, Clone)]
pub struct WorkspaceCatalogSnapshot {
    pub catalog: ModelCatalog,
    pub raw_bytes: Vec<u8>,
    pub sha256: String,
    pub existed_on_disk: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CatalogChangeOp {
    Add,
    Update,
    Deprecate,
}

impl CatalogChangeOp {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Add => "add",
            Self::Update => "update",
            Self::Deprecate => "deprecate",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SourceProvenance {
    pub url: String,
    pub sha256: String,
    pub retrieved_at_utc: String,
    pub artifact_kind: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CatalogChange {
    pub op: CatalogChangeOp,
    pub stage_or_kind: String,
    pub provider: String,
    pub min_vram_gib: u32,
    pub quant: String,
    pub preferred_resolution: String,
    pub license: String,
    pub benchmark_summary: String,
    pub source_provenance: Vec<SourceProvenance>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub profile_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tier: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fx_chain: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sample_rate: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub set_default: Option<bool>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CatalogUpdateProposal {
    pub schema: String,
    pub proposal_id: String,
    pub catalog_version: String,
    pub base_catalog_sha256: String,
    pub created_at_utc: String,
    pub worker_id: String,
    pub changes: Vec<CatalogChange>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CatalogProposalSummary {
    pub proposal_id: String,
    pub catalog_version: String,
    pub base_catalog_sha256: String,
    pub created_at_utc: String,
    pub worker_id: String,
    pub change_count: usize,
    pub file_path: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub parse_error: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CatalogValidationReport {
    pub valid: bool,
    pub base_catalog_sha256: String,
    pub catalog_existed_on_disk: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub probed_vram_gib: Option<u32>,
    pub vram_warnings: Vec<String>,
    pub errors: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CatalogFieldDiff {
    pub field: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub before: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub after: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CatalogChangeDiff {
    pub op: CatalogChangeOp,
    pub stage_or_kind: String,
    pub provider: String,
    pub target_summary: String,
    pub license: String,
    pub benchmark_summary: String,
    pub provenance_urls: Vec<String>,
    pub field_diffs: Vec<CatalogFieldDiff>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LicoDecisionOption {
    pub id: String,
    pub label: String,
    pub pro: String,
    pub con: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LicoDecisionCard {
    pub title: String,
    pub body: String,
    pub options: Vec<LicoDecisionOption>,
    pub recommend: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CatalogReviewReport {
    pub proposal_id: String,
    pub catalog_version: String,
    pub worker_id: String,
    pub created_at_utc: String,
    pub base_catalog_sha256: String,
    pub current_catalog_sha256: String,
    pub catalog_existed_on_disk: bool,
    pub valid: bool,
    pub validation_errors: Vec<String>,
    pub vram_warnings: Vec<String>,
    pub diffs: Vec<CatalogChangeDiff>,
    pub lico_decision_card: LicoDecisionCard,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CatalogApplyReport {
    pub proposal_id: String,
    pub dry_run: bool,
    pub applied: bool,
    pub prev_version: String,
    pub new_version: String,
    pub prev_sha256: String,
    pub new_catalog_sha256: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub archive_path: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ledger_path: Option<String>,
    pub vram_warnings: Vec<String>,
    pub diffs: Vec<CatalogChangeDiff>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CatalogHistoryEntry {
    pub op: String,
    pub timestamp_utc: String,
    pub proposal_id: String,
    pub prev_version: String,
    pub new_version: String,
    pub prev_sha256: String,
    pub new_sha256: String,
    pub archive_path: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CatalogRollbackReport {
    pub dry_run: bool,
    pub restored: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub target: Option<String>,
    pub restored_version: String,
    pub restored_sha256: String,
    pub previous_version: String,
    pub previous_sha256: String,
    pub archive_path: String,
    pub ledger_path: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct VcueWorkerDiscoverySpec {
    pub schema: String,
    pub current_catalog_version: String,
    pub base_catalog_sha256: String,
    pub hardware_tier: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub probed_vram_gib: Option<u32>,
    pub proposal_output_dir: String,
    pub prompt_text: String,
}

pub(crate) fn parse_model_stage(s: &str) -> Option<ModelStage> {
    ModelStage::ALL.into_iter().find(|st| st.as_str() == s)
}

pub(crate) fn parse_quality_tier(s: &str) -> Option<QualityTier> {
    match s.trim().to_ascii_lowercase().as_str() {
        "draft" => Some(QualityTier::Draft),
        "standard" => Some(QualityTier::Standard),
        "highlight" => Some(QualityTier::Highlight),
        _ => None,
    }
}

fn non_empty_opt(s: &str) -> Option<String> {
    let t = s.trim();
    (!t.is_empty()).then(|| t.to_string())
}

fn parse_resolution(s: &str) -> Option<(u32, u32)> {
    let (w, h) = s.trim().split_once('x').or_else(|| s.trim().split_once('X'))?;
    let (width, height) = (w.parse::<u32>().ok()?, h.parse::<u32>().ok()?);
    (width > 0 && height > 0).then_some((width, height))
}

fn entry_provenance_label(proposal: &CatalogUpdateProposal, change: &CatalogChange) -> String {
    match change.source_provenance.first() {
        Some(first) => {
            let pfx = &first.sha256[..12.min(first.sha256.len())];
            format!("proposal:{}|{}#{}", proposal.proposal_id, first.url, pfx)
        }
        None => format!("proposal:{}", proposal.proposal_id),
    }
}

pub(crate) fn apply_changes_to_catalog(
    base: &ModelCatalog,
    proposal: &CatalogUpdateProposal,
) -> Result<ModelCatalog, String> {
    let mut catalog = base.clone();
    catalog.catalog_version = Some(proposal.catalog_version.clone());
    catalog.source_provenance = Some(format!(
        "proposal:{} ({})",
        proposal.proposal_id, proposal.worker_id
    ));
    for (idx, change) in proposal.changes.iter().enumerate() {
        let prov = entry_provenance_label(proposal, change);
        match change.stage_or_kind.as_str() {
            "still_providers" => apply_still_change(&mut catalog, change, &prov, idx)?,
            "tts_providers" => apply_tts_change(&mut catalog, change, &prov, idx)?,
            stage_name => {
                let stage = parse_model_stage(stage_name)
                    .ok_or_else(|| format!("changes[{idx}]: unknown stage '{stage_name}'"))?;
                apply_profile_change(&mut catalog, stage, change, proposal, &prov, idx)?;
            }
        }
    }
    Ok(catalog)
}

fn apply_still_change(
    catalog: &mut ModelCatalog,
    change: &CatalogChange,
    prov: &str,
    idx: usize,
) -> Result<(), String> {
    let pos = catalog
        .still_providers
        .iter()
        .position(|p| p.id.eq_ignore_ascii_case(&change.provider));
    match change.op {
        CatalogChangeOp::Add => {
            if pos.is_some() {
                return Err(format!("changes[{idx}]: still_provider '{}' already exists", change.provider));
            }
            if change.set_default == Some(true) {
                for p in &mut catalog.still_providers { p.default = false; }
            }
            let mode = if change.provider.to_ascii_lowercase().contains("edit") { "img_edit" } else { "txt2img" };
            catalog.still_providers.push(StillProviderEntry {
                id: change.provider.clone(),
                display_name: change.profile_id.clone().unwrap_or_else(|| change.provider.clone()),
                mode: Some(mode.to_string()),
                endpoint: None,
                default: change.set_default.unwrap_or(false),
                min_vram_gib: Some(change.min_vram_gib),
                quant: non_empty_opt(&change.quant),
                preferred_resolution: non_empty_opt(&change.preferred_resolution),
                source_provenance: Some(prov.to_string()),
            });
        }
        CatalogChangeOp::Update => {
            let pos = pos.ok_or_else(|| format!("changes[{idx}]: still_provider '{}' not found", change.provider))?;
            if change.set_default == Some(true) {
                for p in &mut catalog.still_providers { p.default = false; }
            }
            let entry = &mut catalog.still_providers[pos];
            if let Some(d) = change.set_default { entry.default = d; }
            entry.min_vram_gib = Some(change.min_vram_gib);
            if let Some(q) = non_empty_opt(&change.quant) { entry.quant = Some(q); }
            if let Some(r) = non_empty_opt(&change.preferred_resolution) { entry.preferred_resolution = Some(r); }
            entry.source_provenance = Some(prov.to_string());
        }
        CatalogChangeOp::Deprecate => {
            let pos = pos.ok_or_else(|| format!("changes[{idx}]: still_provider '{}' not found", change.provider))?;
            if catalog.still_providers.len() <= 1 {
                return Err(format!("changes[{idx}]: cannot deprecate last still_provider '{}'", change.provider));
            }
            let removed = catalog.still_providers.remove(pos);
            if removed.default {
                if let Some(first) = catalog.still_providers.first_mut() { first.default = true; }
            }
        }
    }
    Ok(())
}

fn apply_tts_change(
    catalog: &mut ModelCatalog,
    change: &CatalogChange,
    prov: &str,
    idx: usize,
) -> Result<(), String> {
    let pos = catalog
        .tts_providers
        .iter()
        .position(|p| p.id.eq_ignore_ascii_case(&change.provider));
    match change.op {
        CatalogChangeOp::Add => {
            if pos.is_some() {
                return Err(format!("changes[{idx}]: tts_provider '{}' already exists", change.provider));
            }
            if change.set_default == Some(true) {
                for p in &mut catalog.tts_providers { p.default = false; }
            }
            catalog.tts_providers.push(TtsProviderEntry {
                id: change.provider.clone(),
                display_name: change.provider.clone(),
                voice_profile: change.profile_id.clone().unwrap_or_else(|| "default".to_string()),
                fx_chain: change.fx_chain.clone().unwrap_or_else(|| "none".to_string()),
                sample_rate: change.sample_rate.unwrap_or(48_000),
                endpoint: None,
                default: change.set_default.unwrap_or(false),
                min_vram_gib: Some(change.min_vram_gib),
                quant: non_empty_opt(&change.quant),
                preferred_resolution: non_empty_opt(&change.preferred_resolution),
                source_provenance: Some(prov.to_string()),
            });
        }
        CatalogChangeOp::Update => {
            let pos = pos.ok_or_else(|| format!("changes[{idx}]: tts_provider '{}' not found", change.provider))?;
            if change.set_default == Some(true) {
                for p in &mut catalog.tts_providers { p.default = false; }
            }
            let entry = &mut catalog.tts_providers[pos];
            if let Some(d) = change.set_default { entry.default = d; }
            if let Some(vp) = change.profile_id.as_deref().and_then(non_empty_opt) { entry.voice_profile = vp; }
            if let Some(fx) = change.fx_chain.as_deref().and_then(non_empty_opt) { entry.fx_chain = fx; }
            if let Some(sr) = change.sample_rate { entry.sample_rate = sr; }
            entry.min_vram_gib = Some(change.min_vram_gib);
            if let Some(q) = non_empty_opt(&change.quant) { entry.quant = Some(q); }
            if let Some(r) = non_empty_opt(&change.preferred_resolution) { entry.preferred_resolution = Some(r); }
            entry.source_provenance = Some(prov.to_string());
        }
        CatalogChangeOp::Deprecate => {
            let pos = pos.ok_or_else(|| format!("changes[{idx}]: tts_provider '{}' not found", change.provider))?;
            if catalog.tts_providers.len() <= 1 {
                return Err(format!("changes[{idx}]: cannot deprecate last tts_provider '{}'", change.provider));
            }
            let removed = catalog.tts_providers.remove(pos);
            if removed.default {
                if let Some(first) = catalog.tts_providers.first_mut() { first.default = true; }
            }
        }
    }
    Ok(())
}

fn resolve_profile_tier(catalog: &ModelCatalog, stage: ModelStage, change: &CatalogChange) -> QualityTier {
    if let Some(t) = change.tier.as_deref().and_then(parse_quality_tier) {
        return t;
    }
    let needle = change.profile_id.as_deref().unwrap_or(change.provider.as_str());
    catalog
        .profiles
        .iter()
        .find(|p| p.stage == stage && p.model_id.eq_ignore_ascii_case(needle))
        .map(|p| p.tier)
        .unwrap_or(QualityTier::Standard)
}

fn apply_profile_change(
    catalog: &mut ModelCatalog,
    stage: ModelStage,
    change: &CatalogChange,
    proposal: &CatalogUpdateProposal,
    prov: &str,
    idx: usize,
) -> Result<(), String> {
    let tier = resolve_profile_tier(catalog, stage, change);
    let profile = catalog
        .profile_mut(stage, tier)
        .ok_or_else(|| format!("changes[{idx}]: missing profile slot ({stage}, {tier})"))?;
    let target_id = change.profile_id.clone().unwrap_or_else(|| change.provider.clone());
    match change.op {
        CatalogChangeOp::Add => {
            if profile.model_id.eq_ignore_ascii_case(&target_id) {
                return Err(format!("changes[{idx}]: profile ({stage}, {tier}) already uses '{target_id}'"));
            }
            apply_profile_fields(profile, &target_id, change, prov);
        }
        CatalogChangeOp::Update => apply_profile_fields(profile, &target_id, change, prov),
        CatalogChangeOp::Deprecate => {
            let matches_active = profile.model_id.eq_ignore_ascii_case(&change.provider)
                || change.profile_id.as_deref().is_some_and(|p| profile.model_id.eq_ignore_ascii_case(p));
            if !matches_active {
                return Err(format!(
                    "changes[{idx}]: profile ({stage}, {tier}) active '{}' != deprecate target '{}'",
                    profile.model_id, change.provider
                ));
            }
            if let Some(def) = ModelCatalog::default_pre_gpu().profile(stage, tier) {
                if !def.model_id.eq_ignore_ascii_case(&profile.model_id) {
                    *profile = def.clone();
                } else {
                    profile.model_id = format!("{}_{}_fallback_v1", stage.as_str(), tier.as_str());
                    profile.backend = ModelBackendKind::MockSynthetic;
                    profile.quant = None;
                }
            }
            profile.source_provenance = Some(format!(
                "deprecated:{}|proposal:{}",
                change.provider, proposal.proposal_id
            ));
        }
    }
    Ok(())
}

fn apply_profile_fields(p: &mut ModelProfile, target_id: &str, change: &CatalogChange, prov: &str) {
    p.model_id = target_id.to_string();
    p.min_vram_gib = Some(change.min_vram_gib);
    p.estimated_vram_gb = change.min_vram_gib;
    if let Some(q) = non_empty_opt(&change.quant) { p.quant = Some(q); }
    if let Some(res) = non_empty_opt(&change.preferred_resolution) {
        if p.stage.is_visual() {
            if let Some((w, h)) = parse_resolution(&res) { p.width = w; p.height = h; }
        }
        p.preferred_resolution = Some(res);
    }
    if let Some(first) = change.source_provenance.first() {
        p.workflow_sha = first.sha256.to_ascii_lowercase();
    }
    p.source_provenance = Some(prov.to_string());
}

pub(crate) fn build_proposal_diffs(
    catalog: &ModelCatalog,
    proposal: &CatalogUpdateProposal,
) -> Vec<CatalogChangeDiff> {
    proposal.changes.iter().map(|c| build_single_change_diff(catalog, c)).collect()
}

fn build_single_change_diff(catalog: &ModelCatalog, change: &CatalogChange) -> CatalogChangeDiff {
    let mut diffs = Vec::new();
    let keep = change.op != CatalogChangeOp::Deprecate;
    let target_summary = match change.stage_or_kind.as_str() {
        "still_providers" => {
            let cur = catalog.still_provider(&change.provider);
            push_diff(&mut diffs, "min_vram_gib", cur.and_then(|c| c.min_vram_gib.map(|v| v.to_string())), keep.then(|| change.min_vram_gib.to_string()));
            push_diff(&mut diffs, "quant", cur.and_then(|c| c.quant.clone()), keep.then(|| non_empty_opt(&change.quant)).flatten());
            push_diff(&mut diffs, "preferred_resolution", cur.and_then(|c| c.preferred_resolution.clone()), keep.then(|| non_empty_opt(&change.preferred_resolution)).flatten());
            if let Some(d) = change.set_default {
                push_diff(&mut diffs, "default", cur.map(|c| c.default.to_string()), Some(d.to_string()));
            }
            format!("still_providers/{}", change.provider)
        }
        "tts_providers" => {
            let cur = catalog.tts_provider(&change.provider);
            push_diff(&mut diffs, "min_vram_gib", cur.and_then(|c| c.min_vram_gib.map(|v| v.to_string())), keep.then(|| change.min_vram_gib.to_string()));
            push_diff(&mut diffs, "quant", cur.and_then(|c| c.quant.clone()), keep.then(|| non_empty_opt(&change.quant)).flatten());
            if let Some(fx) = &change.fx_chain {
                push_diff(&mut diffs, "fx_chain", cur.map(|c| c.fx_chain.clone()), Some(fx.clone()));
            }
            if let Some(sr) = change.sample_rate {
                push_diff(&mut diffs, "sample_rate", cur.map(|c| c.sample_rate.to_string()), Some(sr.to_string()));
            }
            format!("tts_providers/{}", change.provider)
        }
        other => {
            if let Some(stage) = parse_model_stage(other) {
                let tier = resolve_profile_tier(catalog, stage, change);
                let cur = catalog.profile(stage, tier);
                let after_id = if keep {
                    change.profile_id.clone().unwrap_or_else(|| change.provider.clone())
                } else {
                    format!("{}_{}_fallback_v1", stage.as_str(), tier.as_str())
                };
                push_diff(&mut diffs, "model_id", cur.map(|p| p.model_id.clone()), Some(after_id));
                push_diff(&mut diffs, "min_vram_gib", cur.and_then(|p| p.min_vram_gib.map(|v| v.to_string())), keep.then(|| change.min_vram_gib.to_string()));
                push_diff(&mut diffs, "quant", cur.and_then(|p| p.quant.clone()), keep.then(|| non_empty_opt(&change.quant)).flatten());
                push_diff(&mut diffs, "preferred_resolution", cur.and_then(|p| p.preferred_resolution.clone()), keep.then(|| non_empty_opt(&change.preferred_resolution)).flatten());
                format!("{other}/{}/{tier}", change.provider)
            } else {
                format!("{other}/{}", change.provider)
            }
        }
    };
    CatalogChangeDiff {
        op: change.op,
        stage_or_kind: change.stage_or_kind.clone(),
        provider: change.provider.clone(),
        target_summary,
        license: change.license.clone(),
        benchmark_summary: change.benchmark_summary.clone(),
        provenance_urls: change.source_provenance.iter().map(|p| p.url.clone()).collect(),
        field_diffs: diffs,
    }
}

fn push_diff(out: &mut Vec<CatalogFieldDiff>, field: &str, before: Option<String>, after: Option<String>) {
    if before != after {
        out.push(CatalogFieldDiff { field: field.to_string(), before, after });
    }
}

pub(crate) fn build_lico_decision_card(
    proposal: &CatalogUpdateProposal,
    snap: &WorkspaceCatalogSnapshot,
    valid: bool,
    errors: &[String],
    vram_warnings: &[String],
    diffs: &[CatalogChangeDiff],
) -> LicoDecisionCard {
    let status = if valid { "VALID" } else { "INVALID" };
    let title = format!("Catalog Update Proposal {} -> {} [{status}]", proposal.proposal_id, proposal.catalog_version);
    let mut lines = vec![format!(
        "Worker: {} | Base SHA-256: {} | Changes: {}",
        proposal.worker_id,
        &snap.sha256[..12.min(snap.sha256.len())],
        diffs.len()
    )];
    for d in diffs {
        lines.push(format!("- [{}] {} ({}): {}", d.op.as_str(), d.target_summary, d.license, d.benchmark_summary));
    }
    if !vram_warnings.is_empty() {
        lines.push(format!("VRAM warnings: {}", vram_warnings.join(" | ")));
    }
    if !errors.is_empty() {
        lines.push(format!("Validation errors: {}", errors.join(" | ")));
    }
    let approve_con = if !valid {
        "Proposal failed fail-closed validation and cannot be applied".to_string()
    } else if !vram_warnings.is_empty() {
        format!("{} change(s) exceed probed VRAM; fallback or offload may be needed", vram_warnings.len())
    } else {
        "Updates active vcue_models.json (previous snapshot archived for instant rollback)".to_string()
    };
    LicoDecisionCard {
        title,
        body: lines.join("\n"),
        options: vec![
            LicoDecisionOption {
                id: "approve".to_string(),
                label: "Approve and apply atomically".to_string(),
                pro: "Archives current vcue_models.json and applies verified catalog updates".to_string(),
                con: approve_con,
            },
            LicoDecisionOption {
                id: "reject".to_string(),
                label: "Reject and keep current catalog".to_string(),
                pro: "Zero workspace mutation; preserves current verified baseline".to_string(),
                con: "Defers candidate model/quantization improvements".to_string(),
            },
        ],
        recommend: if valid { "approve" } else { "reject" }.to_string(),
    }
}
