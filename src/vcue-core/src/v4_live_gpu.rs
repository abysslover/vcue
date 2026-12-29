//! Single-shot, explicitly user-confirmed live ComfyUI GPU generation orchestrator for `ProjectV4`.
//!
//! Enforces all live-GPU safety invariants:
//! - `ModelCatalog.allow_live_gpu` defaults to `false`; `:18191` is blocked unless explicitly
//!   opted in via `gpu_policy.json` `"approved_local_endpoint": "http://127.0.0.1:18191"` and
//!   bound strictly to local nodes (`"local"` / `"local_a6000"`). Remote nodes permit ONLY
//!   `"approved_endpoint"`.
//! - Strictly ONE explicit user-clicked job at a time per workspace (`flock` + in-process lock +
//!   `work/live_gpu_active.json`), preserving `work/live_gpu_active.json` across ALL uncertain
//!   failures (P0-A), with fail-closed resume and targeted `/queue` + `/interrupt {"prompt_id"}`
//!   cancellation (P0-B).
//! - Permanent fail-closed refusal of reserved GPUs (`vcue_model::validate_live_gpu_target`) and
//!   `gen_08` (original + canonicalized symlink paths across workspace, guidance, audio, sheets,
//!   blocking passes, plus final serialized JSON re-scan).
//! - Production external workflow template requirement (P1-1), accurate `LoadImage` graph-wiring
//!   reporting for `guidance_used` (P1-2), and full request metadata persistence/validation on
//!   resume (P1-3).
//! - Reload-merge-save under workspace mutation lock on completion so concurrent edits during
//!   render survive 100%, and frame-count mismatch protection keeps `selected_take_id` &
//!   `approved_take_id` safe.

use crate::v4_live_gpu_film::{
    collect_film_guard_paths, compute_incoming_resume_fingerprint, prepare_film_workflow,
    resolve_request_prompt,
};
use crate::v4_live_gpu_lock::{
    check_server_still_knows_job, clear_active_live_gpu_job, create_unique_temp_download_file,
    clear_active_live_gpu_job_and_preserve_orphan, mint_fresh_prompt_id, read_active_live_gpu_job,
    validate_resume_request_matches, write_active_live_gpu_job, LiveGpuActiveJob, ResumeMatchSpec,
    ServerJobPresence, TempFileGuard, WorkspaceLiveLock, SUBMISSION_STATE_CONFIRMED,
    SUBMISSION_STATE_UNCERTAIN,
};
use crate::v4_live_gpu_workflow::{
    collect_all_shot_guard_paths, prepare_and_upload_live_workflow, resolve_workflow_template_path,
};
use crate::v4_pipeline_backends::{
    load_or_default_catalog, resolve_workspace_path, slugify_id,
};
use crate::v4_workflow::{load_v4_workspace, save_v4_workspace_pair_unlocked};
use crate::v4_workspace_merge::WorkspaceLockGuard;
use serde::{Deserialize, Serialize};
use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use vcue_job::time::now_rfc3339;
use vcue_job::{
    resolve_live_gpu_endpoint_for_node, validate_no_forbidden_episode, validate_no_reserved_gpu,
    ExpectedMediaKind, GpuMachineLock, LiveComfyAdapter, LiveComfySubmitRequest, LiveGpuTimeouts,
    LivePollError, LivePromptSubmitError, ModelStage,
};
use vcue_model::{
    load_json, sha256_file, ComputeClusterConfig, FileRef, GpuRole, QualityTier, Recipe, Take,
    TakeOrigin,
};

pub use crate::v4_live_gpu_film::{
    dry_run_single_live_gpu_job, LiveGpuDryRunReport, LiveGpuFilmInputs,
};
pub use crate::v4_live_gpu_lock::{
    cancel_active_live_gpu_job, discard_active_live_gpu_record,
    read_active_live_gpu_job as inspect_active_live_gpu_job, validate_live_media_file,
    LiveGpuActiveJob as ActiveLiveGpuJob, LiveGpuCancelReport, ProbedLiveMedia,
    LIVE_GPU_ACTIVE_REL_PATH, SUBMISSION_STATE_CONFIRMED as LIVE_GPU_SUBMISSION_CONFIRMED,
    SUBMISSION_STATE_UNCERTAIN as LIVE_GPU_SUBMISSION_UNCERTAIN,
};
pub use crate::v4_live_gpu_workflow::{
    is_load_image_wired_in_workflow, validate_workflow_template_requirement,
};

/// Render mode for a single explicit user-clicked live GPU generation.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "mode", rename_all = "snake_case")]
pub enum LiveGpuRenderMode {
    /// Single-shot Draft (or configured tier) text/sheet-conditioned video generation.
    ShotVideo,
    /// Single-shot 2D animatic (MP4) or keyframe (PNG) guided I2V/V2V video generation.
    GuidedI2vOrV2v { guidance_path: PathBuf },
    /// MiniMax H3 film graph builder (`comfy.py::film()`) with dynamic inputs.
    FilmGraph(LiveGpuFilmInputs),
}

impl LiveGpuRenderMode {
    pub fn kind_str(&self) -> &'static str {
        match self {
            Self::ShotVideo => "shot_video",
            Self::GuidedI2vOrV2v { .. } => "guided_i2v_or_v2v",
            Self::FilmGraph(_) => "film_graph",
        }
    }
}

/// Request for strictly ONE explicit user-clicked live GPU job.
#[derive(Debug, Clone)]
pub struct SingleLiveGpuJobRequest {
    pub shot_id: String,
    pub tier: QualityTier,
    pub mode: LiveGpuRenderMode,
    pub prompt_override: Option<String>,
    pub prompt_file: Option<PathBuf>,
    pub negative_prompt_extra: Vec<String>,
    pub seed: Option<u64>,
    pub steps_override: Option<u32>,
    pub width_override: Option<u32>,
    pub height_override: Option<u32>,
    pub workflow_template_path: Option<PathBuf>,
    pub require_external_workflow_template: bool,
    pub target_endpoint: String,
    pub approved_endpoint: String,
    pub target_node_id: String,
    pub target_gpu_index: u32,
    pub target_gpu_role: GpuRole,
    pub episode_id: Option<String>,
    pub explicit_user_confirmed: bool,
    pub timeouts: LiveGpuTimeouts,
}

impl SingleLiveGpuJobRequest {
    /// Creates a safe default request for a single shot Draft render with
    /// `explicit_user_confirmed = false`. Endpoints default to empty so production resolves
    /// strictly from `gpu_policy.json` `"approved_endpoint"` (never `:18191`).
    pub fn draft_shot(shot_id: impl Into<String>) -> Self {
        Self {
            shot_id: shot_id.into(),
            tier: QualityTier::Draft,
            mode: LiveGpuRenderMode::ShotVideo,
            prompt_override: None,
            prompt_file: None,
            negative_prompt_extra: Vec::new(),
            seed: None,
            steps_override: None,
            width_override: None,
            height_override: None,
            workflow_template_path: None,
            require_external_workflow_template: cfg!(not(feature = "test-loopback")),
            target_endpoint: String::new(),
            approved_endpoint: String::new(),
            target_node_id: "gpu1".to_string(),
            target_gpu_index: 0,
            target_gpu_role: GpuRole::General,
            episode_id: None,
            explicit_user_confirmed: false,
            timeouts: LiveGpuTimeouts::from_env(),
        }
    }

    /// Creates a safe default request for a single 2D animatic / keyframe guided I2V/V2V render.
    pub fn guided_shot(shot_id: impl Into<String>, guidance_path: impl Into<PathBuf>) -> Self {
        let mut req = Self::draft_shot(shot_id);
        req.mode = LiveGpuRenderMode::GuidedI2vOrV2v {
            guidance_path: guidance_path.into(),
        };
        req
    }

    /// Creates a safe default request for a MiniMax H3 `film()` graph builder render.
    pub fn film_shot(shot_id: impl Into<String>, film: LiveGpuFilmInputs) -> Self {
        let mut req = Self::draft_shot(shot_id);
        req.prompt_file = film.prompt_file.clone();
        req.mode = LiveGpuRenderMode::FilmGraph(film);
        req.require_external_workflow_template = false;
        req
    }

    pub fn with_explicit_user_click(mut self) -> Self {
        self.explicit_user_confirmed = true;
        self
    }

    /// Sets BOTH `approved_endpoint` and `target_endpoint` (still subject to permanent `:18191`
    /// block and `gpu_policy.json` `"approved_endpoint"` enforcement).
    pub fn with_approved_endpoint(mut self, endpoint: impl Into<String>) -> Self {
        let ep = endpoint.into();
        self.approved_endpoint = ep.clone();
        self.target_endpoint = ep;
        self
    }
}

/// Structured result returned after a successful single live GPU render and atomic registration.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LiveGpuSubmitReport {
    pub shot_id: String,
    pub take_id: String,
    pub video_rel_path: String,
    pub video_abs_path: PathBuf,
    pub sha256: String,
    pub prompt_id: String,
    pub resumed_existing_job: bool,
    pub frame_count: u32,
    pub expected_frame_count: u32,
    pub frame_count_mismatch: bool,
    pub selected_take_updated: bool,
    pub warning: Option<String>,
    pub width: u32,
    pub height: u32,
    pub approved_take_id_unchanged: bool,
    pub guidance_used: Option<FileRef>,
    pub uploaded_files: Vec<String>,
    pub tier: QualityTier,
}

fn parse_tier_str(raw: &str) -> Option<QualityTier> {
    match raw.trim().to_ascii_lowercase().as_str() {
        "draft" => Some(QualityTier::Draft),
        "standard" => Some(QualityTier::Standard),
        "highlight" => Some(QualityTier::Highlight),
        _ => None,
    }
}

/// Executes strictly ONE explicit user-clicked live ComfyUI GPU job for a single shot.
/// Enforces per-workspace concurrency locking, fail-closed timeout/error resume, targeted cancel,
/// real `/upload/image`, standard ComfyUI nodes, reload-merge-save (preserving concurrent edits),
/// and frame-count mismatch safety.
pub fn submit_single_live_gpu_job(
    workspace_dir: &Path,
    req: &SingleLiveGpuJobRequest,
    cancel: Arc<AtomicBool>,
) -> Result<LiveGpuSubmitReport, String> {
    if cancel.load(Ordering::SeqCst) {
        return Err("live GPU submission cancelled before start".to_string());
    }
    if !req.explicit_user_confirmed {
        return Err(
            "live GPU submission refused: explicit single-click user confirmation required"
                .to_string(),
        );
    }

    // 1. Catalog & allow_live_gpu=false gate BEFORE acquiring locks or opening sockets
    let catalog = load_or_default_catalog(workspace_dir)?;
    if !catalog.allow_live_gpu {
        return Err(
            "live GPU submission refused: ModelCatalog.allow_live_gpu is false".to_string(),
        );
    }

    // 2. Permanent fail-closed reserved GPU + cluster check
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

    // 3. Approved loopback endpoint validation BEFORE socket open (policy-gated :18191)
    let effective_endpoint = resolve_live_gpu_endpoint_for_node(
        &req.target_node_id,
        &req.target_endpoint,
        &req.approved_endpoint,
    )
    .map_err(|e| e.to_string())?;

    // 4. Read-only snapshot for pre-flight validation & workflow assembly (NEVER saved back!)
    let (project_ro, _history_ro) = load_v4_workspace(workspace_dir)?;
    let shot_ro = project_ro
        .shot(&req.shot_id)
        .ok_or_else(|| format!("unknown shot_id '{}'", req.shot_id))?
        .clone();

    let guidance_abs_opt = match &req.mode {
        LiveGpuRenderMode::GuidedI2vOrV2v { guidance_path } => {
            let rel_or_abs = guidance_path.to_string_lossy();
            Some(resolve_workspace_path(workspace_dir, &rel_or_abs))
        }
        _ => None,
    };
    let template_abs_opt =
        resolve_workflow_template_path(workspace_dir, req.workflow_template_path.as_deref());
    let is_film_mode = matches!(req.mode, LiveGpuRenderMode::FilmGraph(_));
    if (req.steps_override.is_some() || req.width_override.is_some() || req.height_override.is_some()) && !is_film_mode {
        return Err("--steps/--width/--height cannot be used with external --workflow-template or non-film mode".to_string());
    }
    let require_external_template =
        !is_film_mode && (cfg!(not(feature = "test-loopback")) || req.require_external_workflow_template);

    let (incoming_prompt, prompt_file_ref) =
        resolve_request_prompt(workspace_dir, &shot_ro, req)?;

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
            incoming_prompt.as_str(),
        ],
    )
    .map_err(|e| e.to_string())?;

    if !is_film_mode {
        validate_workflow_template_requirement(template_abs_opt.as_deref(), require_external_template)?;
    }

    let profile = catalog
        .profile(ModelStage::VideoShot, req.tier)
        .ok_or_else(|| format!("missing VideoShot model profile for tier '{}'", req.tier.as_str()))?;

    let _live_lock = WorkspaceLiveLock::try_acquire(workspace_dir)?;
    let _gpu_machine_lock = GpuMachineLock::try_acquire_for_machine(&req.target_node_id)
        .map_err(|e| e.to_string())?;

    let incoming_tier = req.tier.as_str();
    let incoming_mode_kind = req.mode.kind_str();
    let incoming_fp = compute_incoming_resume_fingerprint(
        workspace_dir,
        &project_ro,
        &shot_ro,
        profile,
        req,
        prompt_file_ref.as_ref(),
        guidance_abs_opt.as_deref(),
        template_abs_opt.as_deref(),
    )?;
    let resume_spec = ResumeMatchSpec {
        shot_id: &req.shot_id,
        tier: incoming_tier,
        prompt: &incoming_prompt,
        mode_kind: incoming_mode_kind,
        endpoint: &effective_endpoint,
        seed: incoming_fp.seed,
        steps: Some(incoming_fp.steps),
        width: Some(incoming_fp.width),
        height: Some(incoming_fp.height),
        frames: Some(incoming_fp.frames),
        input_sha256s: &incoming_fp.input_sha256s,
        role_inputs: &incoming_fp.role_inputs,
        out_path: None,
    };

    let mut resumed_existing_job = false;
    let mut existing_job_to_resume: Option<LiveGpuActiveJob> = None;
    if let Some(mut prev) = read_active_live_gpu_job(workspace_dir)? {
        let presence = check_server_still_knows_job(
            &prev,
            &effective_endpoint,
            req.timeouts,
            &cancel,
        )?;
        match presence {
            ServerJobPresence::ConfirmedPresent => {
                validate_resume_request_matches(&prev, &resume_spec)?;
                if prev.is_submission_uncertain() {
                    prev.submission_state = SUBMISSION_STATE_CONFIRMED.to_string();
                    write_active_live_gpu_job(workspace_dir, &prev)?;
                }
                resumed_existing_job = true;
                existing_job_to_resume = Some(prev);
            }
            ServerJobPresence::IndeterminatePresent => {
                validate_resume_request_matches(&prev, &resume_spec)?;
                resumed_existing_job = true;
                existing_job_to_resume = Some(prev);
            }
            ServerJobPresence::ConfirmedAbsent => {
                if prev.is_submission_uncertain() {
                    return Err(format!(
                        "fail-closed: previous live GPU submission '{}' for shot '{}' is in '{}' state and not yet visible in /queue or /history (a delayed POST /prompt may still arrive); keeping {LIVE_GPU_ACTIVE_REL_PATH} and refusing duplicate submission. Retry collecting the previous job or explicitly discard the record (--discard-active) / 이전 작업 결과를 다시 확인하거나 서버가 유휴 상태임을 확인한 뒤 기록 폐기(--discard-active)를 실행하십시오.",
                        prev.prompt_id, prev.shot_id, prev.submission_state
                    ));
                }
                // Submission was previously confirmed AND valid /queue (first) + /history (second)
                // both confirm absence -> safe to clear stale record.
                clear_active_live_gpu_job(workspace_dir);
            }
        }
    }

    // 7. Either resume polling existing prompt_id OR upload media + record active + POST /prompt
    let (
        server_prompt_id,
        tier_used,
        payload_sha256,
        prompt_text,
        seed_used,
        inputs_used,
        role_inputs_used,
        guidance_used,
        uploaded_files,
    ) = if let Some(prev) = existing_job_to_resume {
        let orig_tier = parse_tier_str(&prev.tier).unwrap_or(req.tier);
        let orig_prompt = if prev.prompt.is_empty() {
            incoming_prompt
        } else {
            prev.prompt
        };
        (
            prev.prompt_id,
            orig_tier,
            prev.workflow_sha,
            orig_prompt,
            prev.seed,
            prev.inputs,
            prev.role_inputs,
            prev.guidance_used,
            prev.uploaded_files,
        )
    } else {
        let prepared = match &req.mode {
            LiveGpuRenderMode::FilmGraph(film) => prepare_film_workflow(
                workspace_dir,
                &project_ro,
                &shot_ro,
                profile,
                req.tier,
                incoming_prompt.clone(),
                prompt_file_ref.clone(),
                req.seed,
                req.steps_override,
                req.width_override,
                req.height_override,
                film,
                Some((
                    &effective_endpoint,
                    &effective_endpoint,
                    req.timeouts,
                    &cancel,
                )),
            )?,
            _ => prepare_and_upload_live_workflow(
                workspace_dir,
                &project_ro,
                &shot_ro,
                profile,
                req.tier,
                Some(incoming_prompt.as_str()),
                prompt_file_ref,
                &req.negative_prompt_extra,
                req.seed,
                guidance_abs_opt.as_deref(),
                template_abs_opt.as_deref(),
                require_external_template,
                &effective_endpoint,
                &effective_endpoint,
                req.timeouts,
                &cancel,
            )?,
        };

        let client_prompt_id = mint_fresh_prompt_id(
            "vcue_live_single",
            &format!(
                "{}:{}:{}",
                project_ro.chapter.id, shot_ro.id, prepared.payload_sha256
            ),
        );

        // P0-A + P1-3 + R9 (`h1`): Persist full active job record BEFORE sending POST /prompt
        // with `submission_state = "submission_uncertain"`.
        let mut active_rec = LiveGpuActiveJob {
            prompt_id: client_prompt_id.clone(),
            shot_id: shot_ro.id.clone(),
            tier: req.tier.as_str().to_string(),
            endpoint: effective_endpoint.clone(),
            started_at: now_rfc3339(),
            pid: std::process::id(),
            submission_state: SUBMISSION_STATE_UNCERTAIN.to_string(),
            prompt: prepared.prompt.clone(),
            seed: prepared.seed,
            workflow_sha: prepared.payload_sha256.clone(),
            mode_kind: incoming_mode_kind.to_string(),
            inputs: prepared.inputs.clone(),
            guidance_used: prepared.guidance_used.clone(),
            uploaded_files: prepared.uploaded_files.clone(),
            steps: Some(incoming_fp.steps),
            width: Some(incoming_fp.width),
            height: Some(incoming_fp.height),
            frames: Some(incoming_fp.frames),
            role_inputs: prepared.role_inputs.clone(),
            out_path: None,
        };
        write_active_live_gpu_job(workspace_dir, &active_rec)?;

        let adapter_req = LiveComfySubmitRequest {
            endpoint_url: effective_endpoint.clone(),
            approved_endpoint: effective_endpoint.clone(),
            allow_live_gpu: catalog.allow_live_gpu,
            explicit_user_confirmed: req.explicit_user_confirmed,
            target_node_id: req.target_node_id.clone(),
            target_gpu_index: req.target_gpu_index,
            target_gpu_role: req.target_gpu_role,
            episode_or_chapter_id: project_ro.chapter.id.clone(),
            project_title: project_ro.chapter.title.clone(),
            workspace_path: workspace_dir.to_path_buf(),
            guidance_path: guidance_abs_opt.clone(),
            extra_paths: guard_paths,
            extra_tags: vec![
                episode_tag.to_string(),
                req.shot_id.clone(),
                shot_ro.title.clone(),
                shot_ro.direction.clone(),
                prompt_override_tag.to_string(),
            ],
            prompt_id: client_prompt_id,
            workflow: prepared.workflow,
            expected_media: ExpectedMediaKind::Mp4,
            timeouts: req.timeouts,
        };
        let server_id = match LiveComfyAdapter::submit_prompt_classified(&adapter_req, &cancel) {
            Ok(id) => id,
            Err(LivePromptSubmitError::RefusedBeforeSend(e)) => {
                clear_active_live_gpu_job(workspace_dir);
                return Err(e.to_string());
            }
            Err(LivePromptSubmitError::ConnectFailed(message)) => {
                // Pre-send TCP connect failed (0 HTTP bytes reached server) -> clear active record
                // so an offline server does NOT permanently wedge the workspace!
                clear_active_live_gpu_job(workspace_dir);
                return Err(message);
            }
            Err(LivePromptSubmitError::ClientRejected { message, .. }) => {
                // Explicit HTTP 4xx rejection: server did NOT queue job -> safe to clear
                clear_active_live_gpu_job(workspace_dir);
                return Err(message);
            }
            Err(LivePromptSubmitError::CancelledInFlight(message)) => {
                // P0-A (f6): Immediately send targeted /queue delete + /interrupt {"prompt_id": ...}!
                // Clear work/live_gpu_active.json ONLY if server confirmed job is gone!
                let confirmed = LiveComfyAdapter::cancel_prompt_after_inflight_post(
                    &effective_endpoint,
                    &effective_endpoint,
                    &active_rec.prompt_id,
                    req.timeouts,
                )
                .map(|(_, ok)| ok)
                .unwrap_or(false);
                if confirmed {
                    clear_active_live_gpu_job(workspace_dir);
                }
                return Err(message);
            }
            Err(LivePromptSubmitError::Uncertain(e)) => {
                // P0-A (f1 + h1): Post-send timeout / 5xx / transport I/O error -> KEEP
                // work/live_gpu_active.json with submission_state="submission_uncertain"!
                return Err(format!(
                    "POST /prompt uncertain failure (kept {LIVE_GPU_ACTIVE_REL_PATH} as {SUBMISSION_STATE_UNCERTAIN}): {e}"
                ));
            }
        };
        active_rec.prompt_id = server_id.clone();
        active_rec.submission_state = SUBMISSION_STATE_CONFIRMED.to_string();
        write_active_live_gpu_job(workspace_dir, &active_rec)?;
        (
            server_id,
            req.tier,
            prepared.payload_sha256,
            prepared.prompt,
            prepared.seed,
            prepared.inputs,
            prepared.role_inputs,
            prepared.guidance_used,
            prepared.uploaded_files,
        )
    };

    // 8. Poll server_prompt_id until ready, then download & verify container bytes.
    //    P0-A: Clear work/live_gpu_active.json ONLY on confirmed execution error, confirmed
    //    output invalid on completed job, or server-confirmed cancellation!
    //    KEEP work/live_gpu_active.json on ALL uncertain errors (timeout, 5xx, transport I/O)!
    let output = match LiveComfyAdapter::poll_and_download_classified(
        &effective_endpoint,
        &effective_endpoint,
        &server_prompt_id,
        ExpectedMediaKind::Mp4,
        req.timeouts,
        &cancel,
    ) {
        Ok(out) => out,
        Err(LivePollError::ExecutionError(msg)) | Err(LivePollError::OutputInvalid(msg)) => {
            clear_active_live_gpu_job(workspace_dir);
            return Err(msg);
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
        Err(LivePollError::Uncertain(msg)) => {
            return Err(msg);
        }
    };

    // 9. Stage to RAII-cleaned temp file + verify with ffprobe BEFORE touching project state
    let (tmp_path, mut f) = create_unique_temp_download_file(workspace_dir, "mp4")?;
    let mut tmp_guard = TempFileGuard::new(tmp_path.clone());
    {
        f.write_all(&output.bytes)
            .and_then(|()| f.sync_all())
            .map_err(|e| format!("write temp download {}: {e}", tmp_path.display()))?;
    }
    let staged_sha = sha256_file(&tmp_path)
        .map_err(|e| format!("sha256 temp download {}: {e}", tmp_path.display()))?;
    if staged_sha != output.verified.sha256 {
        clear_active_live_gpu_job(workspace_dir);
        return Err("post-write SHA-256 mismatch on staged live GPU download".to_string());
    }
    let probed = match validate_live_media_file(&tmp_path, ExpectedMediaKind::Mp4, Some(&cancel)) {
        Ok(p) => p,
        Err(e) => {
            clear_active_live_gpu_job(workspace_dir);
            return Err(e);
        }
    };
    if cancel.load(Ordering::SeqCst) {
        clear_active_live_gpu_job(workspace_dir);
        return Err("live GPU submission cancelled before commit".to_string());
    }

    // 10. Acquire unified workspace lock (`work/.vcue_workspace.lock`, OS flock + in-proc Mutex),
    //     RELOAD latest vcue_project.json + vcue_history.json, merge ONLY the new Take
    //     (+ conditional selected_take_id when frame count matches), push Undo snapshot of the
    //     latest state, and atomically save via `save_v4_workspace_pair_unlocked` (no self-deadlock!).
    let _ws_lock = WorkspaceLockGuard::acquire(workspace_dir).map_err(|e| {
        clear_active_live_gpu_job_and_preserve_orphan(workspace_dir, &format!("orphan_film_{}", req.shot_id), "mp4", &output.bytes, &tmp_path, &mut tmp_guard, e)
    })?;
    let (mut project, mut history) = load_v4_workspace(workspace_dir).map_err(|e| {
        clear_active_live_gpu_job_and_preserve_orphan(workspace_dir, &format!("orphan_film_{}", req.shot_id), "mp4", &output.bytes, &tmp_path, &mut tmp_guard, e)
    })?;
    let shot_latest = project
        .shot(&req.shot_id)
        .ok_or_else(|| {
            clear_active_live_gpu_job_and_preserve_orphan(
                workspace_dir, &format!("orphan_film_{}", req.shot_id), "mp4", &output.bytes,
                &tmp_path, &mut tmp_guard, format!("shot '{}' was deleted while live GPU render ran", req.shot_id),
            )
        })?
        .clone();

    let prev_approved = shot_latest.approved_take_id.clone();
    let expected_frame_count = shot_latest.duration_frames;
    let frame_count_mismatch = probed.frame_count != expected_frame_count;

    let shot_slug = slugify_id(&shot_latest.id);
    let (video_rel_path, video_abs_path) = loop {
        let seq = history.allocate_asset_seq();
        let rel = format!(
            "media/takes/{shot_slug}_live_{}_{seq:04}.mp4",
            tier_used.as_str()
        );
        let abs = workspace_dir.join(&rel);
        if !abs.exists() {
            break (rel, abs);
        }
    };
    let take_id = loop {
        let seq = history.allocate_take_seq(&project);
        let candidate = format!("take_{shot_slug}_live_{}_{seq:04}", tier_used.as_str());
        if project.take(&candidate).is_none() {
            break candidate;
        }
    };

    if let Some(parent) = video_abs_path.parent() {
        fs::create_dir_all(parent)
            .map_err(|e| format!("create takes dir {}: {e}", parent.display()))?;
    }
    fs::rename(&tmp_path, &video_abs_path).map_err(|e| {
        format!(
            "atomic move {} -> {} failed: {e}",
            tmp_path.display(),
            video_abs_path.display()
        )
    })?;
    tmp_guard.disarm();

    let final_sha = match sha256_file(&video_abs_path) {
        Ok(h) if h == probed.sha256 => h,
        Ok(_) => {
            let _ = fs::remove_file(&video_abs_path);
            clear_active_live_gpu_job(workspace_dir);
            return Err("final take SHA-256 mismatch after atomic move".to_string());
        }
        Err(e) => {
            let _ = fs::remove_file(&video_abs_path);
            clear_active_live_gpu_job(workspace_dir);
            return Err(format!("sha256 {}: {e}", video_abs_path.display()));
        }
    };

    let recipe_engine = match &req.mode {
        LiveGpuRenderMode::FilmGraph(f) => vcue_job::film_recipe_engine(f.guide_video.is_some() || !f.ref_images.is_empty()).to_string(),
        _ => format!("comfyui:{}", catalog.profile(ModelStage::VideoShot, tier_used).map(|p| p.model_id.as_str()).unwrap_or(profile.model_id.as_str())),
    };

    let take = Take {
        id: take_id.clone(),
        shot_id: shot_latest.id.clone(),
        origin: TakeOrigin::Generated,
        video: FileRef {
            path: video_rel_path.clone(),
            sha256: final_sha.clone(),
        },
        in_frame: 0,
        frame_count: probed.frame_count.max(1),
        parent_take_id: None,
        repair_id: None,
        recipe: Some(Recipe {
            engine: recipe_engine,
            workflow_sha: payload_sha256,
            prompt: prompt_text,
            seed: seed_used,
            steps: is_film_mode.then_some(incoming_fp.steps),
            inputs: inputs_used,
            role_inputs: role_inputs_used,
        }),
        quality_tier: Some(tier_used),
        first_frame_sha256: None,
    };
    if let Err(e) = project.append_take(take) {
        let _ = fs::remove_file(&video_abs_path);
        clear_active_live_gpu_job(workspace_dir);
        return Err(format!("append live GPU take '{take_id}': {e}"));
    }

    let mut selected_take_updated = false;
    let warning = if frame_count_mismatch {
        Some(format!(
            "frame count mismatch: downloaded MP4 has {}f, expected {}f for shot '{}'; registered candidate '{}' without changing selected_take_id",
            probed.frame_count, expected_frame_count, shot_latest.id, take_id
        ))
    } else {
        if let Some(shot_mut) = project.shot_mut(&shot_latest.id) {
            shot_mut.selected_take_id = Some(take_id.clone());
            selected_take_updated = true;
            // Safety invariant: NEVER modify approved_take_id until human reviews!
        }
        None
    };

    if let Err(e) = save_v4_workspace_pair_unlocked(workspace_dir, &project, &history) {
        let _ = fs::remove_file(&video_abs_path);
        clear_active_live_gpu_job(workspace_dir);
        return Err(e);
    }
    clear_active_live_gpu_job(workspace_dir);

    let approved_take_id_unchanged = project
        .shot(&shot_latest.id)
        .map(|s| s.approved_take_id == prev_approved)
        .unwrap_or(false);

    Ok(LiveGpuSubmitReport {
        shot_id: shot_latest.id,
        take_id,
        video_rel_path,
        video_abs_path,
        sha256: final_sha,
        prompt_id: server_prompt_id,
        resumed_existing_job,
        frame_count: probed.frame_count,
        expected_frame_count,
        frame_count_mismatch,
        selected_take_updated,
        warning,
        width: probed.width,
        height: probed.height,
        approved_take_id_unchanged,
        guidance_used,
        uploaded_files,
        tier: tier_used,
    })
}
