//! Backend support helpers for `v4_pipeline`: catalog/cluster loaders, deterministic seed/slug
//! helpers, LocalFileDrop ingestion, and ComfyUI dry-run job ticket emission with hard GPU locks.

use crate::cmd_helpers::default_cluster;
use std::fs;
use std::path::{Path, PathBuf};
use vcue_audio::PrefilterTier;
use vcue_job::{
    prepare_gpu_job_ticket, ClusterDispatcher, ComfyUiPayloadRequest, GpuJobTicket, GpuTicketMode,
    LocalFileDropResolver, ModelCatalog, ModelStage, ResolvedDropFile, WorkloadKind,
    MODELS_V1_FILENAME,
};
use vcue_model::{
    load_json, save_json_atomic, sha256_file, ComputeClusterConfig, FileRef, ProjectHistoryV4,
    ProjectV4, QualityTier,
};
use vcue_splice::SynthTierStyle;

pub(crate) fn resolve_workspace_path(root: &Path, rel_or_abs: &str) -> PathBuf {
    let p = Path::new(rel_or_abs);
    if p.is_absolute() {
        p.to_path_buf()
    } else {
        root.join(p)
    }
}

pub(crate) fn slugify_id(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    for ch in raw.chars() {
        if ch.is_ascii_alphanumeric() {
            out.push(ch.to_ascii_lowercase());
        } else if ch == '_' || ch == '-' || ch == '.' || ch == ' ' {
            if !out.ends_with('_') {
                out.push('_');
            }
        }
    }
    let trimmed = out.trim_matches('_');
    if trimmed.is_empty() {
        "item".to_string()
    } else {
        trimmed.to_string()
    }
}

pub(crate) fn deterministic_seed(tag: &str, tier: QualityTier, salt: u64) -> u64 {
    let mut hash: u64 = 0xcbf29ce484222325;
    for b in tag.as_bytes() {
        hash ^= *b as u64;
        hash = hash.wrapping_mul(0x100000001b3);
    }
    hash ^= tier.rank() as u64;
    hash = hash.wrapping_mul(0x100000001b3);
    hash ^= salt.wrapping_add(1);
    hash = hash.wrapping_mul(0x100000001b3);
    (hash % 899_999).saturating_add(100_000)
}

pub(crate) fn tier_to_synth_style(tier: QualityTier) -> SynthTierStyle {
    match tier {
        QualityTier::Draft => SynthTierStyle::Draft,
        QualityTier::Standard => SynthTierStyle::Standard,
        QualityTier::Highlight => SynthTierStyle::Highlight,
    }
}

pub(crate) fn tier_to_prefilter_tier(tier: QualityTier) -> PrefilterTier {
    match tier {
        QualityTier::Draft => PrefilterTier::Draft,
        QualityTier::Standard => PrefilterTier::Standard,
        QualityTier::Highlight => PrefilterTier::Highlight,
    }
}

/// Returns `(engine_name, overlap_frames)` aligned with `v4_workflow::resolve_engine_overlap`.
pub(crate) fn tier_to_repair_engine(tier: QualityTier) -> (&'static str, u32) {
    match tier {
        QualityTier::Draft => ("default", 16),
        QualityTier::Standard => ("Wan", 17),
        QualityTier::Highlight => ("H3", 22),
    }
}

pub(crate) fn load_or_default_catalog(root: &Path) -> Result<ModelCatalog, String> {
    let path = root.join(MODELS_V1_FILENAME);
    if path.is_file() {
        ModelCatalog::load(&path)
            .map_err(|e| format!("failed to load {}: {e}", path.display()))
    } else {
        Ok(ModelCatalog::default_pre_gpu())
    }
}

pub(crate) fn load_or_default_dispatcher(root: &Path) -> Result<ClusterDispatcher, String> {
    let path = root.join("vcue_cluster.json");
    let cfg = if path.is_file() {
        load_json::<ComputeClusterConfig>(&path)
            .map_err(|e| format!("failed to load {}: {e}", path.display()))?
    } else {
        default_cluster()
    };
    ClusterDispatcher::new(cfg)
        .map_err(|e| format!("invalid cluster configuration: {e}"))
}

pub(crate) fn file_ref_for_rel(root: &Path, rel_path: &str) -> Result<FileRef, String> {
    let abs = root.join(rel_path);
    let sha256 = sha256_file(&abs)
        .map_err(|e| format!("sha256 {}: {e}", abs.display()))?;
    Ok(FileRef {
        path: rel_path.to_string(),
        sha256,
    })
}

pub(crate) fn copy_drop_file_to_workspace(
    root: &Path,
    history: &mut ProjectHistoryV4,
    src_file: &Path,
    dest_rel: &str,
) -> Result<FileRef, String> {
    let src_sha =
        sha256_file(src_file).map_err(|e| format!("sha256 {}: {e}", src_file.display()))?;
    let dest_abs = root.join(dest_rel);
    if let Some(parent) = dest_abs.parent() {
        fs::create_dir_all(parent)
            .map_err(|e| format!("create dir {}: {e}", parent.display()))?;
    }
    if dest_abs.exists() {
        if sha256_file(&dest_abs).ok().as_deref() == Some(src_sha.as_str()) {
            return Ok(FileRef {
                path: dest_rel.to_string(),
                sha256: src_sha,
            });
        }
        let rel_path = Path::new(dest_rel);
        let parent_rel = rel_path
            .parent()
            .map(|p| p.to_string_lossy().replace('\\', "/"))
            .filter(|s| !s.is_empty());
        let stem = rel_path
            .file_stem()
            .and_then(|s| s.to_str())
            .filter(|s| !s.is_empty())
            .unwrap_or("drop");
        let ext = rel_path.extension().and_then(|e| e.to_str()).unwrap_or("");
        let (unique_rel, unique_abs) = loop {
            let seq = history.allocate_asset_seq();
            let fname = if ext.is_empty() {
                format!("{stem}_r{seq:04}")
            } else {
                format!("{stem}_r{seq:04}.{ext}")
            };
            let cand_rel = match &parent_rel {
                Some(dir) => format!("{dir}/{fname}"),
                None => fname,
            };
            let cand_abs = root.join(&cand_rel);
            if !cand_abs.exists() {
                break (cand_rel, cand_abs);
            }
        };
        fs::copy(src_file, &unique_abs).map_err(|e| {
            format!(
                "copy drop file {} -> {}: {e}",
                src_file.display(),
                unique_abs.display()
            )
        })?;
        return Ok(FileRef {
            path: unique_rel,
            sha256: src_sha,
        });
    }
    fs::copy(src_file, &dest_abs).map_err(|e| {
        format!(
            "copy drop file {} -> {}: {e}",
            src_file.display(),
            dest_abs.display()
        )
    })?;
    Ok(FileRef {
        path: dest_rel.to_string(),
        sha256: src_sha,
    })
}

pub(crate) fn resolve_drop_dir(root: &Path, catalog: &ModelCatalog) -> PathBuf {
    resolve_workspace_path(root, &catalog.local_drop_dir)
}

pub(crate) fn find_drop_matches_any_key(
    resolver: &LocalFileDropResolver,
    keys: &[String],
    stage: ModelStage,
    tier: QualityTier,
) -> Result<Vec<ResolvedDropFile>, String> {
    for key in keys {
        let found = resolver
            .find_matches(key, stage, tier)
            .map_err(|e| format!("scan local drop dir for '{key}': {e}"))?;
        if !found.is_empty() {
            return Ok(found);
        }
    }
    Ok(Vec::new())
}

pub fn collect_shot_recipe_inputs(project: &ProjectV4, shot_id: &str) -> Vec<FileRef> {
    collect_shot_recipe_inputs_for_tier(project, shot_id, None)
}

/// Collects deterministic recipe inputs for a shot in strict priority order:
/// 1. `sheet.views.face` (V6 — frontal close-up face reference first)
/// 2. Approved first-frame image (or selected first frame for Draft tier), unless `shot.no_first_frame`
/// 3. Remaining turnaround sheet views (`front`/`left`/`right`/`back`)
/// 4. Shot dialogue line audio WAVs
pub fn collect_shot_recipe_inputs_for_tier(
    project: &ProjectV4,
    shot_id: &str,
    tier_override: Option<QualityTier>,
) -> Vec<FileRef> {
    let mut inputs = Vec::new();
    let Some(shot) = project.shot(shot_id) else {
        return inputs;
    };

    // 1. Character face references FIRST (V6)
    for sheet_id in &shot.sheet_ids {
        if let Some(sheet) = project.sheet(sheet_id) {
            if let Some(ref face) = sheet.views.face {
                inputs.push(face.clone());
            }
        }
    }

    // 2. Approved (or selected if Draft) first-frame image (V2), unless text-only mode
    if !shot.no_first_frame {
        let eff_tier = tier_override.unwrap_or(shot.quality_tier);
        let kf_opt = shot.approved_first_frame().or_else(|| {
            if eff_tier == QualityTier::Draft {
                shot.selected_first_frame()
            } else {
                None
            }
        });
        if let Some(kf) = kf_opt {
            inputs.push(kf.image.clone());
        }
    }

    // 3. Remaining turnaround sheet views (front / left / right / back)
    for sheet_id in &shot.sheet_ids {
        if let Some(sheet) = project.sheet(sheet_id) {
            for (_, view_ref) in sheet.views.iter_turnaround_named() {
                inputs.push(view_ref.clone());
            }
        }
    }

    // 4. Shot dialogue line audio WAVs
    for line_ref in &shot.lines {
        if let Some(line) = project.line(&line_ref.line_id) {
            if let Some(ref audio) = line.audio {
                inputs.push(audio.clone());
            }
        }
    }

    inputs
}

pub(crate) fn collect_shot_negative_prompts(project: &ProjectV4, shot_id: &str) -> Vec<String> {
    let mut neg = Vec::new();
    if let Some(shot) = project.shot(shot_id) {
        for sheet_id in &shot.sheet_ids {
            if let Some(sheet) = project.sheet(sheet_id) {
                for f in &sheet.forbid {
                    let clean = f.replace('\u{00B7}', " ");
                    if !neg.contains(&clean) {
                        neg.push(clean);
                    }
                }
            }
        }
    }
    neg
}

/// Emit an inspectable ComfyUI dry-run job ticket JSON into `jobs/` while strictly enforcing
/// `allow_live_gpu == false` (never contacts ComfyUI or schedules `reserved-llm:gpu7` / `VCUE_RESERVED_GPUS`).
#[allow(clippy::too_many_arguments)]
pub(crate) fn emit_comfyui_dry_run_ticket(
    root: &Path,
    catalog: &ModelCatalog,
    dispatcher: &ClusterDispatcher,
    stage: ModelStage,
    tier: QualityTier,
    req: &ComfyUiPayloadRequest,
    preferred_node: Option<&str>,
    preferred_gpu: Option<u32>,
    ticket_stem: &str,
) -> Result<(String, GpuJobTicket), String> {
    // When a cluster disables General nodes (e.g. local_a6000/gpu1 draining) while allowing
    // VideoSegment slots (e.g. reserved-llm:gpu1), route General image stages onto an allowed
    // VideoSegment slot (still strictly via discover_available_gpus, never reserved-llm:gpu7).
    let mut effective_catalog = catalog.clone();
    if let Some(prof) = effective_catalog.profile_mut(stage, tier) {
        if prof.workload_kind == WorkloadKind::General
            && dispatcher.discover_available_gpus(WorkloadKind::General).is_empty()
            && !dispatcher
                .discover_available_gpus(WorkloadKind::VideoSegment)
                .is_empty()
        {
            prof.workload_kind = WorkloadKind::VideoSegment;
        }
    }

    let ticket = prepare_gpu_job_ticket(
        &effective_catalog,
        dispatcher,
        stage,
        tier,
        req,
        preferred_node,
        preferred_gpu,
        false,
    )
    .map_err(|e| format!("prepare ComfyUI dry-run ticket failed: {e}"))?;

    if !catalog.allow_live_gpu
        && (ticket.live_submission_allowed || ticket.mode != GpuTicketMode::DryRunQueued)
    {
        return Err(
            "safety invariant violation: dry-run ticket unexpectedly marked live while allow_live_gpu=false"
                .to_string(),
        );
    }

    let rel_path = format!("jobs/ticket_{}.json", slugify_id(ticket_stem));
    let abs_path = root.join(&rel_path);
    save_json_atomic(&abs_path, &ticket)
        .map_err(|e| format!("save ComfyUI ticket {}: {e}", abs_path.display()))?;

    Ok((rel_path, ticket))
}

/// Explicitly attempts a live GPU job ticket (`require_live = true`), strictly refusing while
/// `catalog.allow_live_gpu == false` or when targeting `reserved-llm:gpu7` / `VCUE_RESERVED_GPUS`.
#[allow(clippy::too_many_arguments)]
pub fn prepare_live_gpu_ticket_guarded(
    root: &Path,
    stage: ModelStage,
    tier: QualityTier,
    req: &ComfyUiPayloadRequest,
    preferred_node: Option<&str>,
    preferred_gpu: Option<u32>,
) -> Result<GpuJobTicket, String> {
    let catalog = load_or_default_catalog(root)?;
    let dispatcher = load_or_default_dispatcher(root)?;
    prepare_gpu_job_ticket(
        &catalog,
        &dispatcher,
        stage,
        tier,
        req,
        preferred_node,
        preferred_gpu,
        true,
    )
    .map_err(|e| e.to_string())
}

pub(crate) fn allocate_unique_mock_voice_rel(
    root: &Path,
    history: &mut ProjectHistoryV4,
    line_id: &str,
) -> String {
    let slug = slugify_id(line_id);
    loop {
        let seq = history.allocate_asset_seq();
        let rel = format!("audio/mock/{slug}_mock_{seq:04}.wav");
        if !root.join(&rel).exists() {
            return rel;
        }
    }
}

pub(crate) fn allocate_unique_mock_bgm_rel(
    root: &Path,
    history: &mut ProjectHistoryV4,
) -> String {
    loop {
        let seq = history.allocate_asset_seq();
        let rel = format!("audio/mock/bgm_{seq:04}.wav");
        if !root.join(&rel).exists() {
            return rel;
        }
    }
}

pub(crate) fn allocate_unique_mock_sheet_stem(
    root: &Path,
    history: &mut ProjectHistoryV4,
    sheet_id: &str,
) -> String {
    let slug = slugify_id(sheet_id);
    let mock_dir = root.join("sheets/mock");
    loop {
        let seq = history.allocate_asset_seq();
        let stem = format!("{slug}_mock_{seq:04}");
        let any_exists = ["front", "left", "right", "back"]
            .iter()
            .any(|v| mock_dir.join(format!("{stem}_{v}.png")).exists());
        if !any_exists {
            return stem;
        }
    }
}

pub(crate) fn allocate_unique_mock_keyframe_rel(
    root: &Path,
    history: &mut ProjectHistoryV4,
    shot_id: &str,
    tier: QualityTier,
) -> String {
    let slug = slugify_id(shot_id);
    loop {
        let seq = history.allocate_asset_seq();
        let rel = format!("keyframes/mock/{slug}_{}_mock_{seq:04}.png", tier.as_str());
        if !root.join(&rel).exists() {
            return rel;
        }
    }
}

pub(crate) fn allocate_unique_mock_video_take(
    root: &Path,
    project: &ProjectV4,
    history: &mut ProjectHistoryV4,
    shot_id: &str,
    tier: QualityTier,
) -> (String, String) {
    let slug = slugify_id(shot_id);
    loop {
        let seq = history.allocate_take_seq(project);
        let take_id = format!("take_{slug}_{}_mock_{seq:04}", tier.as_str());
        let rel = format!("media/takes/{slug}_{}_mock_{seq:04}.mp4", tier.as_str());
        if project.take(&take_id).is_none() && !root.join(&rel).exists() {
            return (take_id, rel);
        }
    }
}

pub(crate) fn allocate_unique_drop_video_take(
    root: &Path,
    project: &ProjectV4,
    history: &mut ProjectHistoryV4,
    shot_id: &str,
    tier: QualityTier,
) -> (String, String) {
    let slug = slugify_id(shot_id);
    loop {
        let seq = history.allocate_take_seq(project);
        let take_id = format!("take_{slug}_drop_{}_{seq:04}", tier.as_str());
        let rel = format!("media/takes/{take_id}.mp4");
        if project.take(&take_id).is_none() && !root.join(&rel).exists() {
            return (take_id, rel);
        }
    }
}

pub(crate) fn allocate_unique_mock_bridge_rel(
    root: &Path,
    history: &mut ProjectHistoryV4,
    repair_id: &str,
    tier: QualityTier,
) -> String {
    let slug = slugify_id(repair_id);
    loop {
        let seq = history.allocate_asset_seq();
        let rel = format!(
            "media/candidates/mock_bridge_{slug}_{}_mock_{seq:04}.mp4",
            tier.as_str()
        );
        if !root.join(&rel).exists() {
            return rel;
        }
    }
}
