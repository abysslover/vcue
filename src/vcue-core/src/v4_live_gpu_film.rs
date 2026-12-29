//! MiniMax H3 film graph preparation, input file validation, upload deduplication, and
//! `--dry-run` graph compilation for `vcue live-gpu-shot`.

use crate::v4_live_gpu::{LiveGpuRenderMode, SingleLiveGpuJobRequest};
use crate::v4_live_gpu_workflow::{
    collect_all_shot_guard_paths, compute_effective_prompt, prepare_non_film_dry_run_workflow,
    resolve_workflow_template_path, validate_workflow_template_requirement, PreparedLiveWorkflow,
};
use crate::v4_pipeline_backends::{
    collect_shot_recipe_inputs, deterministic_seed, load_or_default_catalog,
    resolve_workspace_path, slugify_id,
};
use crate::v4_workflow::load_v4_workspace;
use crate::voice_silence_warn::{check_live_gpu_voice_silence_warnings, VoiceSilenceWarning};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::AtomicBool;
use vcue_audio::read_wav_header;
use vcue_job::crypto::canonical_json;
use vcue_job::media::probe_media_bytes;
use vcue_job::{
    build_film_graph, is_valid_film_steps, is_valid_h3_frame_count,
    resolve_live_gpu_endpoint_for_node,
    validate_compiled_comfy_graph, validate_downloaded_media, validate_no_forbidden_episode,
    validate_no_reserved_gpu, validate_payload_no_forbidden_episode, ExpectedMediaKind,
    FilmGraphSpec, LiveComfyAdapter, LiveGpuTimeouts, ModelProfile, ModelStage,
    MAX_FILM_REF_IMAGES,
};
use vcue_model::{
    load_json, sha256_bytes, sha256_file, ComputeClusterConfig, FileRef, ProjectV4, QualityTier,
    RoleBoundInput, Shot,
};

/// Explicit file inputs for `LiveGpuRenderMode::FilmGraph` (`comfy.py::film()`).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct LiveGpuFilmInputs {
    pub prompt_file: Option<PathBuf>,
    pub first_frame: Option<PathBuf>,
    pub last_frame: Option<PathBuf>,
    pub ref_images: Vec<PathBuf>,
    pub guide_video: Option<PathBuf>,
    pub voice_audio: Option<PathBuf>,
}

/// Structured output from `--dry-run` on `vcue live-gpu-shot`: all pre-flight checks and full
/// graph compilation complete without uploading any files or opening any network sockets.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct LiveGpuDryRunReport {
    pub shot_id: String,
    pub tier: QualityTier,
    pub node_id: String,
    pub gpu_index: u32,
    pub endpoint: String,
    pub prompt: String,
    pub seed: u64,
    pub width: u32,
    pub height: u32,
    pub steps: u32,
    pub frames: u32,
    pub allow_live_gpu: bool,
    pub workflow_sha: String,
    pub inputs: Vec<FileRef>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub role_inputs: Vec<RoleBoundInput>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub voice_silence_warnings: Vec<VoiceSilenceWarning>,
    pub workflow: Value,
}

/// Incoming request fingerprint computed locally (without uploading) before checking
/// `work/live_gpu_active.json` so resume validates seed, steps, dimensions, frames, and
/// role-bound input sha256s accurately.
pub(crate) struct IncomingResumeFingerprint {
    pub seed: u64,
    pub steps: u32,
    pub width: u32,
    pub height: u32,
    pub frames: u32,
    pub input_sha256s: Vec<String>,
    pub role_inputs: Vec<RoleBoundInput>,
}

pub(crate) fn compute_incoming_resume_fingerprint(
    workspace_dir: &Path,
    project: &ProjectV4,
    shot: &Shot,
    profile: &ModelProfile,
    req: &SingleLiveGpuJobRequest,
    prompt_file_ref: Option<&FileRef>,
    guidance_abs: Option<&Path>,
    template_abs: Option<&Path>,
) -> Result<IncomingResumeFingerprint, String> {
    let seed = req
        .seed
        .unwrap_or_else(|| deterministic_seed(&shot.id, req.tier, 1));
    let steps = req.steps_override.unwrap_or(profile.steps);
    let mut inputs = Vec::new();
    let mut seen: BTreeSet<(String, String)> = BTreeSet::new();
    let mut role_inputs = Vec::new();
    let mut push_entry = |role: Option<String>, fref: &FileRef| {
        if let Some(r) = role {
            role_inputs.push(RoleBoundInput {
                role: r,
                path: fref.path.clone(),
                sha256: fref.sha256.clone(),
            });
        }
        if seen.insert((fref.path.clone(), fref.sha256.clone())) {
            inputs.push(fref.sha256.clone());
        }
    };

    match &req.mode {
        LiveGpuRenderMode::FilmGraph(film) => {
            if let Some(pf) = prompt_file_ref {
                push_entry(None, pf);
            }
            if let Some(ref p) = film.first_frame {
                let abs = resolve_workspace_path(workspace_dir, &p.to_string_lossy());
                let (fref, _, _) = validate_and_hash_image_file(workspace_dir, &abs, "--first")?;
                push_entry(Some("first".to_string()), &fref);
            }
            if let Some(ref p) = film.last_frame {
                let abs = resolve_workspace_path(workspace_dir, &p.to_string_lossy());
                let (fref, _, _) = validate_and_hash_image_file(workspace_dir, &abs, "--last")?;
                push_entry(Some("last".to_string()), &fref);
            }
            for (idx, p) in film.ref_images.iter().enumerate() {
                let abs = resolve_workspace_path(workspace_dir, &p.to_string_lossy());
                let (fref, _, _) =
                    validate_and_hash_image_file(workspace_dir, &abs, &format!("--ref[{idx}]"))?;
                push_entry(Some(format!("ref:{idx}")), &fref);
            }
            if let Some(ref p) = film.guide_video {
                let abs = resolve_workspace_path(workspace_dir, &p.to_string_lossy());
                let fref = validate_and_hash_mp4_file(workspace_dir, &abs, "--guide-video")?;
                push_entry(Some("guide_video".to_string()), &fref);
            }
            if let Some(ref p) = film.voice_audio {
                let abs = resolve_workspace_path(workspace_dir, &p.to_string_lossy());
                let fref = validate_and_hash_wav_file(workspace_dir, &abs, "--voice")?;
                push_entry(Some("voice".to_string()), &fref);
            }
            for fref in collect_shot_recipe_inputs(project, &shot.id) {
                push_entry(None, &fref);
            }
        }
        _ => {
            let g_ref = guidance_abs.and_then(|g_abs| {
                crate::v4_live_gpu_workflow::validate_and_hash_guidance(workspace_dir, g_abs)
                    .ok()
                    .map(|(r, _)| r)
            });
            let (tpl_inputs, tpl_roles) =
                crate::v4_live_gpu_workflow::collect_template_inputs_and_roles(
                    workspace_dir,
                    project,
                    &shot.id,
                    prompt_file_ref,
                    g_ref.as_ref(),
                    template_abs,
                )?;
            inputs = tpl_inputs.into_iter().map(|f| f.sha256).collect();
            role_inputs = tpl_roles;
        }
    }

    Ok(IncomingResumeFingerprint {
        seed,
        steps,
        width: req.width_override.unwrap_or(profile.width),
        height: req.height_override.unwrap_or(profile.height),
        frames: shot.duration_frames,
        input_sha256s: inputs,
        role_inputs,
    })
}

pub(crate) fn stored_rel_or_abs(workspace_dir: &Path, abs_path: &Path) -> String {
    abs_path
        .strip_prefix(workspace_dir)
        .map(|rel| rel.to_string_lossy().replace('\\', "/"))
        .unwrap_or_else(|_| abs_path.to_string_lossy().replace('\\', "/"))
}

/// Reads and validates a UTF-8 prompt file, returning `(trimmed_non_empty_text, FileRef)`.
pub(crate) fn read_and_validate_prompt_file(
    workspace_dir: &Path,
    raw_path: &Path,
) -> Result<(String, FileRef), String> {
    let abs = resolve_workspace_path(workspace_dir, &raw_path.to_string_lossy());
    if !abs.is_file() {
        return Err(format!("prompt file not found: {}", abs.display()));
    }
    let text = fs::read_to_string(&abs)
        .map_err(|e| format!("read prompt file {}: {e}", abs.display()))?;
    let cleaned = text.replace('\u{00B7}', " ");
    let trimmed = cleaned.trim();
    if trimmed.is_empty() {
        return Err(format!("prompt file is empty: {}", abs.display()));
    }
    let sha256 = sha256_file(&abs)
        .map_err(|e| format!("sha256 prompt file {}: {e}", abs.display()))?;
    Ok((
        trimmed.to_string(),
        FileRef {
            path: stored_rel_or_abs(workspace_dir, &abs),
            sha256,
        },
    ))
}

/// Validates an image file (PNG or JPEG) and computes its `FileRef`, extension, and MIME type.
pub(crate) fn validate_and_hash_image_file(
    workspace_dir: &Path,
    abs_path: &Path,
    label: &str,
) -> Result<(FileRef, &'static str, &'static str), String> {
    if !abs_path.is_file() {
        return Err(format!("{label} image file not found: {}", abs_path.display()));
    }
    let bytes = fs::read(abs_path)
        .map_err(|e| format!("read {label} image {}: {e}", abs_path.display()))?;
    if bytes.is_empty() {
        return Err(format!("{label} image file is empty: {}", abs_path.display()));
    }
    let (ext, mime) = if bytes.len() >= 8 && &bytes[0..8] == b"\x89PNG\r\n\x1a\n" {
        validate_downloaded_media(&bytes, ExpectedMediaKind::Png)
            .map_err(|e| format!("invalid PNG for {label} '{}': {e}", abs_path.display()))?;
        ("png", "image/png")
    } else if bytes.len() >= 4 && bytes[0] == 0xFF && bytes[1] == 0xD8 {
        let meta = probe_media_bytes(&bytes)
            .map_err(|e| format!("invalid JPEG for {label} '{}': {e}", abs_path.display()))?;
        if meta.format != "jpeg" {
            return Err(format!(
                "invalid image format for {label} '{}': expected PNG or JPEG",
                abs_path.display()
            ));
        }
        ("jpg", "image/jpeg")
    } else {
        return Err(format!(
            "unsupported image format for {label} '{}': expected PNG or JPEG",
            abs_path.display()
        ));
    };
    let sha256 = sha256_bytes(&bytes);
    Ok((
        FileRef {
            path: stored_rel_or_abs(workspace_dir, abs_path),
            sha256,
        },
        ext,
        mime,
    ))
}

/// Validates a guide video MP4 file and computes its `FileRef`.
pub(crate) fn validate_and_hash_mp4_file(
    workspace_dir: &Path,
    abs_path: &Path,
    label: &str,
) -> Result<FileRef, String> {
    if !abs_path.is_file() {
        return Err(format!("{label} video file not found: {}", abs_path.display()));
    }
    let bytes = fs::read(abs_path)
        .map_err(|e| format!("read {label} video {}: {e}", abs_path.display()))?;
    if bytes.is_empty() {
        return Err(format!("{label} video file is empty: {}", abs_path.display()));
    }
    validate_downloaded_media(&bytes, ExpectedMediaKind::Mp4)
        .map_err(|e| format!("invalid MP4 for {label} '{}': {e}", abs_path.display()))?;
    let sha256 = sha256_bytes(&bytes);
    Ok(FileRef {
        path: stored_rel_or_abs(workspace_dir, abs_path),
        sha256,
    })
}

/// Validates a voice WAV file (container + WAV header) and computes its `FileRef`.
pub(crate) fn validate_and_hash_wav_file(
    workspace_dir: &Path,
    abs_path: &Path,
    label: &str,
) -> Result<FileRef, String> {
    if !abs_path.is_file() {
        return Err(format!("{label} audio file not found: {}", abs_path.display()));
    }
    let bytes = fs::read(abs_path)
        .map_err(|e| format!("read {label} audio {}: {e}", abs_path.display()))?;
    if bytes.is_empty() {
        return Err(format!("{label} audio file is empty: {}", abs_path.display()));
    }
    validate_downloaded_media(&bytes, ExpectedMediaKind::Wav)
        .map_err(|e| format!("invalid WAV for {label} '{}': {e}", abs_path.display()))?;
    let hdr = read_wav_header(abs_path)
        .map_err(|e| format!("invalid WAV header for {label} '{}': {e}", abs_path.display()))?;
    if hdr.sample_rate == 0 || hdr.channels == 0 || hdr.duration_sec() <= 0.0 {
        return Err(format!(
            "invalid WAV for {label} '{}': zero sample rate, channels, or duration",
            abs_path.display()
        ));
    }
    let sha256 = sha256_bytes(&bytes);
    Ok(FileRef {
        path: stored_rel_or_abs(workspace_dir, abs_path),
        sha256,
    })
}

/// Collects all filesystem paths referenced by [`LiveGpuFilmInputs`] for `gen_08` guard checks.
pub(crate) fn collect_film_guard_paths(
    workspace_dir: &Path,
    film: &LiveGpuFilmInputs,
) -> Vec<PathBuf> {
    let mut out = Vec::new();
    let mut push_opt = |opt: &Option<PathBuf>| {
        if let Some(p) = opt {
            out.push(p.clone());
            out.push(resolve_workspace_path(workspace_dir, &p.to_string_lossy()));
        }
    };
    push_opt(&film.prompt_file);
    push_opt(&film.first_frame);
    push_opt(&film.last_frame);
    push_opt(&film.guide_video);
    push_opt(&film.voice_audio);
    for r in &film.ref_images {
        out.push(r.clone());
        out.push(resolve_workspace_path(workspace_dir, &r.to_string_lossy()));
    }
    out
}

/// Resolves the effective prompt text and optional prompt-file `FileRef` for a live GPU request.
pub(crate) fn resolve_request_prompt(
    workspace_dir: &Path,
    shot: &Shot,
    req: &SingleLiveGpuJobRequest,
) -> Result<(String, Option<FileRef>), String> {
    if let Some(ref pf) = req.prompt_file {
        let (text, fref) = read_and_validate_prompt_file(workspace_dir, pf)?;
        return Ok((text, Some(fref)));
    }
    if let LiveGpuRenderMode::FilmGraph(ref film) = req.mode {
        if let Some(ref pf) = film.prompt_file {
            let (text, fref) = read_and_validate_prompt_file(workspace_dir, pf)?;
            return Ok((text, Some(fref)));
        }
    }
    let prompt = compute_effective_prompt(shot, req.prompt_override.as_deref());
    if prompt.trim().is_empty() {
        return Err(format!(
            "live GPU submission refused: prompt for shot '{}' is empty",
            shot.id
        ));
    }
    Ok((prompt, None))
}

fn content_addressed_name(sha256: &str, ext: &str) -> String {
    let short = &sha256[..20.min(sha256.len())];
    format!("mg_{short}.{ext}")
}

struct ValidatedUploadItem {
    abs_path: PathBuf,
    file_ref: FileRef,
    ext: &'static str,
    mime: &'static str,
}

/// Validates ALL film inputs first, optionally uploads each unique media file once via
/// `POST /upload/image`, builds the exact MiniMax H3 ComfyUI graph via [`build_film_graph`],
/// and verifies the compiled graph and `gen_08` safety.
#[allow(clippy::too_many_arguments)]
pub(crate) fn prepare_film_workflow(
    workspace_dir: &Path,
    project: &ProjectV4,
    shot: &Shot,
    profile: &ModelProfile,
    tier: QualityTier,
    prompt: String,
    prompt_file_ref: Option<FileRef>,
    seed_opt: Option<u64>,
    steps_override: Option<u32>,
    width_override: Option<u32>,
    height_override: Option<u32>,
    film: &LiveGpuFilmInputs,
    upload: Option<(&str, &str, LiveGpuTimeouts, &AtomicBool)>,
) -> Result<PreparedLiveWorkflow, String> {
    let effective_steps = steps_override.unwrap_or(profile.steps);
    if !is_valid_film_steps(effective_steps) {
        return Err(format!(
            "film graph refused: steps must be 4, 8, or 20 (got {effective_steps}; pass --steps 4, 8, or 20)"
        ));
    }
    let effective_width = width_override.unwrap_or(profile.width);
    let effective_height = height_override.unwrap_or(profile.height);
    if effective_width == 0 || effective_height == 0 {
        return Err(format!(
            "film graph refused: invalid dimensions {effective_width}x{effective_height}"
        ));
    }
    if effective_steps == 20 {
        if !film.ref_images.is_empty() {
            return Err("film graph refused: 20-step final mode does not support --ref images (FL2VA first[+last]+voice only)".to_string());
        }
        if film.guide_video.is_some() {
            return Err("film graph refused: 20-step final mode does not support --guide-video (FL2VA first[+last]+voice only)".to_string());
        }
        if film.first_frame.is_none() {
            return Err("film graph refused: 20-step final mode requires --first image".to_string());
        }
        if film.voice_audio.is_none() {
            return Err("film graph refused: 20-step final mode requires --voice audio WAV".to_string());
        }
    }
    if prompt.trim().is_empty() {
        return Err("film graph refused: prompt must not be empty".to_string());
    }
    let frames = shot.duration_frames;
    if !is_valid_h3_frame_count(frames) {
        return Err(format!(
            "film graph refused: shot '{}' frame count {} does not satisfy 5 + 17k",
            shot.id, frames
        ));
    }
    if film.ref_images.len() > MAX_FILM_REF_IMAGES {
        return Err(format!(
            "film graph refused: {} --ref images exceeds maximum of {MAX_FILM_REF_IMAGES}",
            film.ref_images.len()
        ));
    }

    // 1. Validate EVERY local input BEFORE uploading a single byte!
    let first_item = if let Some(ref p) = film.first_frame {
        let abs = resolve_workspace_path(workspace_dir, &p.to_string_lossy());
        let (file_ref, ext, mime) = validate_and_hash_image_file(workspace_dir, &abs, "--first")?;
        Some(ValidatedUploadItem {
            abs_path: abs,
            file_ref,
            ext,
            mime,
        })
    } else {
        None
    };

    let last_item = if let Some(ref p) = film.last_frame {
        let abs = resolve_workspace_path(workspace_dir, &p.to_string_lossy());
        let (file_ref, ext, mime) = validate_and_hash_image_file(workspace_dir, &abs, "--last")?;
        Some(ValidatedUploadItem {
            abs_path: abs,
            file_ref,
            ext,
            mime,
        })
    } else {
        None
    };

    let mut ref_items = Vec::with_capacity(film.ref_images.len());
    for (idx, p) in film.ref_images.iter().enumerate() {
        let abs = resolve_workspace_path(workspace_dir, &p.to_string_lossy());
        let label = format!("--ref[{idx}]");
        let (file_ref, ext, mime) = validate_and_hash_image_file(workspace_dir, &abs, &label)?;
        ref_items.push(ValidatedUploadItem {
            abs_path: abs,
            file_ref,
            ext,
            mime,
        });
    }

    let guide_item = if let Some(ref p) = film.guide_video {
        let abs = resolve_workspace_path(workspace_dir, &p.to_string_lossy());
        let file_ref = validate_and_hash_mp4_file(workspace_dir, &abs, "--guide-video")?;
        Some(ValidatedUploadItem {
            abs_path: abs,
            file_ref,
            ext: "mp4",
            mime: "video/mp4",
        })
    } else {
        None
    };

    let voice_item = if let Some(ref p) = film.voice_audio {
        let abs = resolve_workspace_path(workspace_dir, &p.to_string_lossy());
        let file_ref = validate_and_hash_wav_file(workspace_dir, &abs, "--voice")?;
        Some(ValidatedUploadItem {
            abs_path: abs,
            file_ref,
            ext: "wav",
            mime: "audio/wav",
        })
    } else {
        None
    };

    // 2. Upload unique media files (or synthesize content-addressed names for dry-run)
    let mut remote_by_key: BTreeMap<(String, String), String> = BTreeMap::new();
    let mut uploaded_files: Vec<String> = Vec::new();
    let mut resolve_remote = |item: &ValidatedUploadItem| -> Result<String, String> {
        let cache_key = (item.file_ref.sha256.clone(), item.ext.to_string());
        if let Some(existing) = remote_by_key.get(&cache_key) {
            return Ok(existing.clone());
        }
        let target_name = content_addressed_name(&item.file_ref.sha256, item.ext);
        let remote_name = if let Some((ep, approved, timeouts, cancel)) = upload {
            let up = LiveComfyAdapter::upload_image(
                ep,
                approved,
                &item.abs_path,
                &target_name,
                item.mime,
                timeouts,
                cancel,
            )
            .map_err(|e| format!("upload '{}' failed: {e}", item.abs_path.display()))?;
            uploaded_files.push(up.name.clone());
            up.name
        } else {
            target_name
        };
        remote_by_key.insert(cache_key, remote_name.clone());
        Ok(remote_name)
    };

    let first_remote = match first_item.as_ref() {
        Some(it) => Some(resolve_remote(it)?),
        None => None,
    };
    let last_remote = match last_item.as_ref() {
        Some(it) => Some(resolve_remote(it)?),
        None => None,
    };
    let guide_remote = match guide_item.as_ref() {
        Some(it) => Some(resolve_remote(it)?),
        None => None,
    };
    let mut ref_remotes = Vec::with_capacity(ref_items.len());
    for it in &ref_items {
        ref_remotes.push(resolve_remote(it)?);
    }
    let voice_remote = match voice_item.as_ref() {
        Some(it) => Some(resolve_remote(it)?),
        None => None,
    };

    // 3. Build exact MiniMax H3 graph from dims + validated 4|8|20 steps
    let seed = seed_opt.unwrap_or_else(|| deterministic_seed(&shot.id, tier, 1));
    let filename_prefix = format!("vcue_{}_{}", slugify_id(&shot.id), tier.as_str());
    let spec = FilmGraphSpec {
        prompt: prompt.clone(),
        seed,
        width: effective_width,
        height: effective_height,
        frames,
        steps: effective_steps,
        first_image: first_remote,
        last_image: last_remote,
        guide_video: guide_remote,
        ref_images: ref_remotes,
        voice_audio: voice_remote,
        filename_prefix,
    };
    let workflow = build_film_graph(&spec).map_err(|e| e.to_string())?;
    validate_compiled_comfy_graph(&workflow).map_err(|e| e.to_string())?;

    let canon_payload = canonical_json(&workflow);
    validate_payload_no_forbidden_episode(&canon_payload).map_err(|e| e.to_string())?;
    let payload_sha256 = sha256_bytes(canon_payload.as_bytes());

    // 4. Record every input (path + sha256) in recipe.inputs AND role-bound recipe.role_inputs
    let mut inputs = Vec::new();
    let mut role_inputs = Vec::new();
    let mut seen_inputs: BTreeSet<(String, String)> = BTreeSet::new();
    let mut push_input = |fref: FileRef| {
        if seen_inputs.insert((fref.path.clone(), fref.sha256.clone())) {
            inputs.push(fref);
        }
    };
    let mut push_role = |role: String, fref: &FileRef| {
        role_inputs.push(RoleBoundInput {
            role,
            path: fref.path.clone(),
            sha256: fref.sha256.clone(),
        });
    };
    if let Some(pf) = prompt_file_ref {
        push_input(pf);
    }
    if let Some(ref it) = first_item {
        push_role("first".to_string(), &it.file_ref);
        push_input(it.file_ref.clone());
    }
    if let Some(ref it) = last_item {
        push_role("last".to_string(), &it.file_ref);
        push_input(it.file_ref.clone());
    }
    for (idx, it) in ref_items.iter().enumerate() {
        push_role(format!("ref:{idx}"), &it.file_ref);
        push_input(it.file_ref.clone());
    }
    if let Some(ref it) = guide_item {
        push_role("guide_video".to_string(), &it.file_ref);
        push_input(it.file_ref.clone());
    }
    if let Some(ref it) = voice_item {
        push_role("voice".to_string(), &it.file_ref);
        push_input(it.file_ref.clone());
    }
    for fref in collect_shot_recipe_inputs(project, &shot.id) {
        push_input(fref);
    }

    let guidance_used = guide_item
        .map(|it| it.file_ref)
        .or_else(|| first_item.map(|it| it.file_ref));

    Ok(PreparedLiveWorkflow {
        workflow,
        payload_sha256,
        prompt,
        seed,
        inputs,
        role_inputs,
        guidance_used,
        uploaded_files,
    })
}

/// Runs ALL pre-flight guards, input validations, and graph compilation for `live-gpu-shot --dry-run`
/// without uploading files or opening any network socket.
pub fn dry_run_single_live_gpu_job(
    workspace_dir: &Path,
    req: &SingleLiveGpuJobRequest,
) -> Result<LiveGpuDryRunReport, String> {
    let catalog = load_or_default_catalog(workspace_dir)?;
    if !catalog.allow_live_gpu {
        return Err(
            "live GPU submission refused: ModelCatalog.allow_live_gpu is false".to_string(),
        );
    }
    let gpu_key = ComputeClusterConfig::gpu_key(&req.target_node_id, req.target_gpu_index);
    validate_no_reserved_gpu(
        &req.target_node_id,
        req.target_gpu_index,
        &gpu_key,
        req.target_gpu_role,
    )
    .map_err(|e| e.to_string())?;

    let cluster_path = workspace_dir.join("vcue_cluster.json");
    if cluster_path.is_file() {
        let cluster: ComputeClusterConfig = load_json(&cluster_path)
            .map_err(|e| format!("invalid {}: {e}", cluster_path.display()))?;
        cluster.validate_gpu_allowed(&req.target_node_id, req.target_gpu_index)?;
    }

    let effective_endpoint = resolve_live_gpu_endpoint_for_node(
        &req.target_node_id,
        &req.target_endpoint,
        &req.approved_endpoint,
    )
    .map_err(|e| e.to_string())?;

    let (project_ro, _) = load_v4_workspace(workspace_dir)?;
    let shot_ro = project_ro
        .shot(&req.shot_id)
        .ok_or_else(|| format!("unknown shot_id '{}'", req.shot_id))?
        .clone();

    let (prompt_text, prompt_file_ref) = resolve_request_prompt(workspace_dir, &shot_ro, req)?;
    let guidance_abs_opt = match &req.mode {
        LiveGpuRenderMode::GuidedI2vOrV2v { guidance_path } => {
            Some(resolve_workspace_path(workspace_dir, &guidance_path.to_string_lossy()))
        }
        _ => None,
    };
    let template_abs_opt =
        resolve_workflow_template_path(workspace_dir, req.workflow_template_path.as_deref());
    if (req.steps_override.is_some() || req.width_override.is_some() || req.height_override.is_some())
        && !matches!(req.mode, LiveGpuRenderMode::FilmGraph(_))
    {
        return Err(
            "--steps/--width/--height cannot be used with external --workflow-template or non-film mode".to_string(),
        );
    }

    let mut guard_paths = collect_all_shot_guard_paths(
        workspace_dir,
        &project_ro,
        &shot_ro,
        guidance_abs_opt.as_deref(),
        template_abs_opt.as_deref(),
    );
    if let Some(ref pf) = req.prompt_file {
        guard_paths.push(pf.clone());
        guard_paths.push(resolve_workspace_path(workspace_dir, &pf.to_string_lossy()));
    }
    if let LiveGpuRenderMode::FilmGraph(ref film) = req.mode {
        guard_paths.extend(collect_film_guard_paths(workspace_dir, film));
    }
    let path_refs: Vec<&Path> = guard_paths.iter().map(PathBuf::as_path).collect();
    let episode_tag = req.episode_id.as_deref().unwrap_or("");
    let prompt_override_tag = req.prompt_override.as_deref().unwrap_or("");
    validate_no_forbidden_episode(
        &project_ro.chapter.id,
        &project_ro.chapter.title,
        &path_refs,
        &[
            episode_tag,
            req.shot_id.as_str(),
            shot_ro.title.as_str(),
            shot_ro.direction.as_str(),
            prompt_override_tag,
            prompt_text.as_str(),
        ],
    )
    .map_err(|e| e.to_string())?;

    let profile = catalog
        .profile(ModelStage::VideoShot, req.tier)
        .ok_or_else(|| {
            format!(
                "missing VideoShot model profile for tier '{}'",
                req.tier.as_str()
            )
        })?;

    let prepared = match &req.mode {
        LiveGpuRenderMode::FilmGraph(film) => prepare_film_workflow(
            workspace_dir,
            &project_ro,
            &shot_ro,
            profile,
            req.tier,
            prompt_text,
            prompt_file_ref,
            req.seed,
            req.steps_override,
            req.width_override,
            req.height_override,
            film,
            None,
        )?,
        _ => {
            let require_tpl =
                cfg!(not(feature = "test-loopback")) || req.require_external_workflow_template;
            validate_workflow_template_requirement(template_abs_opt.as_deref(), require_tpl)?;
            prepare_non_film_dry_run_workflow(
                workspace_dir,
                &project_ro,
                &shot_ro,
                profile,
                req.tier,
                &prompt_text,
                prompt_file_ref,
                &req.negative_prompt_extra,
                req.seed,
                guidance_abs_opt.as_deref(),
                template_abs_opt.as_deref(),
            )?
        }
    };

    let effective_steps = req.steps_override.unwrap_or(profile.steps);
    let voice_silence_warnings =
        check_live_gpu_voice_silence_warnings(workspace_dir, &shot_ro.id, effective_steps, &req.mode);
    Ok(LiveGpuDryRunReport {
        shot_id: shot_ro.id,
        tier: req.tier,
        node_id: req.target_node_id.clone(),
        gpu_index: req.target_gpu_index,
        endpoint: effective_endpoint,
        prompt: prepared.prompt,
        seed: prepared.seed,
        width: req.width_override.unwrap_or(profile.width),
        height: req.height_override.unwrap_or(profile.height),
        steps: effective_steps,
        frames: shot_ro.duration_frames,
        allow_live_gpu: catalog.allow_live_gpu,
        workflow_sha: prepared.payload_sha256,
        inputs: prepared.inputs,
        role_inputs: prepared.role_inputs,
        voice_silence_warnings,
        workflow: prepared.workflow,
    })
}
