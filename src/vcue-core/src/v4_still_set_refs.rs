//! Canonical `SpatialSet` master 2D reference auto-inheritance and provider resolution
//! helpers for `vcue live-gpu-still`.

use crate::still_image_correction_jobs::normalize_lexical_path;
use crate::v4_live_gpu_film::validate_and_hash_image_file;
use crate::v4_live_gpu_lock::mint_fresh_prompt_id;
use crate::v4_pipeline_backends::resolve_workspace_path;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use std::time::Duration;
use vcue_job::crypto::canonical_json;
use vcue_job::{
    build_still_graph_for_provider, resolve_p_image_dimensions, submit_ideogram46_http,
    validate_compiled_comfy_graph, validate_ideogram46_request,
    validate_payload_no_forbidden_episode, Ideogram46EditRequest, Ideogram46Transport,
    LiveComfyAdapter, LiveGpuTimeouts, ModelCatalog, ModelStage, PImageQuantProfile, RegionBbox,
    StillImageGraphSpec, StillProviderKind,
};
use std::collections::BTreeMap;
use std::sync::atomic::AtomicBool;
use vcue_model::{sha256_bytes, FileRef, ProjectV4, QualityTier, RoleBoundInput};

/// Provenance record describing how `SpatialSet` canonical 2D references were inherited
/// (or suppressed/overridden) for a `live-gpu-still` request.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct SetRefInheritanceReport {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub set_id: Option<String>,
    #[serde(default)]
    pub suppressed: bool,
    #[serde(default)]
    pub inherited_ref_ids: Vec<String>,
    #[serde(default)]
    pub inherited_paths: Vec<String>,
    #[serde(default)]
    pub extra_ref_paths: Vec<String>,
}

/// Output of merging explicit `--image` paths, inherited `SpatialSet` master references,
/// and extra `--ref` paths in deduplicated order.
#[derive(Debug, Clone)]
pub struct ResolvedStillImages {
    pub images: Vec<PathBuf>,
    pub provenance: SetRefInheritanceReport,
}

/// Resolves still-image provider and optional `P-Image-OSS` quant profile from explicit CLI
/// overrides or `vcue_models.json` (`ModelStage::ShotKeyframe` for the shot's tier, defaulting
/// to `QualityTier::Standard`), falling back to `StillProviderKind::QwenEdit`.
pub fn resolve_still_provider(
    catalog: &ModelCatalog,
    project: Option<&ProjectV4>,
    shot_id: Option<&str>,
    explicit_provider: Option<StillProviderKind>,
    explicit_profile: Option<PImageQuantProfile>,
) -> (StillProviderKind, PImageQuantProfile) {
    let tier = project
        .and_then(|p| shot_id.and_then(|sid| p.shot(sid)))
        .map(|s| s.quality_tier)
        .unwrap_or(QualityTier::Standard);
    let (cat_provider, cat_profile) =
        StillProviderKind::resolve_from_catalog(catalog, ModelStage::ShotKeyframe, tier);
    let provider = explicit_provider.unwrap_or(cat_provider);
    let profile = explicit_profile.or(cat_profile).unwrap_or_default();
    (provider, profile)
}

/// Resolves canonical `SpatialSet` 2D reference images for `shot_id` (via `shot.blocking.set_id`)
/// and merges them cleanly with explicit `--image` and `--ref` paths without duplicates.
///
/// Ordering:
/// 1. Explicit `--image` paths (primary edited image(s) first so `image_1` stays the edit target)
/// 2. Inherited canonical `SpatialSet.reference_images` (unless `--no-set-ref`)
/// 3. Additional explicit `--ref` paths
pub fn resolve_shot_still_images(
    workspace_dir: &Path,
    project: Option<&ProjectV4>,
    shot_id: Option<&str>,
    explicit_images: &[PathBuf],
    extra_refs: &[PathBuf],
    no_set_ref: bool,
    selected_set_ref_ids: &[String],
) -> Result<ResolvedStillImages, String> {
    let mut provenance = SetRefInheritanceReport {
        suppressed: no_set_ref,
        ..Default::default()
    };

    let mut seen: BTreeSet<PathBuf> = BTreeSet::new();
    let mut merged: Vec<PathBuf> = Vec::new();
    let mut push_unique = |p: PathBuf| -> bool {
        let abs = resolve_workspace_path(workspace_dir, &p.to_string_lossy());
        let key = normalize_lexical_path(&abs);
        if seen.insert(key) {
            merged.push(p);
            true
        } else {
            false
        }
    };

    for img in explicit_images {
        push_unique(img.clone());
    }

    if let (Some(proj), Some(sid)) = (project, shot_id) {
        if let Some(shot) = proj.shot(sid) {
            if let Some(ref set_id) = shot.blocking.as_ref().and_then(|b| b.set_id.clone()) {
                provenance.set_id = Some(set_id.clone());
                if !no_set_ref {
                    let set = proj.set(set_id).ok_or_else(|| {
                        format!(
                            "shot '{sid}' references unknown SpatialSet '{set_id}'"
                        )
                    })?;
                    let chosen = if selected_set_ref_ids.is_empty() {
                        set.reference_images.iter().collect::<Vec<_>>()
                    } else {
                        let available: Vec<&str> = set
                            .reference_images
                            .iter()
                            .map(|r| r.id.as_str())
                            .collect();
                        let mut picks = Vec::with_capacity(selected_set_ref_ids.len());
                        for wanted in selected_set_ref_ids {
                            let found = set
                                .reference_images
                                .iter()
                                .find(|r| r.id == wanted.as_str())
                                .ok_or_else(|| {
                                    format!(
                                        "unknown --set-ref '{wanted}' in SpatialSet '{set_id}' (available: {})",
                                        if available.is_empty() {
                                            "<none>".to_string()
                                        } else {
                                            available.join(", ")
                                        }
                                    )
                                })?;
                            picks.push(found);
                        }
                        picks
                    };

                    for r in chosen {
                        let abs = resolve_workspace_path(workspace_dir, &r.path);
                        if !abs.is_file() {
                            return Err(format!(
                                "inherited SpatialSet '{set_id}' reference '{}' file not found on disk: {}",
                                r.id,
                                abs.display()
                            ));
                        }
                        if push_unique(PathBuf::from(&r.path)) {
                            provenance.inherited_ref_ids.push(r.id.clone());
                            provenance.inherited_paths.push(r.path.clone());
                        }
                    }
                } else if !selected_set_ref_ids.is_empty() {
                    return Err(
                        "cannot combine --no-set-ref with --set-ref".to_string(),
                    );
                }
            } else if !selected_set_ref_ids.is_empty() {
                return Err(format!(
                    "shot '{sid}' is not linked to any SpatialSet (blocking.set_id is empty); cannot use --set-ref"
                ));
            }
        }
    } else if !selected_set_ref_ids.is_empty() {
        return Err("--set-ref requires --shot <shot_id>".to_string());
    }

    for extra in extra_refs {
        if push_unique(extra.clone()) {
            provenance
                .extra_ref_paths
                .push(extra.to_string_lossy().replace('\\', "/"));
        }
    }

    Ok(ResolvedStillImages {
        images: merged,
        provenance,
    })
}

/// Checks whether a shot's `SpatialSet` linkage exists and parses comma-separated `--set-ref`
/// IDs cleanly (also accepting arrays from `dispatch(...)`).
pub fn split_set_ref_ids(raw_values: Vec<String>) -> Vec<String> {
    let mut out = Vec::new();
    for v in raw_values {
        for part in v.split(',') {
            let trimmed = part.trim();
            if !trimmed.is_empty() {
                out.push(trimmed.to_string());
            }
        }
    }
    out
}

pub use crate::v4_objects::{resolve_shot_object_refs, ObjectRefInheritanceReport};

/// Resolves canonical `SpatialSet` and linked `ObjectAsset` reference images for `shot_id`
/// and merges them in deduplicated order after explicit `--image` paths and before `--ref` paths.
#[allow(clippy::too_many_arguments)]
pub fn resolve_shot_still_images_with_objects(
    workspace_dir: &Path,
    project: Option<&ProjectV4>,
    shot_id: Option<&str>,
    explicit_images: &[PathBuf],
    extra_refs: &[PathBuf],
    no_set_ref: bool,
    selected_set_ref_ids: &[String],
    no_object_ref: bool,
) -> Result<(ResolvedStillImages, ObjectRefInheritanceReport), String> {
    let (obj_paths, obj_report) =
        resolve_shot_object_refs(workspace_dir, project, shot_id, no_object_ref)?;
    let mut combined_refs = Vec::with_capacity(obj_paths.len() + extra_refs.len());
    combined_refs.extend(obj_paths);
    combined_refs.extend_from_slice(extra_refs);
    let resolved = resolve_shot_still_images(
        workspace_dir,
        project,
        shot_id,
        explicit_images,
        &combined_refs,
        no_set_ref,
        selected_set_ref_ids,
    )?;
    Ok((resolved, obj_report))
}

/// Optional helper returning a concise provenance summary line for CLI output.
pub fn format_set_ref_summary(prov: &SetRefInheritanceReport) -> String {
    match (&prov.set_id, prov.suppressed) {
        (Some(sid), true) => format!("set={sid} (suppressed)"),
        (Some(sid), false) if !prov.inherited_ref_ids.is_empty() => {
            format!("set={sid} refs=[{}]", prov.inherited_ref_ids.join(","))
        }
        (Some(sid), false) => format!("set={sid} refs=[]"),
        (None, _) => "set=none".to_string(),
    }
}

/// Optional helper returning a concise object-ref inheritance summary for CLI output.
pub fn format_object_ref_summary(prov: &ObjectRefInheritanceReport) -> String {
    if prov.suppressed {
        "objects=suppressed".to_string()
    } else if prov.inherited_object_ids.is_empty() {
        "objects=none".to_string()
    } else {
        format!("objects=[{}]", prov.inherited_object_ids.join(","))
    }
}

/// Resolves effective `(width, height)` for the selected still-image provider.
/// For `PImageOss`, omitted explicit `--width`/`--height` uses `--mp` (`8` -> `3840x2176`, `4` -> `2720x1536`).
pub fn resolve_effective_still_dims(
    provider: StillProviderKind,
    mp: Option<u32>,
    explicit_dims: bool,
    width: u32,
    height: u32,
) -> Result<(u32, u32), String> {
    if provider == StillProviderKind::PImageOss {
        if explicit_dims {
            resolve_p_image_dimensions(None, Some(width), Some(height))
                .map_err(|e| e.to_string())
        } else {
            resolve_p_image_dimensions(mp, None, None).map_err(|e| e.to_string())
        }
    } else {
        if mp.is_some() && !explicit_dims {
            return Err(format!(
                "--mp is only supported for provider 'p-image-oss' (got '{}')",
                provider.as_str()
            ));
        }
        Ok((width, height))
    }
}

/// Parses `--bbox x,y,width,height` into a [`RegionBbox`].
pub fn parse_bbox_csv(raw: &str) -> Result<RegionBbox, String> {
    let parts: Vec<&str> = raw.split(',').map(str::trim).collect();
    if parts.len() != 4 {
        return Err(format!(
            "invalid --bbox '{raw}': expected 'x,y,width,height'"
        ));
    }
    let vals: Result<Vec<u32>, _> = parts.iter().map(|s| s.parse::<u32>()).collect();
    let v = vals.map_err(|_| format!("invalid integer in --bbox '{raw}'"))?;
    if v[2] == 0 || v[3] == 0 {
        return Err(format!(
            "invalid --bbox '{raw}': width and height must be > 0"
        ));
    }
    Ok(RegionBbox {
        x: v[0],
        y: v[1],
        width: v[2],
        height: v[3],
    })
}

/// Builds and validates an [`Ideogram46EditRequest`] from resolved workspace image paths.
#[allow(clippy::too_many_arguments)]
pub fn build_ideogram46_request(
    workspace_dir: &Path,
    resolved_images: &[PathBuf],
    prompt: &str,
    mask_image: Option<&Path>,
    region_bbox: Option<RegionBbox>,
    seed: u64,
    output_path: Option<&Path>,
    endpoint: &str,
) -> Result<Ideogram46EditRequest, String> {
    let Some(first) = resolved_images.first() else {
        return Err(
            "ideogram-4.6 requires at least 1 base image (via --image or inherited SpatialSet ref)"
                .to_string(),
        );
    };
    let base_abs = resolve_workspace_path(workspace_dir, &first.to_string_lossy());
    let refs: Vec<PathBuf> = resolved_images
        .iter()
        .skip(1)
        .map(|p| resolve_workspace_path(workspace_dir, &p.to_string_lossy()))
        .collect();
    let mask_abs = mask_image.map(|m| resolve_workspace_path(workspace_dir, &m.to_string_lossy()));
    let req = Ideogram46EditRequest {
        base_image: base_abs,
        mask_image: mask_abs,
        reference_images: refs,
        prompt: prompt.to_string(),
        region_bbox,
        seed,
        output_path: output_path.map(Path::to_path_buf),
        endpoint: Some(endpoint.to_string()),
        transport: Some(Ideogram46Transport::Http {
            endpoint: endpoint.to_string(),
        }),
    };
    validate_ideogram46_request(&req).map_err(|e| e.to_string())?;
    Ok(req)
}

/// Prepared `ideogram-4.6` dry-run payload (`(workflow_value, workflow_sha, inputs, req)`).
#[allow(clippy::too_many_arguments)]
pub fn prepare_ideogram46_dry_run(
    ws_abs: &Path,
    images: &[PathBuf],
    prompt: &str,
    prompt_file_ref: Option<&FileRef>,
    mask_image: Option<&Path>,
    region_bbox: Option<RegionBbox>,
    seed: u64,
    out_abs: Option<&Path>,
    endpoint: &str,
) -> Result<(Value, String, Vec<FileRef>, Ideogram46EditRequest), String> {
    let ideo = build_ideogram46_request(
        ws_abs,
        images,
        prompt,
        mask_image,
        region_bbox,
        seed,
        out_abs,
        endpoint,
    )?;
    let workflow = serde_json::to_value(&ideo).map_err(|e| e.to_string())?;
    let canon = canonical_json(&workflow);
    validate_payload_no_forbidden_episode(&canon).map_err(|e| e.to_string())?;
    let mut inputs = Vec::new();
    if let Some(pf) = prompt_file_ref {
        inputs.push(pf.clone());
    }
    for (idx, p) in images.iter().enumerate() {
        let abs = resolve_workspace_path(ws_abs, &p.to_string_lossy());
        let (fref, _, _) =
            validate_and_hash_image_file(ws_abs, &abs, &format!("--image[{idx}]"))?;
        inputs.push(fref);
    }
    Ok((workflow, sha256_bytes(canon.as_bytes()), inputs, ideo))
}

/// Submits an `ideogram-4.6` request to its local HTTP endpoint and returns job metadata + PNG bytes.
#[allow(clippy::too_many_arguments)]
pub fn submit_ideogram46_still(
    ws_abs: &Path,
    shot_label: &str,
    images: &[PathBuf],
    prompt: &str,
    prompt_file_ref: Option<&FileRef>,
    incoming_roles: &[RoleBoundInput],
    mask_image: Option<&Path>,
    region_bbox: Option<RegionBbox>,
    seed: u64,
    out_abs: Option<&Path>,
    endpoint: &str,
    timeout: Duration,
) -> Result<(String, String, Vec<FileRef>, Vec<u8>), String> {
    let ideo = build_ideogram46_request(
        ws_abs,
        images,
        prompt,
        mask_image,
        region_bbox,
        seed,
        out_abs,
        endpoint,
    )?;
    let workflow = serde_json::to_value(&ideo).map_err(|e| e.to_string())?;
    let canon = canonical_json(&workflow);
    validate_payload_no_forbidden_episode(&canon).map_err(|e| e.to_string())?;
    let wf_sha = sha256_bytes(canon.as_bytes());
    let pid = mint_fresh_prompt_id("vcue_ideogram46", &format!("{shot_label}:{wf_sha}"));
    let bytes = submit_ideogram46_http(endpoint, &ideo, timeout).map_err(|e| e.to_string())?;
    let mut inputs = Vec::new();
    if let Some(pf) = prompt_file_ref {
        inputs.push(pf.clone());
    }
    for r in incoming_roles {
        inputs.push(FileRef {
            path: r.path.clone(),
            sha256: r.sha256.clone(),
        });
    }
    Ok((pid, wf_sha, inputs, bytes))
}

/// Prepared ComfyUI still-image graph and provenance inputs.
pub struct PreparedStillPayload {
    pub workflow: Value,
    pub workflow_sha: String,
    pub prompt: String,
    pub inputs: Vec<FileRef>,
    pub role_inputs: Vec<RoleBoundInput>,
    pub uploaded_files: Vec<String>,
}

/// Validates/hashes images, optionally uploads them to ComfyUI, and compiles the provider graph.
#[allow(clippy::too_many_arguments)]
pub fn prepare_still_comfy_payload(
    workspace_dir: &Path,
    shot_id: Option<&str>,
    provider: StillProviderKind,
    quant_profile: PImageQuantProfile,
    upsample: bool,
    width: u32,
    height: u32,
    seed: u64,
    prompt: &str,
    prompt_file_ref: Option<&FileRef>,
    images: &[PathBuf],
    upload: Option<(&str, &str, LiveGpuTimeouts, &AtomicBool)>,
) -> Result<PreparedStillPayload, String> {
    let mut validated = Vec::with_capacity(images.len());
    for (idx, p) in images.iter().enumerate() {
        let abs = resolve_workspace_path(workspace_dir, &p.to_string_lossy());
        let (fref, ext, mime) =
            validate_and_hash_image_file(workspace_dir, &abs, &format!("--image[{idx}]"))?;
        validated.push((abs, fref, ext, mime));
    }

    let mut remote_by_key: BTreeMap<(String, String), String> = BTreeMap::new();
    let mut uploaded_files = Vec::new();
    let mut remote_names = Vec::with_capacity(validated.len());
    for (abs, fref, ext, mime) in &validated {
        let cache_key = (fref.sha256.clone(), (*ext).to_string());
        if let Some(existing) = remote_by_key.get(&cache_key) {
            remote_names.push(existing.clone());
            continue;
        }
        let target_name = format!("mg_{}.{ext}", &fref.sha256[..20.min(fref.sha256.len())]);
        let name = if let Some((ep, approved, timeouts, cancel)) = upload {
            let up = LiveComfyAdapter::upload_image(
                ep,
                approved,
                abs,
                &target_name,
                mime,
                timeouts,
                cancel,
            )
            .map_err(|e| format!("upload still image '{}' failed: {e}", abs.display()))?;
            uploaded_files.push(up.name.clone());
            up.name
        } else {
            target_name
        };
        remote_by_key.insert(cache_key, name.clone());
        remote_names.push(name);
    }

    let prefix = match shot_id {
        Some(sid) => format!("vcue_still_{}", crate::v4_pipeline_backends::slugify_id(sid)),
        None => "mg_still".to_string(),
    };
    let spec = StillImageGraphSpec {
        prompt: prompt.to_string(),
        images: remote_names,
        seed,
        width,
        height,
        filename_prefix: prefix,
    };
    let workflow = build_still_graph_for_provider(provider, &spec, quant_profile, upsample)
        .map_err(|e| e.to_string())?;
    validate_compiled_comfy_graph(&workflow).map_err(|e| e.to_string())?;
    let canon = canonical_json(&workflow);
    validate_payload_no_forbidden_episode(&canon).map_err(|e| e.to_string())?;
    let workflow_sha = sha256_bytes(canon.as_bytes());

    let mut inputs = Vec::new();
    let mut role_inputs = Vec::new();
    if let Some(pf) = prompt_file_ref {
        inputs.push(pf.clone());
    }
    for (idx, (_, fref, _, _)) in validated.into_iter().enumerate() {
        role_inputs.push(RoleBoundInput {
            role: format!("image:{}", idx + 1),
            path: fref.path.clone(),
            sha256: fref.sha256.clone(),
        });
        inputs.push(fref);
    }

    Ok(PreparedStillPayload {
        workflow,
        workflow_sha,
        prompt: prompt.to_string(),
        inputs,
        role_inputs,
        uploaded_files,
    })
}
