//! Still-image correction job builder (ported from `ed.py` & `edit.py`) and live ComfyUI
//! single-still submission registering results as unapproved keyframe candidates (or saving to an
//! explicit output PNG).

use crate::v4_keyframe_ops::attach_shot_first_frame;
use crate::v4_live_gpu_film::{read_and_validate_prompt_file, validate_and_hash_image_file};
use crate::v4_live_gpu_lock::{
    build_temp_download_path, clear_active_live_gpu_job, read_active_live_gpu_job,
    validate_live_media_file, write_active_live_gpu_job, LiveGpuActiveJob, TempFileGuard,
    WorkspaceLiveLock, SUBMISSION_STATE_CONFIRMED, SUBMISSION_STATE_UNCERTAIN,
};
use crate::v4_pipeline_backends::{load_or_default_catalog, resolve_workspace_path, slugify_id};
use crate::v4_workflow::{load_v4_workspace, save_v4_workspace_pair_unlocked};
use crate::v4_workspace_merge::WorkspaceLockGuard;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::{BTreeMap, BTreeSet};
use std::fs::{self, File};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use vcue_job::crypto::{canonical_json, uuid_v5, VCUE_JOB_NAMESPACE};
use vcue_job::time::now_rfc3339;
use vcue_job::{
    build_still_image_graph, resolve_live_gpu_endpoint, validate_compiled_comfy_graph,
    validate_no_forbidden_episode, validate_no_reserved_gpu,
    validate_payload_no_forbidden_episode, ExpectedMediaKind, LiveComfyAdapter,
    LiveComfySubmitRequest, LiveGpuTimeouts, LivePollError, LivePromptSubmitError,
    StillImageGraphSpec, DEFAULT_STILL_HEIGHT, DEFAULT_STILL_WIDTH,
};
use vcue_model::{
    load_json, sha256_bytes, sha256_file, ComputeClusterConfig, FileRef, GpuRole, Recipe,
};

/// Exact preservation prefix from `edit.py` (`KEEP`).
pub const CORRECTION_KEEP_PREFIX: &str = "Keep this photograph: the same camera, the same framing, the same people with the same faces, the same places and poses, the same background. Change only this: ";
/// Exact camera realism suffix from `ed.py` (`END`).
pub const CORRECTION_CAMERA_SUFFIX: &str =
    " A real photograph taken with a camera, natural light, muted true colours, real skin with pores. No text.";
/// Exact natural realism suffix from `edit.py`.
pub const CORRECTION_NATURAL_SUFFIX: &str =
    " A real photograph with natural light, muted true colours and real skin. No text.";

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CorrectionPromptStyle {
    /// `ed.py`: `KEEP + change + CORRECTION_CAMERA_SUFFIX`
    CameraCorrection,
    /// `edit.py`: `KEEP + change + CORRECTION_NATURAL_SUFFIX`
    NaturalCorrection,
    /// Raw verbatim prompt (no prefix/suffix added).
    Verbatim,
}

/// Formats a still-image correction prompt according to `style`.
pub fn format_correction_prompt(text: &str, style: CorrectionPromptStyle) -> Result<String, String> {
    let cleaned = text.replace('\u{00B7}', " ");
    let trimmed = cleaned.trim();
    if trimmed.is_empty() {
        return Err("still image prompt/change text must not be empty".to_string());
    }
    Ok(match style {
        CorrectionPromptStyle::CameraCorrection => {
            format!("{CORRECTION_KEEP_PREFIX}{trimmed}{CORRECTION_CAMERA_SUFFIX}")
        }
        CorrectionPromptStyle::NaturalCorrection => {
            format!("{CORRECTION_KEEP_PREFIX}{trimmed}{CORRECTION_NATURAL_SUFFIX}")
        }
        CorrectionPromptStyle::Verbatim => trimmed.to_string(),
    })
}

/// Single correction entry matching `ed.py` / `edit.py` job generation.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct StillCorrectionEntry {
    pub out_rel: String,
    pub images: Vec<PathBuf>,
    pub change_text: String,
    pub seeds: Vec<u64>,
    pub width: Option<u32>,
    pub height: Option<u32>,
    pub style: CorrectionPromptStyle,
}

/// Job item JSON shape compatible with `jobs/*.json` (`{out, make, args}`) and Order 3 batch queue.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct StillCorrectionJobItem {
    pub out: String,
    pub make: String,
    pub args: Value,
}

/// Parses an `ed.py` shorthand spec: `OUT|SRC[,MORE..]|WHAT_CHANGES[|SEEDS]`.
/// - `OUT` and `SRC` omit `.png` and live under `pose/` relative to `base_dir`.
/// - `MORE` entries are relative to `base_dir` with file extension.
/// - When `SEEDS > 1`, outputs become `pose/{OUT}_1.png`, `pose/{OUT}_2.png`, ...
pub fn parse_ed_shorthand_spec(base_dir: &Path, raw: &str) -> Result<StillCorrectionEntry, String> {
    let parts: Vec<&str> = raw.split('|').collect();
    if parts.len() < 3 || parts.len() > 4 {
        return Err(format!(
            "invalid correction spec '{raw}': expected 'OUT|SRC[,MORE..]|WHAT_CHANGES[|SEEDS]'"
        ));
    }
    let out_stem = parts[0].trim();
    let src_list = parts[1].trim();
    let change_text = parts[2].trim();
    if out_stem.is_empty() || src_list.is_empty() || change_text.is_empty() {
        return Err(format!(
            "invalid correction spec '{raw}': OUT, SRC, and WHAT_CHANGES must be non-empty"
        ));
    }
    let count: u64 = if let Some(raw_n) = parts.get(3) {
        raw_n
            .trim()
            .parse::<u64>()
            .map_err(|_| format!("invalid seed count '{raw_n}' in '{raw}'"))?
    } else {
        1
    };
    if count == 0 {
        return Err(format!("seed count must be >= 1 in '{raw}'"));
    }
    let mut src_iter = src_list.split(',').map(str::trim).filter(|s| !s.is_empty());
    let Some(primary) = src_iter.next() else {
        return Err(format!("missing primary source image in '{raw}'"));
    };
    let mut images = vec![base_dir.join(format!("pose/{primary}.png"))];
    for more in src_iter {
        images.push(base_dir.join(more));
    }
    Ok(StillCorrectionEntry {
        out_rel: out_stem.to_string(),
        images,
        change_text: change_text.to_string(),
        seeds: (1..=count).collect(),
        width: None,
        height: None,
        style: CorrectionPromptStyle::CameraCorrection,
    })
}

/// Compiles correction entries into `jobs/*.json`-compatible still job items, validating that every
/// referenced input image either exists on disk OR is produced by an earlier job in the list
/// (matching `ed.py` line 6).
pub fn build_still_correction_jobs(
    base_dir: &Path,
    entries: &[StillCorrectionEntry],
) -> Result<Vec<StillCorrectionJobItem>, String> {
    if entries.is_empty() {
        return Err("at least one still correction entry is required".to_string());
    }
    let mut jobs: Vec<StillCorrectionJobItem> = Vec::new();
    let mut planned_outs: BTreeSet<String> = BTreeSet::new();

    for entry in entries {
        if entry.seeds.is_empty() {
            return Err(format!(
                "correction entry '{}' must specify at least one seed",
                entry.out_rel
            ));
        }
        if entry.images.is_empty() {
            return Err(format!(
                "correction entry '{}' must specify at least one input image",
                entry.out_rel
            ));
        }
        let prompt = format_correction_prompt(&entry.change_text, entry.style)?;
        validate_no_forbidden_episode("", "", &[], &[&prompt, &entry.out_rel])
            .map_err(|e| e.to_string())?;

        let mut img_strs = Vec::with_capacity(entry.images.len());
        for p in &entry.images {
            let abs = if p.is_absolute() {
                p.clone()
            } else {
                base_dir.join(p)
            };
            validate_no_forbidden_episode("", "", &[abs.as_path()], &[])
                .map_err(|e| e.to_string())?;
            let rel_str = abs
                .strip_prefix(base_dir)
                .map(|r| r.to_string_lossy().replace('\\', "/"))
                .unwrap_or_else(|_| abs.to_string_lossy().replace('\\', "/"));
            if !abs.is_file() && !planned_outs.contains(&rel_str) {
                return Err(format!(
                    "correction input image not found (and not produced by earlier job): {}",
                    abs.display()
                ));
            }
            img_strs.push(abs.display().to_string());
        }

        let multi = entry.seeds.len() > 1;
        for &seed in &entry.seeds {
            let out_rel = if entry.out_rel.ends_with(".png") {
                if multi {
                    let stem = entry.out_rel.trim_end_matches(".png");
                    format!("{stem}_{seed}.png")
                } else {
                    entry.out_rel.clone()
                }
            } else if multi {
                format!("pose/{}_{seed}.png", entry.out_rel)
            } else {
                format!("pose/{}.png", entry.out_rel)
            };
            let mut args = json!({
                "prompt": prompt,
                "images": img_strs,
                "seed": seed,
            });
            if let Some(w) = entry.width {
                args["w"] = json!(w);
            }
            if let Some(h) = entry.height {
                args["h"] = json!(h);
            }
            planned_outs.insert(out_rel.clone());
            jobs.push(StillCorrectionJobItem {
                out: out_rel,
                make: "still".to_string(),
                args,
            });
        }
    }
    Ok(jobs)
}

/// Request for a single explicit user-confirmed live GPU still-image generation (`comfy.py::still()`).
#[derive(Debug, Clone)]
pub struct SingleLiveStillRequest {
    pub shot_id: Option<String>,
    pub out_path: Option<PathBuf>,
    pub prompt_text: Option<String>,
    pub prompt_file: Option<PathBuf>,
    pub prompt_style: CorrectionPromptStyle,
    pub images: Vec<PathBuf>,
    pub seed: u64,
    pub width: u32,
    pub height: u32,
    pub target_endpoint: String,
    pub approved_endpoint: String,
    pub target_node_id: String,
    pub target_gpu_index: u32,
    pub target_gpu_role: GpuRole,
    pub explicit_user_confirmed: bool,
    pub timeouts: LiveGpuTimeouts,
}

impl SingleLiveStillRequest {
    pub fn new(images: Vec<PathBuf>, seed: u64) -> Self {
        Self {
            shot_id: None,
            out_path: None,
            prompt_text: None,
            prompt_file: None,
            prompt_style: CorrectionPromptStyle::Verbatim,
            images,
            seed,
            width: DEFAULT_STILL_WIDTH,
            height: DEFAULT_STILL_HEIGHT,
            target_endpoint: String::new(),
            approved_endpoint: String::new(),
            target_node_id: "gpu1".to_string(),
            target_gpu_index: 0,
            target_gpu_role: GpuRole::General,
            explicit_user_confirmed: false,
            timeouts: LiveGpuTimeouts::from_env(),
        }
    }

    pub fn with_explicit_user_click(mut self) -> Self {
        self.explicit_user_confirmed = true;
        self
    }

    pub fn with_approved_endpoint(mut self, endpoint: impl Into<String>) -> Self {
        let ep = endpoint.into();
        self.approved_endpoint = ep.clone();
        self.target_endpoint = ep;
        self
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct LiveStillDryRunReport {
    pub shot_id: Option<String>,
    pub node_id: String,
    pub gpu_index: u32,
    pub endpoint: String,
    pub prompt: String,
    pub seed: u64,
    pub width: u32,
    pub height: u32,
    pub workflow_sha: String,
    pub inputs: Vec<FileRef>,
    pub workflow: Value,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LiveStillSubmitReport {
    pub shot_id: Option<String>,
    pub candidate_id: Option<String>,
    pub image_rel_path: String,
    pub image_abs_path: PathBuf,
    pub sha256: String,
    pub width: u32,
    pub height: u32,
    pub prompt_id: String,
    pub approved_first_frame_unchanged: bool,
    pub uploaded_files: Vec<String>,
}

struct PreparedStill {
    workflow: Value,
    workflow_sha: String,
    prompt: String,
    inputs: Vec<FileRef>,
    uploaded_files: Vec<String>,
}

fn resolve_still_prompt(
    workspace_dir: &Path,
    req: &SingleLiveStillRequest,
) -> Result<(String, Option<FileRef>), String> {
    if let Some(ref pf) = req.prompt_file {
        let (raw, fref) = read_and_validate_prompt_file(workspace_dir, pf)?;
        let prompt = format_correction_prompt(&raw, req.prompt_style)?;
        return Ok((prompt, Some(fref)));
    }
    if let Some(ref text) = req.prompt_text {
        let prompt = format_correction_prompt(text, req.prompt_style)?;
        return Ok((prompt, None));
    }
    Err("live-gpu-still requires --prompt-file or --change/--prompt".to_string())
}

fn validate_still_preflight(
    workspace_dir: &Path,
    req: &SingleLiveStillRequest,
) -> Result<(String, String, Option<FileRef>), String> {
    if !req.explicit_user_confirmed {
        return Err(
            "live GPU still submission refused: explicit single-click confirmation required"
                .to_string(),
        );
    }
    if req.shot_id.is_none() && req.out_path.is_none() {
        return Err("live-gpu-still requires --shot <id> or --out <path.png>".to_string());
    }
    let catalog = load_or_default_catalog(workspace_dir)?;
    if !catalog.allow_live_gpu {
        return Err(
            "live GPU still submission refused: ModelCatalog.allow_live_gpu is false".to_string(),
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

    let endpoint = resolve_live_gpu_endpoint(&req.target_endpoint, &req.approved_endpoint)
        .map_err(|e| e.to_string())?;
    let (prompt, prompt_file_ref) = resolve_still_prompt(workspace_dir, req)?;

    let mut guard_paths = vec![workspace_dir.to_path_buf()];
    if let Some(ref pf) = req.prompt_file {
        guard_paths.push(resolve_workspace_path(workspace_dir, &pf.to_string_lossy()));
    }
    if let Some(ref out_p) = req.out_path {
        guard_paths.push(resolve_workspace_path(workspace_dir, &out_p.to_string_lossy()));
    }
    for img in &req.images {
        guard_paths.push(resolve_workspace_path(workspace_dir, &img.to_string_lossy()));
    }
    let path_refs: Vec<&Path> = guard_paths.iter().map(PathBuf::as_path).collect();
    let shot_tag = req.shot_id.as_deref().unwrap_or("");
    validate_no_forbidden_episode("", "", &path_refs, &[shot_tag, prompt.as_str()])
        .map_err(|e| e.to_string())?;

    if let Some(ref sid) = req.shot_id {
        let (proj, _) = load_v4_workspace(workspace_dir)?;
        validate_no_forbidden_episode(&proj.chapter.id, &proj.chapter.title, &[], &[])
            .map_err(|e| e.to_string())?;
        if proj.shot(sid).is_none() {
            return Err(format!("unknown shot_id '{sid}'"));
        }
    }

    Ok((endpoint, prompt, prompt_file_ref))
}

fn prepare_still_workflow(
    workspace_dir: &Path,
    req: &SingleLiveStillRequest,
    prompt: String,
    prompt_file_ref: Option<FileRef>,
    upload: Option<(&str, &str, LiveGpuTimeouts, &AtomicBool)>,
) -> Result<PreparedStill, String> {
    let mut validated = Vec::with_capacity(req.images.len());
    for (idx, p) in req.images.iter().enumerate() {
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

    let prefix = match &req.shot_id {
        Some(sid) => format!("vcue_still_{}", slugify_id(sid)),
        None => "mg_still".to_string(),
    };
    let spec = StillImageGraphSpec {
        prompt: prompt.clone(),
        images: remote_names,
        seed: req.seed,
        width: req.width,
        height: req.height,
        filename_prefix: prefix,
    };
    let workflow = build_still_image_graph(&spec).map_err(|e| e.to_string())?;
    validate_compiled_comfy_graph(&workflow).map_err(|e| e.to_string())?;
    let canon = canonical_json(&workflow);
    validate_payload_no_forbidden_episode(&canon).map_err(|e| e.to_string())?;
    let workflow_sha = sha256_bytes(canon.as_bytes());

    let mut inputs = Vec::new();
    if let Some(pf) = prompt_file_ref {
        inputs.push(pf);
    }
    for (_, fref, _, _) in validated {
        inputs.push(fref);
    }

    Ok(PreparedStill {
        workflow,
        workflow_sha,
        prompt,
        inputs,
        uploaded_files,
    })
}

/// Compiles and validates a `still()` graph without uploading or opening any network socket.
pub fn dry_run_single_live_still_job(
    workspace_dir: &Path,
    req: &SingleLiveStillRequest,
) -> Result<LiveStillDryRunReport, String> {
    let (endpoint, prompt, prompt_file_ref) = validate_still_preflight(workspace_dir, req)?;
    let prepared = prepare_still_workflow(workspace_dir, req, prompt, prompt_file_ref, None)?;
    Ok(LiveStillDryRunReport {
        shot_id: req.shot_id.clone(),
        node_id: req.target_node_id.clone(),
        gpu_index: req.target_gpu_index,
        endpoint,
        prompt: prepared.prompt,
        seed: req.seed,
        width: req.width,
        height: req.height,
        workflow_sha: prepared.workflow_sha,
        inputs: prepared.inputs,
        workflow: prepared.workflow,
    })
}

/// Submits strictly ONE live ComfyUI still-image job (`comfy.py::still()`), validates the
/// downloaded PNG, and registers it as an unapproved `KeyframeCandidate` on `shot_id` (and/or
/// writes atomically to `out_path`).
pub fn submit_single_live_still_job(
    workspace_dir: &Path,
    req: &SingleLiveStillRequest,
    cancel: Arc<AtomicBool>,
) -> Result<LiveStillSubmitReport, String> {
    if cancel.load(Ordering::SeqCst) {
        return Err("live GPU still submission cancelled before start".to_string());
    }
    let (endpoint, prompt, prompt_file_ref) = validate_still_preflight(workspace_dir, req)?;
    let _live_lock = WorkspaceLiveLock::try_acquire(workspace_dir)?;
    if let Some(prev) = read_active_live_gpu_job(workspace_dir)? {
        return Err(format!(
            "active live GPU job '{}' is already recorded in workspace; collect or discard before running still generation",
            prev.prompt_id
        ));
    }

    let prepared = prepare_still_workflow(
        workspace_dir,
        req,
        prompt,
        prompt_file_ref,
        Some((&endpoint, &endpoint, req.timeouts, &cancel)),
    )?;

    let shot_label = req.shot_id.as_deref().unwrap_or("standalone_still");
    let client_pid = uuid_v5(
        &VCUE_JOB_NAMESPACE,
        format!("vcue_live_still:{shot_label}:{}:{}", prepared.workflow_sha, req.seed).as_bytes(),
    );

    let mut active_rec = LiveGpuActiveJob {
        prompt_id: client_pid.clone(),
        shot_id: shot_label.to_string(),
        tier: "still".to_string(),
        endpoint: endpoint.clone(),
        started_at: now_rfc3339(),
        pid: std::process::id(),
        submission_state: SUBMISSION_STATE_UNCERTAIN.to_string(),
        prompt: prepared.prompt.clone(),
        seed: req.seed,
        workflow_sha: prepared.workflow_sha.clone(),
        mode_kind: "still_graph".to_string(),
        inputs: prepared.inputs.clone(),
        guidance_used: None,
        uploaded_files: prepared.uploaded_files.clone(),
    };
    write_active_live_gpu_job(workspace_dir, &active_rec)?;

    let adapter_req = LiveComfySubmitRequest {
        endpoint_url: endpoint.clone(),
        approved_endpoint: endpoint.clone(),
        allow_live_gpu: true,
        explicit_user_confirmed: req.explicit_user_confirmed,
        target_node_id: req.target_node_id.clone(),
        target_gpu_index: req.target_gpu_index,
        target_gpu_role: req.target_gpu_role,
        episode_or_chapter_id: String::new(),
        project_title: String::new(),
        workspace_path: workspace_dir.to_path_buf(),
        guidance_path: None,
        extra_paths: req.images.clone(),
        extra_tags: vec![shot_label.to_string()],
        prompt_id: client_pid,
        workflow: prepared.workflow,
        expected_media: ExpectedMediaKind::Png,
        timeouts: req.timeouts,
    };

    let server_id = match LiveComfyAdapter::submit_prompt_classified(&adapter_req, &cancel) {
        Ok(id) => id,
        Err(
            LivePromptSubmitError::RefusedBeforeSend(e),
        ) => {
            clear_active_live_gpu_job(workspace_dir);
            return Err(e.to_string());
        }
        Err(LivePromptSubmitError::ConnectFailed(msg))
        | Err(LivePromptSubmitError::ClientRejected { message: msg, .. }) => {
            clear_active_live_gpu_job(workspace_dir);
            return Err(msg);
        }
        Err(LivePromptSubmitError::CancelledInFlight(msg)) => {
            let confirmed = LiveComfyAdapter::cancel_prompt_after_inflight_post(
                &endpoint,
                &endpoint,
                &active_rec.prompt_id,
                req.timeouts,
            )
            .map(|(_, ok)| ok)
            .unwrap_or(false);
            if confirmed {
                clear_active_live_gpu_job(workspace_dir);
            }
            return Err(msg);
        }
        Err(LivePromptSubmitError::Uncertain(e)) => {
            return Err(format!("POST /prompt uncertain failure: {e}"));
        }
    };
    active_rec.prompt_id = server_id.clone();
    active_rec.submission_state = SUBMISSION_STATE_CONFIRMED.to_string();
    write_active_live_gpu_job(workspace_dir, &active_rec)?;

    let output = match LiveComfyAdapter::poll_and_download_classified(
        &endpoint,
        &endpoint,
        &server_id,
        ExpectedMediaKind::Png,
        req.timeouts,
        &cancel,
    ) {
        Ok(out) => out,
        Err(LivePollError::ExecutionError(m)) | Err(LivePollError::OutputInvalid(m)) => {
            clear_active_live_gpu_job(workspace_dir);
            return Err(m);
        }
        Err(LivePollError::Cancelled {
            message,
            confirmed_cleared,
        }) => {
            if confirmed_cleared {
                clear_active_live_gpu_job(workspace_dir);
            }
            return Err(message);
        }
        Err(LivePollError::Uncertain(m)) => return Err(m),
    };

    let tmp_path = build_temp_download_path(workspace_dir).with_extension("png");
    let mut tmp_guard = TempFileGuard::new(tmp_path.clone());
    {
        let mut f = File::create(&tmp_path)
            .map_err(|e| format!("create temp PNG {}: {e}", tmp_path.display()))?;
        f.write_all(&output.bytes)
            .and_then(|()| f.sync_all())
            .map_err(|e| format!("write temp PNG {}: {e}", tmp_path.display()))?;
    }
    let probed = match validate_live_media_file(&tmp_path, ExpectedMediaKind::Png, Some(&cancel)) {
        Ok(p) => p,
        Err(e) => {
            clear_active_live_gpu_job(workspace_dir);
            return Err(e);
        }
    };

    let recipe = Recipe {
        engine: "comfyui:qwen_image_edit_2511".to_string(),
        workflow_sha: prepared.workflow_sha,
        prompt: prepared.prompt,
        seed: req.seed,
        inputs: prepared.inputs,
    };

    let mut candidate_id = None;
    let mut approved_unchanged = true;
    let mut final_rel = String::new();
    let mut final_abs = PathBuf::new();

    if let Some(ref sid) = req.shot_id {
        let _ws_lock = WorkspaceLockGuard::acquire(workspace_dir)?;
        let (mut project, mut history) = load_v4_workspace(workspace_dir)?;
        let prev_approved = project
            .shot(sid)
            .ok_or_else(|| format!("shot '{sid}' was deleted while still render ran"))?
            .approved_take_id
            .clone();
        let prev_approved_kf = project
            .shot(sid)
            .and_then(|s| s.approved_first_frame_id.clone());

        let cand = attach_shot_first_frame(
            workspace_dir,
            &mut project,
            &mut history,
            sid,
            &tmp_path,
            Some(recipe),
        )?;
        save_v4_workspace_pair_unlocked(workspace_dir, &project, &history)?;

        let shot_after = project.shot(sid);
        approved_unchanged = shot_after.map(|s| s.approved_first_frame_id == prev_approved_kf)
            .unwrap_or(false)
            && shot_after.map(|s| s.approved_take_id == prev_approved).unwrap_or(false);
        final_rel = cand.image.path.clone();
        final_abs = workspace_dir.join(&cand.image.path);
        candidate_id = Some(cand.id);
    }

    if let Some(ref out_p) = req.out_path {
        let dest = resolve_workspace_path(workspace_dir, &out_p.to_string_lossy());
        if let Some(parent) = dest.parent() {
            fs::create_dir_all(parent)
                .map_err(|e| format!("create output dir {}: {e}", parent.display()))?;
        }
        fs::copy(&tmp_path, &dest)
            .map_err(|e| format!("copy still PNG to {}: {e}", dest.display()))?;
        if final_rel.is_empty() {
            final_rel = dest
                .strip_prefix(workspace_dir)
                .map(|r| r.to_string_lossy().replace('\\', "/"))
                .unwrap_or_else(|_| dest.to_string_lossy().replace('\\', "/"));
            final_abs = dest;
        }
    }

    let _ = fs::remove_file(&tmp_path);
    tmp_guard.disarm();
    clear_active_live_gpu_job(workspace_dir);

    let sha256 = sha256_file(&final_abs).unwrap_or(probed.sha256);
    Ok(LiveStillSubmitReport {
        shot_id: req.shot_id.clone(),
        candidate_id,
        image_rel_path: final_rel,
        image_abs_path: final_abs,
        sha256,
        width: probed.width,
        height: probed.height,
        prompt_id: server_id,
        approved_first_frame_unchanged: approved_unchanged,
        uploaded_files: prepared.uploaded_files,
    })
}
