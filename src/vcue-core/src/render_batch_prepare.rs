//! Job preparation, per-job safety validation, graph building, media upload, and atomic output
//! persistence + `ProjectV4` merge registration for [`crate::render_batch_queue`].

use crate::render_batch_queue::RenderBatchQueueConfig;
use crate::still_image_correction::{normalize_lexical_path, validate_safe_user_output_path};
use crate::v4_live_gpu_film::{
    validate_and_hash_image_file, validate_and_hash_mp4_file, validate_and_hash_wav_file,
};
use crate::v4_live_gpu_lock::{canonical_node_gpu_stem, node_gpu_lock_path};
use crate::v4_pipeline_backends::{load_or_default_catalog, resolve_workspace_path};
use crate::v4_workflow::load_v4_workspace;
use serde_json::Value;
use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::AtomicBool;
use vcue_job::crypto::canonical_json;
use vcue_job::{
    build_film_graph, build_still_image_graph, canonical_gpu_machine_name, is_valid_film_steps,
    is_valid_h3_frame_count, resolve_live_gpu_endpoint_for_node, resolve_node_gpu_transport,
    validate_compiled_comfy_graph, validate_no_forbidden_episode, validate_no_reserved_gpu,
    validate_payload_no_forbidden_episode, ExpectedMediaKind, FilmGraphSpec, LiveComfyAdapter,
    LiveGpuTimeouts, RenderBatchJob, StillImageGraphSpec, TransportPlan, DEFAULT_STILL_HEIGHT,
    DEFAULT_STILL_WIDTH, MAX_FILM_REF_IMAGES,
};
use vcue_model::{
    is_blocked_local_18191_url, load_max_batch_jobs_from_policy, sha256_bytes,
    ClusterTransportConfig, ComputeClusterConfig, FileRef, RoleBoundInput,
};

pub(crate) struct PreparedBatchJob {
    pub expected_media: ExpectedMediaKind,
    pub workflow: Value,
    pub workflow_sha: String,
    pub prompt: String,
    pub seed: u64,
    pub steps: Option<u32>,
    pub inputs: Vec<FileRef>,
    pub role_inputs: Vec<RoleBoundInput>,
}

/// Loads one or more `jobs/*.json` files into a flat list of [`RenderBatchJob`]s.
pub fn load_render_batch_job_files(
    base_dir: &Path,
    files: &[PathBuf],
) -> Result<Vec<RenderBatchJob>, String> {
    if files.is_empty() {
        return Err("at least one --jobs <file.json> is required".to_string());
    }
    let mut all = Vec::new();
    for f in files {
        let abs = resolve_workspace_path(base_dir, &f.to_string_lossy());
        let raw = fs::read_to_string(&abs)
            .map_err(|e| format!("read jobs file {}: {e}", abs.display()))?;
        let items: Vec<RenderBatchJob> = serde_json::from_str(&raw)
            .map_err(|e| format!("parse jobs file {}: {e}", abs.display()))?;
        all.extend(items);
    }
    Ok(all)
}

pub(crate) struct ResolvedBatchGpuTarget {
    pub endpoint: String,
    pub transport_plan: Option<TransportPlan>,
    pub cluster_path: Option<String>,
}

fn is_local_node_id(node_id: &str) -> bool {
    let lower = node_id.trim().to_ascii_lowercase();
    lower == "local" || lower == "local_a6000"
}

pub(crate) fn resolve_batch_gpu_target(
    workspace_dir: &Path,
    cfg: &RenderBatchQueueConfig,
    allow_remote_plan_only_dry_run: bool,
) -> Result<ResolvedBatchGpuTarget, String> {
    let m_canon = canonical_gpu_machine_name(&cfg.machine_name);
    let n_canon = canonical_gpu_machine_name(&cfg.target_node_id);
    let ng_stem = canonical_node_gpu_stem(&cfg.target_node_id, cfg.target_gpu_index);
    if m_canon != n_canon && m_canon != ng_stem {
        return Err(format!(
            "render-batch-queue refused: machine '{}' (lock '{}') does not match target node '{}' (lock '{}')",
            cfg.machine_name, m_canon, cfg.target_node_id, n_canon
        ));
    }
    let catalog = load_or_default_catalog(workspace_dir)?;
    if !catalog.allow_live_gpu {
        return Err(
            "render-batch-queue refused: ModelCatalog.allow_live_gpu is false".to_string(),
        );
    }
    let gpu_key = ComputeClusterConfig::gpu_key(&cfg.target_node_id, cfg.target_gpu_index);
    validate_no_reserved_gpu(
        &cfg.target_node_id,
        cfg.target_gpu_index,
        &gpu_key,
        cfg.target_gpu_role,
    )
    .map_err(|e| e.to_string())?;

    let (cluster_path, explicit_cluster) = match &cfg.cluster_path_override {
        Some(p) => (
            resolve_workspace_path(workspace_dir, &p.to_string_lossy()),
            true,
        ),
        None => (workspace_dir.join("vcue_cluster.json"), false),
    };
    if explicit_cluster && !cluster_path.is_file() {
        return Err(format!(
            "render-batch-queue refused: --cluster file not found: {}",
            cluster_path.display()
        ));
    }

    if cluster_path.is_file() {
        let cluster = ClusterTransportConfig::load(&cluster_path)?;
        cluster.validate_gpu_allowed(&cfg.target_node_id, cfg.target_gpu_index)?;
        let resolved =
            resolve_node_gpu_transport(&cluster, &cfg.target_node_id, cfg.target_gpu_index)?;

        let eff_target = if !cfg.target_endpoint.trim().is_empty() {
            cfg.target_endpoint.clone()
        } else if !cfg.approved_endpoint.trim().is_empty() {
            cfg.approved_endpoint.clone()
        } else {
            resolved.endpoint.clone()
        };
        let eff_approved = if !cfg.approved_endpoint.trim().is_empty() {
            cfg.approved_endpoint.clone()
        } else {
            eff_target.clone()
        };

        if is_blocked_local_18191_url(&eff_target)? && !is_local_node_id(&cfg.target_node_id) {
            return Err(format!(
                "fail-closed: local port 18191 is only permitted for local nodes ('local' / 'local_a6000'), refused for node '{}'",
                cfg.target_node_id
            ));
        }

        let plan_only_ok = allow_remote_plan_only_dry_run
            && cfg.target_endpoint.trim().is_empty()
            && cfg.approved_endpoint.trim().is_empty()
            && !is_local_node_id(&cfg.target_node_id)
            && !is_blocked_local_18191_url(&eff_target)?
            && matches!(resolved.plan, TransportPlan::SlurmSrun { .. });

        let endpoint = if plan_only_ok {
            eff_target
        } else {
            resolve_live_gpu_endpoint_for_node(&cfg.target_node_id, &eff_target, &eff_approved)
                .map_err(|e| e.to_string())?
        };

        return Ok(ResolvedBatchGpuTarget {
            endpoint,
            transport_plan: Some(resolved.plan),
            cluster_path: Some(cluster_path.display().to_string()),
        });
    }

    let endpoint = resolve_live_gpu_endpoint_for_node(
        &cfg.target_node_id,
        &cfg.target_endpoint,
        &cfg.approved_endpoint,
    )
    .map_err(|e| e.to_string())?;
    Ok(ResolvedBatchGpuTarget {
        endpoint,
        transport_plan: None,
        cluster_path: None,
    })
}

pub(crate) fn with_node_gpu_lock_override(
    cfg: &RenderBatchQueueConfig,
) -> Result<RenderBatchQueueConfig, String> {
    let mut out = cfg.clone();
    if out.lock_path_override.is_none() {
        out.lock_path_override = Some(node_gpu_lock_path(
            &out.target_node_id,
            out.target_gpu_index,
        )?);
    }
    Ok(out)
}

pub(crate) fn validate_per_job_gpu_gates(
    workspace_dir: &Path,
    cfg: &RenderBatchQueueConfig,
) -> Result<String, String> {
    resolve_batch_gpu_target(workspace_dir, cfg, false).map(|r| r.endpoint)
}

pub(crate) fn validate_policy_batch_limit(job_count: usize) -> Result<usize, String> {
    let max_batch_jobs = load_max_batch_jobs_from_policy()?;
    if job_count > max_batch_jobs {
        return Err(format!(
            "render-batch-queue refused: {job_count} jobs exceeds policy max_batch_jobs ({max_batch_jobs}); 0 jobs submitted"
        ));
    }
    Ok(max_batch_jobs)
}

const ALLOWED_STILL_ARGS_KEYS: &[&str] = &["prompt", "images", "seed", "w", "h"];
const ALLOWED_FILM_ARGS_KEYS: &[&str] = &[
    "prompt", "seed", "w", "h", "n", "steps", "first", "last", "guide", "refs", "voice",
    "control", "strength", "until",
];

fn validate_or_planned_image(
    workspace_dir: &Path,
    abs: &Path,
    label: &str,
    planned_outs: Option<&BTreeSet<PathBuf>>,
) -> Result<(FileRef, &'static str, &'static str), String> {
    if abs.is_file() {
        return validate_and_hash_image_file(workspace_dir, abs, label);
    }
    let norm = normalize_lexical_path(abs);
    if planned_outs.is_some_and(|set| set.contains(&norm)) {
        let sha = sha256_bytes(format!("planned:{}", norm.display()).as_bytes());
        return Ok((
            FileRef {
                path: norm.display().to_string(),
                sha256: sha,
            },
            "png",
            "image/png",
        ));
    }
    validate_and_hash_image_file(workspace_dir, abs, label)
}

fn validate_or_planned_mp4(
    workspace_dir: &Path,
    abs: &Path,
    label: &str,
    planned_outs: Option<&BTreeSet<PathBuf>>,
) -> Result<FileRef, String> {
    if abs.is_file() {
        return validate_and_hash_mp4_file(workspace_dir, abs, label);
    }
    let norm = normalize_lexical_path(abs);
    if planned_outs.is_some_and(|set| set.contains(&norm)) {
        let sha = sha256_bytes(format!("planned:{}", norm.display()).as_bytes());
        return Ok(FileRef {
            path: norm.display().to_string(),
            sha256: sha,
        });
    }
    validate_and_hash_mp4_file(workspace_dir, abs, label)
}

pub(crate) fn validate_and_prepare_job(
    workspace_dir: &Path,
    job: &RenderBatchJob,
    upload: Option<(&str, &str, LiveGpuTimeouts, &AtomicBool)>,
    planned_outs: Option<&BTreeSet<PathBuf>>,
    allow_existing_out: bool,
) -> Result<PreparedBatchJob, String> {
    let expected_ext = if job.make.eq_ignore_ascii_case("still") {
        "png"
    } else if job.make.eq_ignore_ascii_case("film") {
        "mp4"
    } else {
        return Err(format!(
            "unsupported batch job make '{}' for '{}' (expected 'still' or 'film')",
            job.make, job.out
        ));
    };
    let out_abs = if allow_existing_out {
        resolve_workspace_path(workspace_dir, &job.out)
    } else {
        validate_safe_user_output_path(
            workspace_dir,
            Path::new(&job.out),
            expected_ext,
            "batch job out",
            &[],
        )?
    };
    validate_no_forbidden_episode("", "", &[workspace_dir, out_abs.as_path()], &[&job.out])
        .map_err(|e| e.to_string())?;

    if let Some(ref sid) = job.shot_id {
        let (proj, _) = load_v4_workspace(workspace_dir)?;
        validate_no_forbidden_episode(&proj.chapter.id, &proj.chapter.title, &[], &[sid.as_str()])
            .map_err(|e| e.to_string())?;
        if proj.shot(sid).is_none() {
            return Err(format!(
                "batch job '{}' references unknown shot_id '{sid}'",
                job.out
            ));
        }
    }

    let args = job
        .args
        .as_object()
        .ok_or_else(|| format!("job '{}' args must be a JSON object", job.out))?;
    let allowed_keys = if job.make.eq_ignore_ascii_case("still") {
        ALLOWED_STILL_ARGS_KEYS
    } else {
        ALLOWED_FILM_ARGS_KEYS
    };
    for key in args.keys() {
        if !allowed_keys.contains(&key.as_str()) {
            return Err(format!(
                "job '{}' has unknown args key '{key}' for make '{}'",
                job.out, job.make
            ));
        }
    }
    let prompt = args
        .get("prompt")
        .and_then(Value::as_str)
        .ok_or_else(|| format!("job '{}' missing string args.prompt", job.out))?
        .to_string();
    if prompt.trim().is_empty() {
        return Err(format!("job '{}' has empty prompt", job.out));
    }
    validate_no_forbidden_episode("", "", &[], &[prompt.as_str()]).map_err(|e| e.to_string())?;

    let seed = args
        .get("seed")
        .and_then(Value::as_u64)
        .ok_or_else(|| format!("job '{}' missing integer args.seed", job.out))?;

    let mut remote_cache: BTreeMap<(String, String), String> = BTreeMap::new();
    let mut upload_or_name =
        |abs: &Path, fref: &FileRef, ext: &str, mime: &str| -> Result<String, String> {
            let key = (fref.sha256.clone(), ext.to_string());
            if let Some(existing) = remote_cache.get(&key) {
                return Ok(existing.clone());
            }
            let target = format!("mg_{}.{ext}", &fref.sha256[..20.min(fref.sha256.len())]);
            let name = if let Some((ep, approved, timeouts, cancel)) = upload {
                let up = LiveComfyAdapter::upload_image(
                    ep, approved, abs, &target, mime, timeouts, cancel,
                )
                .map_err(|e| format!("upload '{}' failed: {e}", abs.display()))?;
                up.name
            } else {
                target
            };
            remote_cache.insert(key, name.clone());
            Ok(name)
        };

    let mut inputs: Vec<FileRef> = Vec::new();
    let mut role_inputs: Vec<RoleBoundInput> = Vec::new();
    let mut seen_inputs: BTreeSet<(String, String)> = BTreeSet::new();
    let mut push_inp = |fref: FileRef| {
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

    let norm_out = normalize_lexical_path(&out_abs);
    let check_not_out = |abs: &Path, label: &str| -> Result<(), String> {
        if normalize_lexical_path(abs) == norm_out {
            return Err(format!(
                "job '{}' output '{}' must not equal input {label}",
                job.out,
                out_abs.display()
            ));
        }
        Ok(())
    };

    let mut film_steps: Option<u32> = None;
    let (expected_media, workflow) = if job.make.eq_ignore_ascii_case("still") {
        let raw_imgs = args
            .get("images")
            .and_then(Value::as_array)
            .ok_or_else(|| format!("still job '{}' missing args.images array", job.out))?;
        let mut validated = Vec::with_capacity(raw_imgs.len());
        for (i, item) in raw_imgs.iter().enumerate() {
            let s = item.as_str().ok_or_else(|| {
                format!("still job '{}' args.images[{i}] must be string", job.out)
            })?;
            let abs = resolve_workspace_path(workspace_dir, s);
            check_not_out(&abs, &format!("images[{i}]"))?;
            validate_no_forbidden_episode("", "", &[abs.as_path()], &[])
                .map_err(|e| e.to_string())?;
            let (fref, ext, mime) =
                validate_or_planned_image(workspace_dir, &abs, &format!("still[{i}]"), planned_outs)?;
            validated.push((abs, fref, ext, mime));
        }
        let mut remote_imgs = Vec::with_capacity(validated.len());
        for (idx, (abs, fref, ext, mime)) in validated.iter().enumerate() {
            remote_imgs.push(upload_or_name(abs, fref, ext, mime)?);
            push_role(format!("image:{}", idx + 1), fref);
            push_inp(fref.clone());
        }
        let width = match args.get("w") {
            Some(v) => {
                let raw = v
                    .as_u64()
                    .ok_or_else(|| format!("still job '{}' invalid args.w", job.out))?;
                u32::try_from(raw)
                    .map_err(|_| format!("still job '{}' args.w out of range: {raw}", job.out))?
            }
            None => DEFAULT_STILL_WIDTH,
        };
        let height = match args.get("h") {
            Some(v) => {
                let raw = v
                    .as_u64()
                    .ok_or_else(|| format!("still job '{}' invalid args.h", job.out))?;
                u32::try_from(raw)
                    .map_err(|_| format!("still job '{}' args.h out of range: {raw}", job.out))?
            }
            None => DEFAULT_STILL_HEIGHT,
        };
        if width == 0 || height == 0 {
            return Err(format!(
                "still job '{}' invalid dimensions {width}x{height}",
                job.out
            ));
        }
        let mut spec = StillImageGraphSpec::new(prompt.clone(), remote_imgs, seed);
        spec.width = width;
        spec.height = height;
        let wf = build_still_image_graph(&spec).map_err(|e| e.to_string())?;
        (ExpectedMediaKind::Png, wf)
    } else if job.make.eq_ignore_ascii_case("film") {
        if args.get("control").is_some_and(|v| !v.is_null()) {
            return Err(format!(
                "film job '{}' args.control is not yet supported in VCUE",
                job.out
            ));
        }
        let raw_w = args
            .get("w")
            .and_then(Value::as_u64)
            .ok_or_else(|| format!("film job '{}' missing args.w", job.out))?;
        let width = u32::try_from(raw_w)
            .map_err(|_| format!("film job '{}' args.w out of range: {raw_w}", job.out))?;
        let raw_h = args
            .get("h")
            .and_then(Value::as_u64)
            .ok_or_else(|| format!("film job '{}' missing args.h", job.out))?;
        let height = u32::try_from(raw_h)
            .map_err(|_| format!("film job '{}' args.h out of range: {raw_h}", job.out))?;
        if width == 0 || height == 0 {
            return Err(format!(
                "film job '{}' invalid dimensions {width}x{height}",
                job.out
            ));
        }
        let raw_n = args
            .get("n")
            .and_then(Value::as_u64)
            .ok_or_else(|| format!("film job '{}' missing args.n", job.out))?;
        let frames = u32::try_from(raw_n)
            .map_err(|_| format!("film job '{}' args.n out of range: {raw_n}", job.out))?;
        if !is_valid_h3_frame_count(frames) {
            return Err(format!(
                "film job '{}' frame count {frames} does not satisfy 5 + 17k",
                job.out
            ));
        }
        let steps = match args.get("steps") {
            Some(v) => {
                let raw = v
                    .as_u64()
                    .ok_or_else(|| format!("film job '{}' invalid args.steps", job.out))?;
                u32::try_from(raw).map_err(|_| {
                    format!("film job '{}' args.steps out of range: {raw}", job.out)
                })?
            }
            None => 8,
        };
        if !is_valid_film_steps(steps) {
            return Err(format!("film job '{}' invalid steps {steps}: expected 4, 8, or 20", job.out));
        }
        film_steps = Some(steps);

        let opt_str = |k: &str| -> Result<Option<String>, String> {
            match args.get(k) {
                None | Some(Value::Null) => Ok(None),
                Some(Value::String(s)) => {
                    let t = s.trim();
                    if t.is_empty() {
                        Ok(None)
                    } else {
                        Ok(Some(t.to_string()))
                    }
                }
                Some(_) => Err(format!("film job '{}' args.{k} must be a string", job.out)),
            }
        };

        let first_val = if let Some(s) = opt_str("first")? {
            let abs = resolve_workspace_path(workspace_dir, &s);
            check_not_out(&abs, "first")?;
            validate_no_forbidden_episode("", "", &[abs.as_path()], &[])
                .map_err(|e| e.to_string())?;
            let (fref, ext, mime) =
                validate_or_planned_image(workspace_dir, &abs, "first", planned_outs)?;
            Some((abs, fref, ext, mime))
        } else {
            None
        };
        let last_val = if let Some(s) = opt_str("last")? {
            let abs = resolve_workspace_path(workspace_dir, &s);
            check_not_out(&abs, "last")?;
            validate_no_forbidden_episode("", "", &[abs.as_path()], &[])
                .map_err(|e| e.to_string())?;
            let (fref, ext, mime) =
                validate_or_planned_image(workspace_dir, &abs, "last", planned_outs)?;
            Some((abs, fref, ext, mime))
        } else {
            None
        };
        let guide_val = if let Some(s) = opt_str("guide")? {
            let abs = resolve_workspace_path(workspace_dir, &s);
            check_not_out(&abs, "guide")?;
            validate_no_forbidden_episode("", "", &[abs.as_path()], &[])
                .map_err(|e| e.to_string())?;
            let fref = validate_or_planned_mp4(workspace_dir, &abs, "guide", planned_outs)?;
            Some((abs, fref))
        } else {
            None
        };
        let voice_val = if let Some(s) = opt_str("voice")? {
            let abs = resolve_workspace_path(workspace_dir, &s);
            validate_no_forbidden_episode("", "", &[abs.as_path()], &[])
                .map_err(|e| e.to_string())?;
            let fref = validate_and_hash_wav_file(workspace_dir, &abs, "voice")?;
            Some((abs, fref))
        } else {
            None
        };
        let mut refs_val = Vec::new();
        if let Some(val) = args.get("refs") {
            if !val.is_null() {
                let arr = val
                    .as_array()
                    .ok_or_else(|| format!("film job '{}' args.refs must be an array", job.out))?;
                if arr.len() > MAX_FILM_REF_IMAGES {
                    return Err(format!(
                        "film job '{}' has {} refs (max {MAX_FILM_REF_IMAGES})",
                        job.out,
                        arr.len()
                    ));
                }
                for (i, item) in arr.iter().enumerate() {
                    let s = item
                        .as_str()
                        .ok_or_else(|| format!("film job '{}' refs[{i}] must be string", job.out))?;
                    let abs = resolve_workspace_path(workspace_dir, s);
                    check_not_out(&abs, &format!("refs[{i}]"))?;
                    validate_no_forbidden_episode("", "", &[abs.as_path()], &[])
                        .map_err(|e| e.to_string())?;
                    let (fref, ext, mime) = validate_or_planned_image(
                        workspace_dir,
                        &abs,
                        &format!("ref[{i}]"),
                        planned_outs,
                    )?;
                    refs_val.push((abs, fref, ext, mime));
                }
            }
        }

        if steps == 20 {
            if !refs_val.is_empty() || guide_val.is_some() {
                return Err(format!("film job '{}' 20-step final mode does not support refs or guide", job.out));
            }
            if first_val.is_none() || voice_val.is_none() {
                return Err(format!("film job '{}' 20-step final mode requires args.first and args.voice", job.out));
            }
        }
        let first_remote = match first_val.as_ref() {
            Some((abs, fref, ext, mime)) => {
                push_role("first".to_string(), fref);
                push_inp(fref.clone());
                Some(upload_or_name(abs, fref, ext, mime)?)
            }
            None => None,
        };
        let last_remote = match last_val.as_ref() {
            Some((abs, fref, ext, mime)) => {
                push_role("last".to_string(), fref);
                push_inp(fref.clone());
                Some(upload_or_name(abs, fref, ext, mime)?)
            }
            None => None,
        };
        let guide_remote = match guide_val.as_ref() {
            Some((abs, fref)) => {
                push_role("guide_video".to_string(), fref);
                push_inp(fref.clone());
                Some(upload_or_name(abs, fref, "mp4", "video/mp4")?)
            }
            None => None,
        };
        let mut ref_remotes = Vec::with_capacity(refs_val.len());
        for (idx, (abs, fref, ext, mime)) in refs_val.iter().enumerate() {
            push_role(format!("ref:{idx}"), fref);
            push_inp(fref.clone());
            ref_remotes.push(upload_or_name(abs, fref, ext, mime)?);
        }
        let voice_remote = match voice_val.as_ref() {
            Some((abs, fref)) => {
                push_role("voice".to_string(), fref);
                push_inp(fref.clone());
                Some(upload_or_name(abs, fref, "wav", "audio/wav")?)
            }
            None => None,
        };

        let mut spec = FilmGraphSpec::new(prompt.clone(), seed, width, height, frames, steps);
        spec.first_image = first_remote;
        spec.last_image = last_remote;
        spec.guide_video = guide_remote;
        spec.ref_images = ref_remotes;
        spec.voice_audio = voice_remote;
        let wf = build_film_graph(&spec).map_err(|e| e.to_string())?;
        (ExpectedMediaKind::Mp4, wf)
    } else {
        return Err(format!(
            "job '{}' has unsupported make '{}' (expected 'still' or 'film')",
            job.out, job.make
        ));
    };

    validate_compiled_comfy_graph(&workflow).map_err(|e| e.to_string())?;
    let canon = canonical_json(&workflow);
    validate_payload_no_forbidden_episode(&canon).map_err(|e| e.to_string())?;
    let workflow_sha = sha256_bytes(canon.as_bytes());

    Ok(PreparedBatchJob {
        expected_media,
        workflow,
        workflow_sha,
        prompt,
        seed,
        steps: film_steps,
        inputs,
        role_inputs,
    })
}

/// Collects all normalized input file paths referenced by `job` (`images` for `still`;
/// `first`, `last`, `guide`, `refs`, `voice`, `control` for `film`).
pub(crate) fn job_input_paths(workspace_dir: &Path, job: &RenderBatchJob) -> Vec<PathBuf> {
    let Some(args) = job.args.as_object() else {
        return Vec::new();
    };
    let mut out = Vec::new();
    let mut push_path = |raw: &str| {
        let trimmed = raw.trim();
        if !trimmed.is_empty() {
            out.push(normalize_lexical_path(&resolve_workspace_path(
                workspace_dir,
                trimmed,
            )));
        }
    };
    if job.make.eq_ignore_ascii_case("still") {
        if let Some(arr) = args.get("images").and_then(Value::as_array) {
            for item in arr {
                if let Some(s) = item.as_str() {
                    push_path(s);
                }
            }
        }
    } else if job.make.eq_ignore_ascii_case("film") {
        for key in ["first", "last", "guide", "voice", "control"] {
            if let Some(s) = args.get(key).and_then(Value::as_str) {
                push_path(s);
            }
        }
        if let Some(arr) = args.get("refs").and_then(Value::as_array) {
            for item in arr {
                if let Some(s) = item.as_str() {
                    push_path(s);
                }
            }
        }
    }
    out
}

pub(crate) fn job_waits_for_queued_output(
    workspace_dir: &Path,
    job: &RenderBatchJob,
    queued_outs: &BTreeSet<PathBuf>,
) -> bool {
    job_input_paths(workspace_dir, job)
        .into_iter()
        .any(|p| !p.is_file() && queued_outs.contains(&p))
}
