//! Still-image correction job builder (ported from `ed.py` & `edit.py`) and live ComfyUI
//! single-still submission registering results as unapproved keyframe candidates (or saving to an
//! explicit output PNG).

pub use crate::still_image_correction_jobs::{
    absolutize_lexical_path, build_still_correction_jobs, format_correction_prompt,
    normalize_lexical_path, parse_correction_prompt_style, parse_ed_shorthand_spec,
    parse_ed_shorthand_spec_with_options, preserve_bytes_unique, validate_safe_user_output_path,
    write_bytes_create_new, write_still_no_overwrite_or_preserve, CorrectionPromptStyle,
    StillCorrectionEntry, StillCorrectionJobItem, CORRECTION_CAMERA_SUFFIX,
    CORRECTION_KEEP_PREFIX, CORRECTION_NATURAL_SUFFIX,
};
use crate::v4_keyframe_ops::attach_shot_first_frame_without_undo;
use crate::v4_live_gpu_film::{read_and_validate_prompt_file, validate_and_hash_image_file};
use crate::v4_live_gpu_lock::{
    check_server_still_knows_job, clear_active_live_gpu_job, create_unique_temp_download_file,
    mint_fresh_prompt_id, read_active_live_gpu_job, validate_live_media_file,
    validate_resume_request_matches, write_active_live_gpu_job, LiveGpuActiveJob, ResumeMatchSpec,
    ServerJobPresence, TempFileGuard, WorkspaceLiveLock, LIVE_GPU_ACTIVE_REL_PATH,
    SUBMISSION_STATE_CONFIRMED, SUBMISSION_STATE_UNCERTAIN,
};
use crate::v4_pipeline_backends::{load_or_default_catalog, resolve_workspace_path};
use crate::v4_still_set_refs::{
    prepare_ideogram46_dry_run, prepare_still_comfy_payload, resolve_effective_still_dims,
    resolve_shot_still_images_with_objects, resolve_still_provider, submit_ideogram46_still,
    ObjectRefInheritanceReport, PreparedStillPayload, SetRefInheritanceReport,
};
use crate::v4_workflow::{load_v4_workspace, save_v4_workspace_pair_unlocked};
use crate::v4_workspace_merge::WorkspaceLockGuard;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use vcue_job::time::now_rfc3339;
use vcue_job::{
    resolve_live_gpu_endpoint_for_node, validate_no_forbidden_episode, validate_no_reserved_gpu,
    ExpectedMediaKind, GpuMachineLock, Ideogram46EditRequest, LiveComfyAdapter,
    LiveComfySubmitRequest, LiveGpuTimeouts, LivePollError, LivePromptSubmitError,
    PImageQuantProfile, RegionBbox, StillProviderKind, DEFAULT_STILL_HEIGHT, DEFAULT_STILL_WIDTH,
};
use vcue_model::{
    load_json, sha256_file, ComputeClusterConfig, FileRef, GpuRole, Recipe, RoleBoundInput,
};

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
    pub provider: Option<StillProviderKind>,
    pub quant_profile: Option<PImageQuantProfile>,
    pub upsample: bool,
    pub mp: Option<u32>,
    pub explicit_dims: bool,
    pub extra_refs: Vec<PathBuf>,
    pub no_set_ref: bool,
    pub set_ref_ids: Vec<String>,
    pub no_object_ref: bool,
    pub mask_image: Option<PathBuf>,
    pub region_bbox: Option<RegionBbox>,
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
            provider: None,
            quant_profile: None,
            upsample: true,
            mp: None,
            explicit_dims: false,
            extra_refs: Vec::new(),
            no_set_ref: false,
            set_ref_ids: Vec::new(),
            no_object_ref: false,
            mask_image: None,
            region_bbox: None,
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
    #[serde(default)]
    pub provider: StillProviderKind,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub quant_profile: Option<PImageQuantProfile>,
    #[serde(default)]
    pub upsample: bool,
    #[serde(default)]
    pub set_ref_provenance: SetRefInheritanceReport,
    #[serde(default)]
    pub object_ref_provenance: ObjectRefInheritanceReport,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ideogram_request: Option<Ideogram46EditRequest>,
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
    #[serde(default)]
    pub resumed_existing_job: bool,
    pub approved_first_frame_unchanged: bool,
    pub uploaded_files: Vec<String>,
    #[serde(default)]
    pub provider: StillProviderKind,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub quant_profile: Option<PImageQuantProfile>,
    #[serde(default)]
    pub upsample: bool,
    #[serde(default)]
    pub set_ref_provenance: SetRefInheritanceReport,
    #[serde(default)]
    pub object_ref_provenance: ObjectRefInheritanceReport,
}

struct PreflightCtx {
    endpoint: String,
    prompt: String,
    prompt_file_ref: Option<FileRef>,
    resolved_out_abs: Option<PathBuf>,
    provider: StillProviderKind,
    quant_profile: PImageQuantProfile,
    width: u32,
    height: u32,
    images: Vec<PathBuf>,
    set_ref_provenance: SetRefInheritanceReport,
    object_ref_provenance: ObjectRefInheritanceReport,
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
    require_confirm: bool,
) -> Result<PreflightCtx, String> {
    if require_confirm && !req.explicit_user_confirmed {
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
    let loaded_proj = if let Some(ref sid) = req.shot_id {
        let (proj, _) = load_v4_workspace(workspace_dir)?;
        validate_no_forbidden_episode(&proj.chapter.id, &proj.chapter.title, &[], &[])
            .map_err(|e| e.to_string())?;
        if proj.shot(sid).is_none() {
            return Err(format!("unknown shot_id '{sid}'"));
        }
        Some(proj)
    } else {
        None
    };
    let (provider, quant_profile) = resolve_still_provider(
        &catalog,
        loaded_proj.as_ref(),
        req.shot_id.as_deref(),
        req.provider,
        req.quant_profile,
    );
    let (width, height) = resolve_effective_still_dims(
        provider,
        req.mp,
        req.explicit_dims,
        req.width,
        req.height,
    )?;
    let (resolved_imgs, object_ref_provenance) = resolve_shot_still_images_with_objects(
        workspace_dir,
        loaded_proj.as_ref(),
        req.shot_id.as_deref(),
        &req.images,
        &req.extra_refs,
        req.no_set_ref,
        &req.set_ref_ids,
        req.no_object_ref,
    )?;
    let resolved_out_abs = if let Some(ref out_p) = req.out_path {
        Some(validate_safe_user_output_path(
            workspace_dir,
            out_p,
            "png",
            "--out",
            &resolved_imgs.images,
        )?)
    } else {
        None
    };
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
    let endpoint = resolve_live_gpu_endpoint_for_node(
        &req.target_node_id,
        &req.target_endpoint,
        &req.approved_endpoint,
    )
    .map_err(|e| e.to_string())?;
    let (prompt, prompt_file_ref) = resolve_still_prompt(workspace_dir, req)?;

    let mut guard_paths = vec![workspace_dir.to_path_buf()];
    if let Some(ref pf) = req.prompt_file {
        guard_paths.push(resolve_workspace_path(workspace_dir, &pf.to_string_lossy()));
    }
    if let Some(ref out_abs) = resolved_out_abs {
        guard_paths.push(out_abs.clone());
    }
    for img in &resolved_imgs.images {
        guard_paths.push(resolve_workspace_path(workspace_dir, &img.to_string_lossy()));
    }
    let path_refs: Vec<&Path> = guard_paths.iter().map(PathBuf::as_path).collect();
    let shot_tag = req.shot_id.as_deref().unwrap_or("");
    validate_no_forbidden_episode("", "", &path_refs, &[shot_tag, prompt.as_str()])
        .map_err(|e| e.to_string())?;

    Ok(PreflightCtx {
        endpoint,
        prompt,
        prompt_file_ref,
        resolved_out_abs,
        provider,
        quant_profile,
        width,
        height,
        images: resolved_imgs.images,
        set_ref_provenance: resolved_imgs.provenance,
        object_ref_provenance,
    })
}

fn prepare_still_workflow(
    workspace_dir: &Path,
    req: &SingleLiveStillRequest,
    ctx: &PreflightCtx,
    upload: Option<(&str, &str, LiveGpuTimeouts, &AtomicBool)>,
) -> Result<PreparedStillPayload, String> {
    prepare_still_comfy_payload(
        workspace_dir,
        req.shot_id.as_deref(),
        ctx.provider,
        ctx.quant_profile,
        req.upsample,
        ctx.width,
        ctx.height,
        req.seed,
        &ctx.prompt,
        ctx.prompt_file_ref.as_ref(),
        &ctx.images,
        upload,
    )
}

/// Compiles and validates a still-image graph (`qwen-edit`, `p-image-oss`, or `ideogram-4.6`
/// request contract) without uploading or opening any network socket.
pub fn dry_run_single_live_still_job(
    workspace_dir: &Path,
    req: &SingleLiveStillRequest,
) -> Result<LiveStillDryRunReport, String> {
    let ws_abs = absolutize_lexical_path(workspace_dir);
    let ctx = validate_still_preflight(&ws_abs, req, false)?;
    if ctx.provider == StillProviderKind::Ideogram46 {
        let (workflow, workflow_sha, inputs, ideo) = prepare_ideogram46_dry_run(
            &ws_abs,
            &ctx.images,
            &ctx.prompt,
            ctx.prompt_file_ref.as_ref(),
            req.mask_image.as_deref(),
            req.region_bbox,
            req.seed,
            ctx.resolved_out_abs.as_deref(),
            &ctx.endpoint,
        )?;
        return Ok(LiveStillDryRunReport {
            shot_id: req.shot_id.clone(),
            node_id: req.target_node_id.clone(),
            gpu_index: req.target_gpu_index,
            endpoint: ctx.endpoint,
            prompt: ctx.prompt,
            seed: req.seed,
            width: ctx.width,
            height: ctx.height,
            workflow_sha,
            inputs,
            workflow,
            provider: ctx.provider,
            quant_profile: None,
            upsample: false,
            set_ref_provenance: ctx.set_ref_provenance,
            object_ref_provenance: ctx.object_ref_provenance,
            ideogram_request: Some(ideo),
        });
    }
    let prepared = prepare_still_workflow(&ws_abs, req, &ctx, None)?;
    Ok(LiveStillDryRunReport {
        shot_id: req.shot_id.clone(),
        node_id: req.target_node_id.clone(),
        gpu_index: req.target_gpu_index,
        endpoint: ctx.endpoint,
        prompt: prepared.prompt,
        seed: req.seed,
        width: ctx.width,
        height: ctx.height,
        workflow_sha: prepared.workflow_sha,
        inputs: prepared.inputs,
        workflow: prepared.workflow,
        provider: ctx.provider,
        quant_profile: (ctx.provider == StillProviderKind::PImageOss).then_some(ctx.quant_profile),
        upsample: ctx.provider == StillProviderKind::PImageOss && req.upsample,
        set_ref_provenance: ctx.set_ref_provenance,
        object_ref_provenance: ctx.object_ref_provenance,
        ideogram_request: None,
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
    let ws_abs = absolutize_lexical_path(workspace_dir);
    let workspace_dir = ws_abs.as_path();
    let ctx = validate_still_preflight(workspace_dir, req, true)?;
    let endpoint = ctx.endpoint.clone();
    let prompt = ctx.prompt.clone();
    let prompt_file_ref = ctx.prompt_file_ref.clone();
    let resolved_out_abs = ctx.resolved_out_abs.clone();
    let _live_lock = WorkspaceLiveLock::try_acquire(workspace_dir)?;
    let _gpu_machine_lock = GpuMachineLock::try_acquire_for_machine(&req.target_node_id)
        .map_err(|e| e.to_string())?;
    let shot_label = req.shot_id.as_deref().unwrap_or("standalone_still");
    let out_path_key = resolved_out_abs
        .as_ref()
        .map(|p| p.display().to_string());

    let mut incoming_shas = Vec::new();
    let mut incoming_roles = Vec::new();
    if let Some(ref pf) = prompt_file_ref {
        incoming_shas.push(pf.sha256.clone());
    }
    for (idx, p) in ctx.images.iter().enumerate() {
        let abs = resolve_workspace_path(workspace_dir, &p.to_string_lossy());
        let (fref, _, _) =
            validate_and_hash_image_file(workspace_dir, &abs, &format!("--image[{idx}]"))?;
        incoming_roles.push(RoleBoundInput {
            role: format!("image:{}", idx + 1),
            path: fref.path.clone(),
            sha256: fref.sha256.clone(),
        });
        incoming_shas.push(fref.sha256);
    }
    let steps_val = ctx.provider.default_steps();
    let resume_spec = ResumeMatchSpec {
        shot_id: shot_label,
        tier: "still",
        prompt: &prompt,
        mode_kind: ctx.provider.mode_kind(),
        endpoint: &endpoint,
        seed: req.seed,
        steps: Some(steps_val),
        width: Some(ctx.width),
        height: Some(ctx.height),
        frames: None,
        input_sha256s: &incoming_shas,
        role_inputs: &incoming_roles,
        out_path: out_path_key.as_deref(),
    };

    let (server_id, workflow_sha, final_prompt, final_inputs, final_roles, uploaded_files, output_bytes, resumed_existing_job) =
        if ctx.provider == StillProviderKind::Ideogram46 {
            let (pid, wf_sha, ins, bytes) = submit_ideogram46_still(
                workspace_dir,
                shot_label,
                &ctx.images,
                &prompt,
                prompt_file_ref.as_ref(),
                &incoming_roles,
                req.mask_image.as_deref(),
                req.region_bbox,
                req.seed,
                resolved_out_abs.as_deref(),
                &endpoint,
                req.timeouts.read_timeout,
            )?;
            (pid, wf_sha, prompt, ins, incoming_roles, Vec::new(), bytes, false)
        } else {
            let mut resumed = false;
            let mut existing_job: Option<LiveGpuActiveJob> = None;
            if let Some(mut prev) = read_active_live_gpu_job(workspace_dir)? {
                let presence = check_server_still_knows_job(&prev, &endpoint, req.timeouts, &cancel)?;
                match presence {
                    ServerJobPresence::ConfirmedPresent => {
                        validate_resume_request_matches(&prev, &resume_spec)?;
                        if prev.is_submission_uncertain() {
                            prev.submission_state = SUBMISSION_STATE_CONFIRMED.to_string();
                            write_active_live_gpu_job(workspace_dir, &prev)?;
                        }
                        resumed = true;
                        existing_job = Some(prev);
                    }
                    ServerJobPresence::IndeterminatePresent => {
                        validate_resume_request_matches(&prev, &resume_spec)?;
                        resumed = true;
                        existing_job = Some(prev);
                    }
                    ServerJobPresence::ConfirmedAbsent => {
                        if prev.is_submission_uncertain() {
                            return Err(format!(
                                "fail-closed: previous live GPU submission '{}' is in '{}' state and not yet visible; keeping {LIVE_GPU_ACTIVE_REL_PATH}. Retry or --discard-active.",
                                prev.prompt_id, prev.submission_state
                            ));
                        }
                        clear_active_live_gpu_job(workspace_dir);
                    }
                }
            }
            let (sid, wf_sha, fp, fi, fr, up) = if let Some(prev) = existing_job {
                (
                    prev.prompt_id,
                    prev.workflow_sha,
                    if prev.prompt.is_empty() { prompt } else { prev.prompt },
                    prev.inputs,
                    prev.role_inputs,
                    prev.uploaded_files,
                )
            } else {
                let prepared = prepare_still_workflow(
                    workspace_dir,
                    req,
                    &ctx,
                    Some((&endpoint, &endpoint, req.timeouts, &cancel)),
                )?;
                let client_pid = mint_fresh_prompt_id(
                    "vcue_live_still",
                    &format!("{shot_label}:{}:{}", prepared.workflow_sha, req.seed),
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
                    mode_kind: ctx.provider.mode_kind().to_string(),
                    inputs: prepared.inputs.clone(),
                    guidance_used: None,
                    uploaded_files: prepared.uploaded_files.clone(),
                    steps: Some(steps_val),
                    width: Some(ctx.width),
                    height: Some(ctx.height),
                    frames: None,
                    role_inputs: prepared.role_inputs.clone(),
                    out_path: out_path_key.clone(),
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
                    extra_paths: ctx.images.clone(),
                    extra_tags: vec![shot_label.to_string()],
                    prompt_id: client_pid,
                    workflow: prepared.workflow,
                    expected_media: ExpectedMediaKind::Png,
                    timeouts: req.timeouts,
                };
                let sid = match LiveComfyAdapter::submit_prompt_classified(&adapter_req, &cancel) {
                    Ok(id) => id,
                    Err(LivePromptSubmitError::RefusedBeforeSend(e)) => {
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
                            &endpoint, &endpoint, &active_rec.prompt_id, req.timeouts,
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
                active_rec.prompt_id = sid.clone();
                active_rec.submission_state = SUBMISSION_STATE_CONFIRMED.to_string();
                write_active_live_gpu_job(workspace_dir, &active_rec)?;
                (sid, prepared.workflow_sha, prepared.prompt, prepared.inputs, prepared.role_inputs, prepared.uploaded_files)
            };
            let output = match LiveComfyAdapter::poll_and_download_classified(
                &endpoint, &endpoint, &sid, ExpectedMediaKind::Png, req.timeouts, &cancel,
            ) {
                Ok(out) => out,
                Err(LivePollError::ExecutionError(m)) | Err(LivePollError::OutputInvalid(m)) => {
                    clear_active_live_gpu_job(workspace_dir);
                    return Err(m);
                }
                Err(LivePollError::Cancelled { message, confirmed_cleared }) => {
                    if confirmed_cleared {
                        clear_active_live_gpu_job(workspace_dir);
                    }
                    return Err(message);
                }
                Err(LivePollError::Uncertain(m)) => return Err(m),
            };
            (sid, wf_sha, fp, fi, fr, up, output.bytes, resumed)
        };

    let (tmp_path, mut f) = create_unique_temp_download_file(workspace_dir, "png")?;
    let mut tmp_guard = TempFileGuard::new(tmp_path.clone());
    f.write_all(&output_bytes)
        .and_then(|()| f.sync_all())
        .map_err(|e| format!("write temp PNG {}: {e}", tmp_path.display()))?;
    let probed = match validate_live_media_file(&tmp_path, ExpectedMediaKind::Png, Some(&cancel)) {
        Ok(p) => p,
        Err(e) => {
            clear_active_live_gpu_job(workspace_dir);
            return Err(e);
        }
    };

    let recipe = Recipe {
        engine: ctx.provider.engine_id().to_string(),
        workflow_sha,
        prompt: final_prompt,
        seed: req.seed,
        inputs: final_inputs,
        role_inputs: final_roles,
    };

    let mut candidate_id = None;
    let mut approved_unchanged = true;
    let mut final_rel = String::new();
    let mut final_abs = PathBuf::new();

    if let Some(ref sid) = req.shot_id {
        let mut preserve_orphan = |reason: String| -> String {
            let saved_note = match preserve_bytes_unique(
                &workspace_dir.join("work"),
                &format!("orphan_still_{sid}"),
                "png",
                &output_bytes,
            ) {
                Ok(p) => format!("generated PNG preserved at '{}'", p.display()),
                Err(pe) => format!("failed to preserve PNG under work/: {pe}"),
            };
            let _ = fs::remove_file(&tmp_path);
            tmp_guard.disarm();
            clear_active_live_gpu_job(workspace_dir);
            format!("{reason}; {saved_note} and active job record cleared")
        };
        let _ws_lock = match WorkspaceLockGuard::acquire(workspace_dir) {
            Ok(g) => g,
            Err(e) => return Err(preserve_orphan(e)),
        };
        let (mut project, mut history) = match load_v4_workspace(workspace_dir) {
            Ok(pair) => pair,
            Err(e) => return Err(preserve_orphan(e)),
        };
        let Some(shot_now) = project.shot(sid) else {
            return Err(preserve_orphan(format!(
                "shot '{sid}' was deleted while still render ran"
            )));
        };
        let prev_approved = shot_now.approved_take_id.clone();
        let prev_approved_kf = shot_now.approved_first_frame_id.clone();

        let cand = match attach_shot_first_frame_without_undo(
            workspace_dir,
            &mut project,
            &mut history,
            sid,
            &tmp_path,
            Some(recipe),
        ) {
            Ok(c) => c,
            Err(e) => return Err(preserve_orphan(e)),
        };
        if let Err(e) = save_v4_workspace_pair_unlocked(workspace_dir, &project, &history) {
            return Err(preserve_orphan(e));
        }

        let shot_after = project.shot(sid);
        approved_unchanged = shot_after
            .map(|s| s.approved_first_frame_id == prev_approved_kf)
            .unwrap_or(false)
            && shot_after
                .map(|s| s.approved_take_id == prev_approved)
                .unwrap_or(false);
        final_rel = cand.image.path.clone();
        final_abs = workspace_dir.join(&cand.image.path);
        candidate_id = Some(cand.id);
    }

    if let Some(ref dest) = resolved_out_abs {
        let (saved_path, collided) =
            write_still_no_overwrite_or_preserve(workspace_dir, dest, &output_bytes)?;
        if collided {
            let _ = fs::remove_file(&tmp_path);
            tmp_guard.disarm();
            clear_active_live_gpu_job(workspace_dir);
            return Err(format!(
                "output path '{}' appeared while still render ran (original file untouched); generated PNG preserved at '{}'",
                dest.display(),
                saved_path.display()
            ));
        }
        if final_rel.is_empty() {
            final_rel = saved_path
                .strip_prefix(workspace_dir)
                .map(|r| r.to_string_lossy().replace('\\', "/"))
                .unwrap_or_else(|_| saved_path.to_string_lossy().replace('\\', "/"));
            final_abs = saved_path;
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
        resumed_existing_job,
        approved_first_frame_unchanged: approved_unchanged,
        uploaded_files,
        provider: ctx.provider,
        quant_profile: (ctx.provider == StillProviderKind::PImageOss).then_some(ctx.quant_profile),
        upsample: ctx.provider == StillProviderKind::PImageOss && req.upsample,
        set_ref_provenance: ctx.set_ref_provenance,
        object_ref_provenance: ctx.object_ref_provenance,
    })
}
