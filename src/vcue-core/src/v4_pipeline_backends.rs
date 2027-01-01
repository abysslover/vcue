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

/// Executes `run-stage tts` using a pluggable [`vcue_job::TtsProviderKind`] (`supertonic-3`,
/// `mock`, or `drop`), optional voice profile override, built-in FFmpeg FX chain (such as
/// `god_cathedral_v1`), and optional HTTP endpoint override (falling back to `vcue_models.json`).
#[allow(clippy::too_many_arguments)]
pub(crate) fn run_stage_tts_with_provider(
    root: &Path,
    shot_filter: Option<&str>,
    tier_override: Option<QualityTier>,
    max_items: Option<usize>,
    provider_override: Option<&str>,
    voice_profile_override: Option<&str>,
    fx_override: Option<&str>,
    endpoint_override: Option<&str>,
    dry_run: bool,
) -> Result<(serde_json::Value, String), String> {
    use serde_json::json;
    use std::collections::BTreeSet;
    use std::time::Duration;
    use vcue_job::{execute_tts_synth, TtsProviderKind, TtsSynthRequest, VoiceFxPreset, DEFAULT_TTS_TIMEOUT_SECS};
    use vcue_model::sha256_bytes;
    use vcue_splice::find_ffmpeg_bin;
    use crate::v4_workflow::load_v4_workspace;
    use crate::v4_workspace_merge::{load_v4_workspace_for_merge, save_v4_workspace_pair_merging_disk};

    let catalog = load_or_default_catalog(root)?;
    let entry_opt = if let Some(raw_p) = provider_override {
        catalog.tts_provider(raw_p)
    } else {
        catalog.default_tts_provider()
    };
    let provider = if let Some(raw_p) = provider_override {
        TtsProviderKind::parse(raw_p).map_err(|e| e.to_string())?
    } else if let Some(ent) = entry_opt {
        TtsProviderKind::parse(&ent.id).map_err(|e| e.to_string())?
    } else {
        TtsProviderKind::Mock
    };

    let fx_raw = fx_override
        .or_else(|| entry_opt.map(|e| e.fx_chain.as_str()))
        .unwrap_or("none");
    let fx_preset = VoiceFxPreset::parse(fx_raw).map_err(|e| e.to_string())?;
    let voice_profile_default = voice_profile_override
        .or_else(|| entry_opt.map(|e| e.voice_profile.as_str()))
        .unwrap_or("default");
    let endpoint_opt = endpoint_override
        .map(str::to_string)
        .or_else(|| entry_opt.and_then(|e| e.endpoint.clone()));
    let sample_rate = entry_opt.map(|e| e.sample_rate).unwrap_or(48_000);

    if dry_run && !root.join(vcue_model::PROJECT_V4_FILENAME).is_file() {
        let req = TtsSynthRequest {
            text: "dry-run sample line".to_string(),
            speaker: "narrator".to_string(),
            voice_profile: voice_profile_default.to_string(),
            fx_preset: fx_preset.clone(),
            speed: 1.0,
            seed: 42,
            sample_rate,
            output_wav: root.join("audio/tts_dry_run.wav"),
        };
        let res = execute_tts_synth(
            provider,
            endpoint_opt.as_deref(),
            &req,
            None,
            true,
            Duration::from_secs(DEFAULT_TTS_TIMEOUT_SECS),
        )
        .map_err(|e| e.to_string())?;
        let data = json!({
            "status": "dry_run",
            "stage": "tts_voice",
            "provider": provider.as_str(),
            "voice_profile": voice_profile_default,
            "fx_preset": fx_preset.as_str(),
            "endpoint": res.plan.endpoint,
            "plans": [res.plan],
        });
        let human = format!(
            "run-stage tts (dry-run): provider={} voice_profile={} fx={} endpoint={}",
            provider.as_str(),
            voice_profile_default,
            fx_preset.as_str(),
            res.plan.endpoint.as_deref().unwrap_or("<none>")
        );
        return Ok((data, human));
    }

    let (project_ro, _) = load_v4_workspace(root)?;
    let mut line_ids = Vec::new();
    let mut seen = BTreeSet::new();
    if let Some(sid) = shot_filter {
        let shot = project_ro
            .shot(sid)
            .ok_or_else(|| format!("unknown shot_id '{sid}'"))?;
        for lr in &shot.lines {
            if project_ro.line(&lr.line_id).is_some_and(|l| l.needs_voice_audio())
                && seen.insert(lr.line_id.clone())
            {
                line_ids.push(lr.line_id.clone());
            }
        }
    } else {
        for line in &project_ro.lines {
            if line.needs_voice_audio() && seen.insert(line.id.clone()) {
                line_ids.push(line.id.clone());
            }
        }
    }
    if let Some(limit) = max_items {
        line_ids.truncate(limit);
    }

    if dry_run {
        let mut plans = Vec::new();
        for line_id in &line_ids {
            let Some(line) = project_ro.line(line_id) else { continue; };
            let text = line
                .tts_text
                .as_deref()
                .filter(|_| !line.is_audio_stale_for_text())
                .unwrap_or(&line.text)
                .to_string();
            let tier = tier_override.unwrap_or(QualityTier::Standard);
            let rel = format!("audio/tts/{}_{}.wav", slugify_id(&line.id), slugify_id(provider.as_str()));
            let req = TtsSynthRequest {
                text,
                speaker: line.speaker.clone(),
                voice_profile: voice_profile_override
                    .unwrap_or_else(|| {
                        if voice_profile_default != "default" {
                            voice_profile_default
                        } else if !line.voice_id.is_empty() {
                            line.voice_id.as_str()
                        } else {
                            "default"
                        }
                    })
                    .to_string(),
                fx_preset: fx_preset.clone(),
                speed: 1.0,
                seed: deterministic_seed(&line.id, tier, 0),
                sample_rate,
                output_wav: root.join(&rel),
            };
            let res = execute_tts_synth(
                provider,
                endpoint_opt.as_deref(),
                &req,
                None,
                true,
                Duration::from_secs(DEFAULT_TTS_TIMEOUT_SECS),
            )
            .map_err(|e| e.to_string())?;
            plans.push(res.plan);
        }
        let data = json!({
            "status": "dry_run",
            "stage": "tts_voice",
            "provider": provider.as_str(),
            "voice_profile": voice_profile_default,
            "fx_preset": fx_preset.as_str(),
            "endpoint": endpoint_opt,
            "plan_count": plans.len(),
            "plans": plans,
        });
        let human = format!(
            "run-stage tts (dry-run): provider={} voice_profile={} fx={} plans={}",
            provider.as_str(),
            voice_profile_default,
            fx_preset.as_str(),
            plans.len()
        );
        return Ok((data, human));
    }

    let ffmpeg_bin = find_ffmpeg_bin().ok();
    let (mut project, mut history, base_project, base_sha) = load_v4_workspace_for_merge(root)?;
    let pre_snapshot = project.clone();
    let mut results = Vec::new();
    let mut mutated = false;

    for line_id in &line_ids {
        let Some(line_clone) = project.line(line_id).cloned() else { continue; };
        let tier = tier_override.unwrap_or(QualityTier::Standard);
        let text = line_clone
            .tts_text
            .as_deref()
            .filter(|_| !line_clone.is_audio_stale_for_text())
            .unwrap_or(&line_clone.text)
            .to_string();
        let slug = slugify_id(&line_clone.id);
        let pslug = slugify_id(provider.as_str());
        let rel = loop {
            let seq = history.allocate_asset_seq();
            let cand = format!("audio/tts/{slug}_{pslug}_{seq:04}.wav");
            if !root.join(&cand).exists() {
                break cand;
            }
        };
        let abs = root.join(&rel);
        let vp = voice_profile_override
            .unwrap_or_else(|| {
                if voice_profile_default != "default" {
                    voice_profile_default
                } else if !line_clone.voice_id.is_empty() {
                    line_clone.voice_id.as_str()
                } else {
                    "default"
                }
            })
            .to_string();
        let req = TtsSynthRequest {
            text,
            speaker: line_clone.speaker.clone(),
            voice_profile: vp,
            fx_preset: fx_preset.clone(),
            speed: 1.0,
            seed: deterministic_seed(&line_clone.id, tier, 0),
            sample_rate,
            output_wav: abs.clone(),
        };
        let res = execute_tts_synth(
            provider,
            endpoint_opt.as_deref(),
            &req,
            ffmpeg_bin.as_deref(),
            false,
            Duration::from_secs(DEFAULT_TTS_TIMEOUT_SECS),
        )
        .map_err(|e| e.to_string())?;
        let sidecar_rel = format!("{rel}.tts.json");
        save_json_atomic(&root.join(&sidecar_rel), &res)
            .map_err(|e| format!("save TTS provenance {sidecar_rel}: {e}"))?;
        let fref = file_ref_for_rel(root, &rel)?;
        if let Some(line_mut) = project.line_mut(&line_clone.id) {
            if line_mut.is_audio_stale_for_text() {
                line_mut.tts_text = None;
            }
            line_mut.audio = Some(fref);
            line_mut.audio_text_sha256 = Some(sha256_bytes(line_mut.text.as_bytes()));
            mutated = true;
        }
        results.push(json!({
            "line_id": line_clone.id,
            "audio_path": rel,
            "provenance_path": sidecar_rel,
            "provider": res.plan.provider.as_str(),
            "voice_profile": res.plan.voice_profile,
            "fx_preset": res.plan.fx_preset,
            "fx_applied": res.fx_applied,
            "raw_sha256": res.raw_sha256,
            "output_sha256": res.output_sha256,
            "bytes_written": res.bytes_written,
        }));
    }

    if mutated {
        history.push_undo(format!("TTS 합성 ({})", provider.as_str()), pre_snapshot);
        save_v4_workspace_pair_merging_disk(root, Some(&base_project), base_sha.as_deref(), &mut project, &mut history)?;
    }

    let data = json!({
        "status": "ok",
        "stage": "tts_voice",
        "provider": provider.as_str(),
        "voice_profile": voice_profile_default,
        "fx_preset": fx_preset.as_str(),
        "executed_count": results.len(),
        "results": results,
    });
    let human = format!(
        "run-stage tts ({}): executed={} voice_profile={} fx={}",
        provider.as_str(),
        results.len(),
        voice_profile_default,
        fx_preset.as_str()
    );
    Ok((data, human))
}
