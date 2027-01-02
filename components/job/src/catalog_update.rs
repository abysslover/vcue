//! Fail-closed validator, 5-step transactional lifecycle (`list`/`review`/`apply`/`rollback`),
//! and read-only Lico `vcue-worker` discovery prompt builder for `vcue_models.json`.

use crate::catalog_update_types::{
    apply_changes_to_catalog, build_lico_decision_card, build_proposal_diffs, parse_model_stage,
    parse_quality_tier, CatalogApplyReport, CatalogHistoryEntry, CatalogProposalSummary,
    CatalogReviewReport, CatalogRollbackReport, CatalogUpdateProposal, CatalogValidationReport,
    VcueWorkerDiscoverySpec, WorkspaceCatalogSnapshot, HISTORY_LEDGER_FILE, HISTORY_REL_DIR,
    PROPOSALS_REL_DIR, SCHEMA_CATALOG_PROPOSAL, SCHEMA_WORKER_DISCOVERY,
};
use crate::crypto::sha256_hex;
use crate::models::{ModelCatalog, MODELS_V1_FILENAME};
use crate::time::{now_rfc3339, parse_rfc3339_epoch_secs};
use std::fs::{self, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use vcue_model::contains_middle_dot;

static ATOMIC_TMP_SEQ: AtomicU64 = AtomicU64::new(1);

/// Loads `vcue_models.json` bytes + SHA-256 from `workspace_root`, or falls back to the
/// canonical default pre-GPU catalog when absent (clearly reported via `existed_on_disk`).
pub fn load_workspace_catalog_snapshot(
    workspace_root: &Path,
) -> Result<WorkspaceCatalogSnapshot, String> {
    let path = workspace_root.join(MODELS_V1_FILENAME);
    if path.is_file() {
        let raw_bytes = fs::read(&path)
            .map_err(|e| format!("failed to read {}: {e}", path.display()))?;
        let sha256 = sha256_hex(&raw_bytes);
        let catalog: ModelCatalog = serde_json::from_slice(&raw_bytes)
            .map_err(|e| format!("invalid {}: {e}", MODELS_V1_FILENAME))?;
        catalog
            .validate()
            .map_err(|e| format!("workspace {} failed validation: {e}", MODELS_V1_FILENAME))?;
        Ok(WorkspaceCatalogSnapshot { catalog, raw_bytes, sha256, existed_on_disk: true })
    } else {
        let catalog = ModelCatalog::default_pre_gpu();
        let raw_bytes = serialize_catalog_canonical(&catalog)?;
        let sha256 = sha256_hex(&raw_bytes);
        Ok(WorkspaceCatalogSnapshot { catalog, raw_bytes, sha256, existed_on_disk: false })
    }
}

/// Returns `(sha256, existed_on_disk)` for the workspace's `vcue_models.json`.
pub fn workspace_catalog_sha256(workspace_root: &Path) -> Result<(String, bool), String> {
    let snap = load_workspace_catalog_snapshot(workspace_root)?;
    Ok((snap.sha256, snap.existed_on_disk))
}

/// Fail-closed validator for `CatalogUpdateProposal` against the workspace's live catalog.
pub fn validate_catalog_proposal(
    workspace_root: &Path,
    proposal: &CatalogUpdateProposal,
    probed_vram_gib: Option<u32>,
) -> Result<CatalogValidationReport, String> {
    let snap = load_workspace_catalog_snapshot(workspace_root)?;
    let (errors, vram_warnings) = collect_validation_diagnostics(&snap, proposal, probed_vram_gib);
    if !errors.is_empty() {
        return Err(errors.join("; "));
    }
    Ok(CatalogValidationReport {
        valid: true,
        base_catalog_sha256: snap.sha256,
        catalog_existed_on_disk: snap.existed_on_disk,
        probed_vram_gib,
        vram_warnings,
        errors,
    })
}

/// Scans `.vcue/catalog-proposals/*.json` (skipping internal `_`-prefixed and hidden `.`-prefixed
/// helper files such as `_last_discovery_spec.json`) and returns summaries deterministically
/// sorted by `proposal_id`.
pub fn list_catalog_proposals(
    workspace_root: &Path,
) -> Result<Vec<CatalogProposalSummary>, String> {
    let dir = workspace_root.join(PROPOSALS_REL_DIR);
    if !dir.exists() {
        return Ok(Vec::new());
    }
    let rd = fs::read_dir(&dir).map_err(|e| format!("failed to read {}: {e}", dir.display()))?;
    let mut paths: Vec<PathBuf> = rd
        .flatten()
        .map(|e| e.path())
        .filter(|p| {
            p.is_file()
                && p.file_name()
                    .and_then(|n| n.to_str())
                    .is_some_and(|n| !n.starts_with('_') && !n.starts_with('.'))
                && p.extension()
                    .and_then(|e| e.to_str())
                    .is_some_and(|e| e.eq_ignore_ascii_case("json"))
        })
        .collect();
    paths.sort();

    let mut out = Vec::with_capacity(paths.len());
    for path in paths {
        let fname = path.file_name().and_then(|s| s.to_str()).unwrap_or("unknown.json");
        let rel_path = format!("{PROPOSALS_REL_DIR}/{fname}");
        let stem = path.file_stem().and_then(|s| s.to_str()).unwrap_or("unknown").to_string();
        match fs::read_to_string(&path)
            .map_err(|e| format!("io error: {e}"))
            .and_then(|raw| serde_json::from_str::<CatalogUpdateProposal>(&raw).map_err(|e| format!("parse error: {e}")))
        {
            Ok(prop) => out.push(CatalogProposalSummary {
                proposal_id: prop.proposal_id,
                catalog_version: prop.catalog_version,
                base_catalog_sha256: prop.base_catalog_sha256,
                created_at_utc: prop.created_at_utc,
                worker_id: prop.worker_id,
                change_count: prop.changes.len(),
                file_path: rel_path,
                parse_error: None,
            }),
            Err(err) => out.push(CatalogProposalSummary {
                proposal_id: stem,
                catalog_version: String::new(),
                base_catalog_sha256: String::new(),
                created_at_utc: String::new(),
                worker_id: String::new(),
                change_count: 0,
                file_path: rel_path,
                parse_error: Some(err),
            }),
        }
    }
    out.sort_by(|a, b| a.proposal_id.cmp(&b.proposal_id).then_with(|| a.file_path.cmp(&b.file_path)));
    Ok(out)
}

/// Read-only proposal review returning validation status, side-by-side diffs against the
/// current catalog, VRAM warnings, and a ready-to-post Lico Dashboard decision card.
pub fn review_catalog_proposal(
    workspace_root: &Path,
    proposal_id: &str,
    probed_vram_gib: Option<u32>,
) -> Result<CatalogReviewReport, String> {
    let proposal = load_proposal_by_id(workspace_root, proposal_id)?;
    let snap = load_workspace_catalog_snapshot(workspace_root)?;
    let (mut errors, vram_warnings) = collect_validation_diagnostics(&snap, &proposal, probed_vram_gib);
    if proposal.proposal_id != proposal_id {
        errors.push(format!("proposal_id '{}' does not match requested id '{}'", proposal.proposal_id, proposal_id));
    }
    let diffs = build_proposal_diffs(&snap.catalog, &proposal);
    let valid = errors.is_empty();
    let card = build_lico_decision_card(&proposal, &snap, valid, &errors, &vram_warnings, &diffs);
    Ok(CatalogReviewReport {
        proposal_id: proposal.proposal_id,
        catalog_version: proposal.catalog_version,
        worker_id: proposal.worker_id,
        created_at_utc: proposal.created_at_utc,
        base_catalog_sha256: proposal.base_catalog_sha256,
        current_catalog_sha256: snap.sha256,
        catalog_existed_on_disk: snap.existed_on_disk,
        valid,
        validation_errors: errors,
        vram_warnings,
        diffs,
        lico_decision_card: card,
    })
}

/// Validates and atomically applies a proposal (or previews without disk mutation when
/// `dry_run == true`), archiving the previous catalog and appending an audit ledger entry.
pub fn apply_catalog_proposal(
    workspace_root: &Path,
    proposal_id: &str,
    dry_run: bool,
    probed_vram_gib: Option<u32>,
) -> Result<CatalogApplyReport, String> {
    let proposal = load_proposal_by_id(workspace_root, proposal_id)?;
    if proposal.proposal_id != proposal_id {
        return Err(format!("proposal_id '{}' does not match requested id '{}'", proposal.proposal_id, proposal_id));
    }
    let snap = load_workspace_catalog_snapshot(workspace_root)?;
    let (errors, vram_warnings) = collect_validation_diagnostics(&snap, &proposal, probed_vram_gib);
    if !errors.is_empty() {
        return Err(errors.join("; "));
    }

    let diffs = build_proposal_diffs(&snap.catalog, &proposal);
    let merged = apply_changes_to_catalog(&snap.catalog, &proposal)?;
    merged.validate().map_err(|e| format!("merged catalog failed validation: {e}"))?;
    let new_bytes = serialize_catalog_canonical(&merged)?;
    let new_catalog_sha256 = sha256_hex(&new_bytes);

    let prev_version = snap.catalog.catalog_version.clone().unwrap_or_else(|| "unknown".to_string());
    let safe_prev = sanitize_filename_segment(&prev_version);
    let sha_prefix = &snap.sha256[..12.min(snap.sha256.len())];
    let archive_rel = format!("{HISTORY_REL_DIR}/{safe_prev}_{sha_prefix}.json");
    let ledger_rel = format!("{HISTORY_REL_DIR}/{HISTORY_LEDGER_FILE}");

    if !dry_run {
        write_bytes_atomic_fsync(&workspace_root.join(&archive_rel), &snap.raw_bytes)?;
        write_bytes_atomic_fsync(&workspace_root.join(MODELS_V1_FILENAME), &new_bytes)?;
        let ledger_entry = CatalogHistoryEntry {
            op: "apply".to_string(),
            timestamp_utc: now_rfc3339(),
            proposal_id: proposal.proposal_id.clone(),
            prev_version: prev_version.clone(),
            new_version: proposal.catalog_version.clone(),
            prev_sha256: snap.sha256.clone(),
            new_sha256: new_catalog_sha256.clone(),
            archive_path: archive_rel.clone(),
        };
        append_ledger_entry(&workspace_root.join(&ledger_rel), &ledger_entry)?;
    }

    Ok(CatalogApplyReport {
        proposal_id: proposal.proposal_id,
        dry_run,
        applied: !dry_run,
        prev_version,
        new_version: proposal.catalog_version,
        prev_sha256: snap.sha256,
        new_catalog_sha256,
        archive_path: Some(archive_rel),
        ledger_path: Some(ledger_rel),
        vram_warnings,
        diffs,
    })
}

/// Reads all recorded entries from `.vcue/catalog-history/ledger.jsonl`.
pub fn read_catalog_history(workspace_root: &Path) -> Result<Vec<CatalogHistoryEntry>, String> {
    let ledger_path = workspace_root.join(HISTORY_REL_DIR).join(HISTORY_LEDGER_FILE);
    if !ledger_path.is_file() {
        return Ok(Vec::new());
    }
    let raw = fs::read_to_string(&ledger_path)
        .map_err(|e| format!("failed to read {}: {e}", ledger_path.display()))?;
    let mut entries = Vec::new();
    for (idx, line) in raw.lines().enumerate() {
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        let entry: CatalogHistoryEntry = serde_json::from_str(trimmed)
            .map_err(|e| format!("corrupted ledger line {}: {e}", idx + 1))?;
        entries.push(entry);
    }
    Ok(entries)
}

/// Restores a previously archived `vcue_models.json` snapshot after fail-closed SHA-256
/// verification against `ledger.jsonl`.
pub fn rollback_catalog(
    workspace_root: &Path,
    target: Option<&str>,
    dry_run: bool,
) -> Result<CatalogRollbackReport, String> {
    let ledger_rel = format!("{HISTORY_REL_DIR}/{HISTORY_LEDGER_FILE}");
    let entries = read_catalog_history(workspace_root)?;
    let apply_entries: Vec<&CatalogHistoryEntry> = entries.iter().filter(|e| e.op == "apply").collect();
    if apply_entries.is_empty() {
        return Err("no archived catalog apply entries found in ledger".to_string());
    }

    let chosen = match target {
        None => *apply_entries.last().ok_or_else(|| "no archived snapshot available".to_string())?,
        Some(t) => {
            let trimmed = t.trim();
            if trimmed.is_empty() {
                return Err("rollback target must not be empty".to_string());
            }
            let lower = trimmed.to_ascii_lowercase();
            apply_entries
                .iter()
                .rev()
                .copied()
                .find(|e| e.prev_version == trimmed || e.prev_sha256.starts_with(&lower))
                .ok_or_else(|| format!("no archived catalog snapshot matching '{trimmed}'"))?
        }
    };

    if chosen.archive_path.contains("..") || chosen.archive_path.starts_with('/') || chosen.archive_path.starts_with('\\') {
        return Err(format!("unsafe archive_path '{}' in ledger", chosen.archive_path));
    }

    let archive_bytes = fs::read(workspace_root.join(&chosen.archive_path))
        .map_err(|e| format!("failed to read archive {}: {e}", chosen.archive_path))?;
    let actual_sha = sha256_hex(&archive_bytes);
    if actual_sha != chosen.prev_sha256 {
        return Err(format!(
            "archive SHA-256 mismatch for {}: expected {}, got {}",
            chosen.archive_path, chosen.prev_sha256, actual_sha
        ));
    }
    let restored_catalog: ModelCatalog = serde_json::from_slice(&archive_bytes)
        .map_err(|e| format!("archived catalog {} is invalid JSON: {e}", chosen.archive_path))?;
    restored_catalog
        .validate()
        .map_err(|e| format!("archived catalog {} failed validation: {e}", chosen.archive_path))?;

    let current_snap = load_workspace_catalog_snapshot(workspace_root)?;
    let previous_version = current_snap.catalog.catalog_version.clone().unwrap_or_else(|| "unknown".to_string());

    if !dry_run {
        write_bytes_atomic_fsync(&workspace_root.join(MODELS_V1_FILENAME), &archive_bytes)?;
        let rb_entry = CatalogHistoryEntry {
            op: "rollback".to_string(),
            timestamp_utc: now_rfc3339(),
            proposal_id: chosen.proposal_id.clone(),
            prev_version: previous_version.clone(),
            new_version: chosen.prev_version.clone(),
            prev_sha256: current_snap.sha256.clone(),
            new_sha256: actual_sha.clone(),
            archive_path: chosen.archive_path.clone(),
        };
        append_ledger_entry(&workspace_root.join(&ledger_rel), &rb_entry)?;
    }

    Ok(CatalogRollbackReport {
        dry_run,
        restored: !dry_run,
        target: target.map(str::to_string),
        restored_version: chosen.prev_version.clone(),
        restored_sha256: actual_sha,
        previous_version,
        previous_sha256: current_snap.sha256,
        archive_path: chosen.archive_path.clone(),
        ledger_path: ledger_rel,
    })
}

/// Builds a deterministic read-only Lico `vcue-worker` discovery prompt & specification anchored
/// to the workspace's current `vcue_models.json` SHA-256 and probed hardware tier.
pub fn build_vcue_worker_discovery_spec(
    workspace_root: &Path,
    hardware_tier: &str,
    probed_vram_gib: Option<u32>,
) -> Result<VcueWorkerDiscoverySpec, String> {
    let tier = hardware_tier.trim();
    if tier.is_empty() {
        return Err("hardware_tier must not be empty".to_string());
    }
    if contains_middle_dot(tier) || contains_forbidden_local_path(tier) {
        return Err("hardware_tier contains forbidden characters or local path".to_string());
    }

    let snap = load_workspace_catalog_snapshot(workspace_root)?;
    let current_version = snap.catalog.catalog_version.clone().unwrap_or_else(|| "0.0.62".to_string());
    let still_ids: Vec<&str> = snap.catalog.still_providers.iter().map(|p| p.id.as_str()).collect();
    let tts_ids: Vec<&str> = snap.catalog.tts_providers.iter().map(|p| p.id.as_str()).collect();
    let vram_desc = probed_vram_gib.map(|v| format!("{v} GiB")).unwrap_or_else(|| "unknown".to_string());

    let prompt_text = format!(
        "You are a lightweight read-only Lico vcue-worker pipeline advisor.\n\
         Goal: Inspect the latest open-weight still, video, and TTS models and quantization recipes\n\
         (int8, fp8, w4a8, bf16, nvfp4) suitable for hardware_tier={tier} (probed_vram_gib={vram_desc}).\n\
         Baseline catalog_version={current_version}, base_catalog_sha256={base_sha}.\n\
         Current still_providers=[{stills}], tts_providers=[{tts}].\n\
         Output: Emit a single strict JSON document matching schema '{schema}' into\n\
         '{out_dir}/<proposal_id>.json' with base_catalog_sha256='{base_sha}'.\n\
         Every change must include non-empty SPDX license, measured benchmark_summary, and\n\
         source_provenance entries with URL and 64-hex SHA-256.\n\
         Strict boundaries: NEVER mutate {models_file} or workspace configs directly, NEVER run\n\
         arbitrary shell scripts, NEVER modify GPU policy or weaken reserved GPU exclusions,\n\
         NEVER emit U+00B7 middle dots, and NEVER include machine-specific local absolute paths.",
        base_sha = snap.sha256,
        stills = still_ids.join(", "),
        tts = tts_ids.join(", "),
        schema = SCHEMA_CATALOG_PROPOSAL,
        out_dir = PROPOSALS_REL_DIR,
        models_file = MODELS_V1_FILENAME,
    );

    Ok(VcueWorkerDiscoverySpec {
        schema: SCHEMA_WORKER_DISCOVERY.to_string(),
        current_catalog_version: current_version,
        base_catalog_sha256: snap.sha256,
        hardware_tier: tier.to_string(),
        probed_vram_gib,
        proposal_output_dir: PROPOSALS_REL_DIR.to_string(),
        prompt_text,
    })
}

fn load_proposal_by_id(workspace_root: &Path, proposal_id: &str) -> Result<CatalogUpdateProposal, String> {
    validate_proposal_id_token(proposal_id)?;
    let path = workspace_root.join(PROPOSALS_REL_DIR).join(format!("{proposal_id}.json"));
    let raw = fs::read_to_string(&path).map_err(|e| format!("failed to read proposal '{proposal_id}': {e}"))?;
    serde_json::from_str::<CatalogUpdateProposal>(&raw)
        .map_err(|e| format!("invalid proposal JSON '{proposal_id}': {e}"))
}

fn validate_proposal_id_token(id: &str) -> Result<(), String> {
    if id.trim().is_empty() || id.trim() != id {
        return Err("proposal_id must be non-empty without leading/trailing whitespace".to_string());
    }
    if id.contains('/') || id.contains('\\') || id.contains("..") {
        return Err(format!("proposal_id '{id}' contains forbidden path traversal"));
    }
    Ok(())
}

fn collect_validation_diagnostics(
    snap: &WorkspaceCatalogSnapshot,
    proposal: &CatalogUpdateProposal,
    probed_vram_gib: Option<u32>,
) -> (Vec<String>, Vec<String>) {
    let mut errors = Vec::new();
    let mut vram_warnings = Vec::new();

    if proposal.schema != SCHEMA_CATALOG_PROPOSAL {
        errors.push(format!("invalid schema '{}', expected '{SCHEMA_CATALOG_PROPOSAL}'", proposal.schema));
    }
    if let Err(e) = validate_proposal_id_token(&proposal.proposal_id) { errors.push(e); }
    if proposal.catalog_version.trim().is_empty() { errors.push("catalog_version must not be empty".to_string()); }
    if proposal.worker_id.trim().is_empty() { errors.push("worker_id must not be empty".to_string()); }
    if proposal.created_at_utc.trim().is_empty() || parse_rfc3339_epoch_secs(&proposal.created_at_utc).is_none() {
        errors.push("created_at_utc must be a valid RFC-3339 timestamp".to_string());
    }
    if proposal.changes.is_empty() { errors.push("changes must not be empty".to_string()); }

    if !is_valid_sha256_hex(&proposal.base_catalog_sha256) {
        errors.push("base_catalog_sha256 must be a valid 64-hex SHA-256 digest".to_string());
    } else if !proposal.base_catalog_sha256.eq_ignore_ascii_case(&snap.sha256) {
        errors.push(format!(
            "stale base_catalog_sha256: proposal expects '{}', current {MODELS_V1_FILENAME} (on_disk={}) is '{}'",
            proposal.base_catalog_sha256, snap.existed_on_disk, snap.sha256
        ));
    }

    for (field, val) in [
        ("schema", proposal.schema.as_str()),
        ("proposal_id", proposal.proposal_id.as_str()),
        ("catalog_version", proposal.catalog_version.as_str()),
        ("base_catalog_sha256", proposal.base_catalog_sha256.as_str()),
        ("created_at_utc", proposal.created_at_utc.as_str()),
        ("worker_id", proposal.worker_id.as_str()),
    ] {
        check_string_hygiene(field, val, &mut errors);
    }

    for (idx, change) in proposal.changes.iter().enumerate() {
        let pfx = format!("changes[{idx}]");
        if change.stage_or_kind.trim().is_empty() || !is_supported_stage_or_kind(&change.stage_or_kind) {
            errors.push(format!("{pfx}.stage_or_kind '{}' is not supported", change.stage_or_kind));
        }
        if change.provider.trim().is_empty() { errors.push(format!("{pfx}.provider must not be empty")); }
        if change.license.trim().is_empty() { errors.push(format!("{pfx}.license must not be empty")); }
        if let Some(t) = change.tier.as_deref() {
            if parse_quality_tier(t).is_none() { errors.push(format!("{pfx}.tier '{t}' is invalid")); }
        }
        if change.sample_rate == Some(0) { errors.push(format!("{pfx}.sample_rate must be > 0")); }

        for (sub, val) in [
            ("stage_or_kind", change.stage_or_kind.as_str()),
            ("provider", change.provider.as_str()),
            ("quant", change.quant.as_str()),
            ("preferred_resolution", change.preferred_resolution.as_str()),
            ("license", change.license.as_str()),
            ("benchmark_summary", change.benchmark_summary.as_str()),
        ] {
            check_string_hygiene(&format!("{pfx}.{sub}"), val, &mut errors);
        }
        for (sub, opt) in [
            ("profile_id", change.profile_id.as_deref()),
            ("tier", change.tier.as_deref()),
            ("fx_chain", change.fx_chain.as_deref()),
        ] {
            if let Some(v) = opt { check_string_hygiene(&format!("{pfx}.{sub}"), v, &mut errors); }
        }

        if change.source_provenance.is_empty() {
            errors.push(format!("{pfx}.source_provenance must not be empty"));
        }
        for (pidx, prov) in change.source_provenance.iter().enumerate() {
            let ppfx = format!("{pfx}.source_provenance[{pidx}]");
            if prov.url.trim().is_empty() { errors.push(format!("{ppfx}.url must not be empty")); }
            if prov.url.trim().to_ascii_lowercase().starts_with("file://") {
                errors.push(format!("{ppfx}.url must not use local file:// scheme"));
            }
            if !is_valid_sha256_hex(&prov.sha256) {
                errors.push(format!("{ppfx}.sha256 must be a valid 64-hex SHA-256 digest"));
            }
            if prov.retrieved_at_utc.trim().is_empty() { errors.push(format!("{ppfx}.retrieved_at_utc must not be empty")); }
            if prov.artifact_kind.trim().is_empty() { errors.push(format!("{ppfx}.artifact_kind must not be empty")); }
            for (sub, val) in [
                ("url", prov.url.as_str()),
                ("sha256", prov.sha256.as_str()),
                ("retrieved_at_utc", prov.retrieved_at_utc.as_str()),
                ("artifact_kind", prov.artifact_kind.as_str()),
            ] {
                check_string_hygiene(&format!("{ppfx}.{sub}"), val, &mut errors);
            }
        }

        if let Some(probed) = probed_vram_gib {
            if change.min_vram_gib > probed {
                vram_warnings.push(format!(
                    "{pfx} ({}/{}) requires {} GiB VRAM, exceeding probed {} GiB",
                    change.stage_or_kind, change.provider, change.min_vram_gib, probed
                ));
            }
        }
    }

    if errors.is_empty() {
        match apply_changes_to_catalog(&snap.catalog, proposal) {
            Ok(merged) => {
                if let Err(e) = merged.validate() {
                    errors.push(format!("merged catalog validation failed: {e}"));
                }
            }
            Err(e) => errors.push(e),
        }
    }

    (errors, vram_warnings)
}

fn check_string_hygiene(field: &str, value: &str, errors: &mut Vec<String>) {
    if contains_middle_dot(value) {
        errors.push(format!("{field} contains forbidden U+00B7 middle dot"));
    }
    if contains_forbidden_local_path(value) {
        errors.push(format!("{field} contains forbidden local absolute path"));
    }
    let lower = value.to_ascii_lowercase();
    if lower.contains("reserved_gpus") || lower.contains("allow_live_gpu") {
        errors.push(format!("{field} references protected GPU policy field (reserved_gpus/allow_live_gpu)"));
    }
}

fn contains_forbidden_local_path(s: &str) -> bool {
    const UNIX_PATTERNS: &[&str] = &[
        concat!("/", "data/"),
        concat!("/", "ssd2/"),
        concat!("/", "home/"),
        concat!("/", "Users/"),
    ];
    if UNIX_PATTERNS.iter().any(|pat| s.contains(pat)) {
        return true;
    }
    let lower = s.to_ascii_lowercase();
    lower.contains(concat!("c:\\", "users\\")) || lower.contains(concat!("c:/", "users/"))
}

fn is_valid_sha256_hex(s: &str) -> bool {
    s.len() == 64 && s.bytes().all(|b| b.is_ascii_hexdigit())
}

fn is_supported_stage_or_kind(s: &str) -> bool {
    s == "still_providers" || s == "tts_providers" || parse_model_stage(s).is_some()
}

fn serialize_catalog_canonical(catalog: &ModelCatalog) -> Result<Vec<u8>, String> {
    let mut bytes = serde_json::to_vec_pretty(catalog)
        .map_err(|e| format!("failed to serialize catalog: {e}"))?;
    bytes.push(b'\n');
    Ok(bytes)
}

fn sanitize_filename_segment(s: &str) -> String {
    let clean: String = s
        .chars()
        .map(|c| if c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | '_') { c } else { '_' })
        .collect();
    if clean.is_empty() || clean == "." || clean == ".." { "snapshot".to_string() } else { clean }
}

fn write_bytes_atomic_fsync(path: &Path, bytes: &[u8]) -> Result<(), String> {
    let parent = path.parent().unwrap_or_else(|| Path::new("."));
    if !parent.as_os_str().is_empty() {
        fs::create_dir_all(parent).map_err(|e| format!("failed to create directory {}: {e}", parent.display()))?;
    }
    let name = path.file_name().and_then(|n| n.to_str()).unwrap_or("vcue_catalog");
    let pid = std::process::id();
    let seq = ATOMIC_TMP_SEQ.fetch_add(1, Ordering::Relaxed);
    let tmp = parent.join(format!(".{name}.tmp.{pid}.{seq}"));

    let write_res = (|| -> std::io::Result<()> {
        let mut f = OpenOptions::new().create_new(true).write(true).open(&tmp)?;
        f.write_all(bytes)?;
        f.sync_all()?;
        Ok(())
    })();
    if let Err(e) = write_res {
        let _ = fs::remove_file(&tmp);
        return Err(format!("atomic write failed for {}: {e}", path.display()));
    }
    rename_replace(&tmp, path).map_err(|e| {
        let _ = fs::remove_file(&tmp);
        format!("atomic rename failed for {}: {e}", path.display())
    })
}

fn rename_replace(tmp: &Path, dst: &Path) -> std::io::Result<()> {
    match fs::rename(tmp, dst) {
        Ok(()) => Ok(()),
        #[cfg(windows)]
        Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists && dst.exists() => {
            fs::remove_file(dst)?;
            fs::rename(tmp, dst)
        }
        Err(e) => Err(e),
    }
}

fn append_ledger_entry(ledger_path: &Path, entry: &CatalogHistoryEntry) -> Result<(), String> {
    if let Some(parent) = ledger_path.parent() {
        fs::create_dir_all(parent).map_err(|e| format!("failed to create {}: {e}", parent.display()))?;
    }
    let mut line = serde_json::to_string(entry).map_err(|e| format!("failed to serialize ledger entry: {e}"))?;
    line.push('\n');
    let mut f = OpenOptions::new()
        .create(true)
        .append(true)
        .open(ledger_path)
        .map_err(|e| format!("failed to open ledger {}: {e}", ledger_path.display()))?;
    f.write_all(line.as_bytes()).map_err(|e| format!("failed to append ledger {}: {e}", ledger_path.display()))?;
    f.sync_all().map_err(|e| format!("failed to fsync ledger {}: {e}", ledger_path.display()))
}
