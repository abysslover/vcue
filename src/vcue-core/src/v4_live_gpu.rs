//! Single-shot, explicitly user-confirmed live ComfyUI GPU generation orchestrator for `ProjectV4`.
//!
//! Enforces all live-GPU safety invariants:
//! - `ModelCatalog.allow_live_gpu` defaults to `false`; production builds permit ONLY exact
//!   `http://127.0.0.1:18191`.
//! - Strictly ONE explicit user-clicked job at a time per workspace (`flock` + in-process lock +
//!   `work/live_gpu_active.json`), with resumable polling on timeout and targeted `/queue` +
//!   `/interrupt` cancellation.
//! - Permanent fail-closed refusal of reserved GPUs (`vcue_model::validate_live_gpu_target`) and
//!   `gen_08` (original + canonicalized symlink paths across workspace, guidance, audio, sheets,
//!   blocking passes, plus final serialized JSON re-scan).
//! - Real standard ComfyUI API nodes (`CheckpointLoaderSimple`, `CLIPTextEncode`,
//!   `EmptyLatentImage`, `LoadImage`, `KSampler`, `VAEDecode`, `CreateVideo`, `SaveVideo`) +
//!   real `POST /upload/image` + optional external workflow template substitution.
//! - Reload-merge-save under workspace mutation lock on completion so concurrent edits during
//!   render survive 100%, and frame-count mismatch protection keeps `selected_take_id` &
//!   `approved_take_id` safe.

use crate::v4_live_gpu_lock::{
    clear_active_live_gpu_job, read_active_live_gpu_job, write_active_live_gpu_job,
    LiveGpuActiveJob, WorkspaceLiveLock, WorkspaceMutationLock,
};
use crate::v4_live_gpu_workflow::{
    collect_all_shot_guard_paths, prepare_and_upload_live_workflow,
    resolve_workflow_template_path,
};
use crate::v4_pipeline_backends::{
    load_or_default_catalog, resolve_workspace_path, slugify_id,
};
use crate::v4_workflow::{load_v4_workspace, save_v4_workspace_pair};
use serde::{Deserialize, Serialize};
use std::fs::{self, File};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::{SystemTime, UNIX_EPOCH};
use vcue_audio::read_wav_header;
use vcue_job::crypto::{uuid_v5, VCUE_JOB_NAMESPACE};
use vcue_job::time::now_rfc3339;
use vcue_job::{
    validate_approved_live_endpoint, validate_downloaded_media, validate_no_forbidden_episode,
    validate_no_reserved_gpu, ExpectedMediaKind, LiveCancelOutcome, LiveComfyAdapter,
    LiveComfySubmitRequest, LiveGpuTimeouts, ModelStage, DEFAULT_APPROVED_COMFYUI_ENDPOINT,
};
use vcue_model::{
    load_json, sha256_file, ComputeClusterConfig, FileRef, GpuRole, QualityTier, Recipe, Take,
    TakeOrigin,
};
use vcue_splice::{check_cancelled, find_ffmpeg_bin, probe_video_info_cancellable};

pub use crate::v4_live_gpu_lock::{
    read_active_live_gpu_job as inspect_active_live_gpu_job, LiveGpuActiveJob as ActiveLiveGpuJob,
    LIVE_GPU_ACTIVE_REL_PATH,
};

/// Render mode for a single explicit user-clicked live GPU generation.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "mode", rename_all = "snake_case")]
pub enum LiveGpuRenderMode {
    /// Single-shot Draft (or configured tier) text/sheet-conditioned video generation.
    ShotVideo,
    /// Single-shot 2D animatic (MP4) or keyframe (PNG) guided I2V/V2V video generation.
    GuidedI2vOrV2v { guidance_path: PathBuf },
}

/// Request for strictly ONE explicit user-clicked live GPU job.
#[derive(Debug, Clone)]
pub struct SingleLiveGpuJobRequest {
    pub shot_id: String,
    pub tier: QualityTier,
    pub mode: LiveGpuRenderMode,
    pub prompt_override: Option<String>,
    pub negative_prompt_extra: Vec<String>,
    pub seed: Option<u64>,
    pub workflow_template_path: Option<PathBuf>,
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
    /// Creates a safe default request for a single shot Draft render targeting the single
    /// approved local endpoint (`http://127.0.0.1:18191`) with `explicit_user_confirmed = false`.
    pub fn draft_shot(shot_id: impl Into<String>) -> Self {
        Self {
            shot_id: shot_id.into(),
            tier: QualityTier::Draft,
            mode: LiveGpuRenderMode::ShotVideo,
            prompt_override: None,
            negative_prompt_extra: Vec::new(),
            seed: None,
            workflow_template_path: None,
            target_endpoint: DEFAULT_APPROVED_COMFYUI_ENDPOINT.to_string(),
            approved_endpoint: DEFAULT_APPROVED_COMFYUI_ENDPOINT.to_string(),
            target_node_id: "local_a6000".to_string(),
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

    pub fn with_explicit_user_click(mut self) -> Self {
        self.explicit_user_confirmed = true;
        self
    }

    /// Sets BOTH `approved_endpoint` and `target_endpoint` (honored in tests with
    /// `test-loopback`; production builds still enforce exact `:18191`).
    pub fn with_approved_endpoint(mut self, endpoint: impl Into<String>) -> Self {
        let ep = endpoint.into();
        self.approved_endpoint = ep.clone();
        self.target_endpoint = ep;
        self
    }
}

/// Validated on-disk media properties produced by [`validate_live_media_file`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProbedLiveMedia {
    pub format: String,
    pub width: u32,
    pub height: u32,
    pub frame_count: u32,
    pub sha256: String,
    pub byte_len: u64,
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

/// Structured result returned by [`cancel_active_live_gpu_job`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LiveGpuCancelReport {
    pub had_active_job: bool,
    pub prompt_id: Option<String>,
    pub outcome: Option<LiveCancelOutcome>,
}

struct TempFileGuard {
    path: PathBuf,
    armed: bool,
}

impl TempFileGuard {
    fn new(path: PathBuf) -> Self {
        Self { path, armed: true }
    }

    fn disarm(&mut self) {
        self.armed = false;
    }
}

impl Drop for TempFileGuard {
    fn drop(&mut self) {
        if self.armed {
            let _ = fs::remove_file(&self.path);
        }
    }
}

/// Validates a downloaded media file on disk (MP4 via pure-Rust container check + `ffprobe`,
/// PNG via signature + IHDR + IEND, WAV via RIFF/WAVE + `read_wav_header`).
pub fn validate_live_media_file(
    path: &Path,
    expected: ExpectedMediaKind,
    cancel: Option<&AtomicBool>,
) -> Result<ProbedLiveMedia, String> {
    check_cancelled(cancel).map_err(|e| format!("live GPU validation cancelled: {e}"))?;
    let meta = fs::metadata(path)
        .map_err(|e| format!("stat downloaded media {}: {e}", path.display()))?;
    if meta.len() == 0 {
        return Err(format!(
            "downloaded media is empty (0 bytes): {}",
            path.display()
        ));
    }
    let bytes = fs::read(path)
        .map_err(|e| format!("read downloaded media {}: {e}", path.display()))?;
    let verified = validate_downloaded_media(&bytes, expected)
        .map_err(|e| format!("media container check failed: {e}"))?;

    match expected {
        ExpectedMediaKind::Mp4 => {
            let ffmpeg = find_ffmpeg_bin().map_err(|e| format!("locate ffmpeg/ffprobe: {e}"))?;
            let probed = probe_video_info_cancellable(&ffmpeg, path, cancel)
                .map_err(|e| format!("ffprobe video verification failed: {e}"))?;
            if probed.width == 0 || probed.height == 0 || probed.frame_count == 0 {
                return Err(format!(
                    "ffprobe reported invalid video stream ({}x{}, {} frames)",
                    probed.width, probed.height, probed.frame_count
                ));
            }
            Ok(ProbedLiveMedia {
                format: "mp4".to_string(),
                width: probed.width,
                height: probed.height,
                frame_count: probed.frame_count,
                sha256: verified.sha256,
                byte_len: meta.len(),
            })
        }
        ExpectedMediaKind::Png => Ok(ProbedLiveMedia {
            format: "png".to_string(),
            width: verified.width,
            height: verified.height,
            frame_count: 1,
            sha256: verified.sha256,
            byte_len: meta.len(),
        }),
        ExpectedMediaKind::Wav => {
            let hdr = read_wav_header(path)
                .map_err(|e| format!("WAV header verification failed: {e}"))?;
            if hdr.sample_rate == 0 || hdr.channels == 0 || hdr.duration_sec() <= 0.0 {
                return Err(
                    "WAV header reported zero sample rate, channels, or duration".to_string()
                );
            }
            Ok(ProbedLiveMedia {
                format: "wav".to_string(),
                width: 0,
                height: 0,
                frame_count: 0,
                sha256: verified.sha256,
                byte_len: meta.len(),
            })
        }
    }
}

/// Cancels any active live GPU job recorded in `work/live_gpu_active.json` using targeted
/// `/queue` delete (when pending) or `/interrupt` (ONLY when our `prompt_id` is running),
/// then clears `work/live_gpu_active.json`.
pub fn cancel_active_live_gpu_job(
    workspace_dir: &Path,
    approved_endpoint: &str,
    timeouts: LiveGpuTimeouts,
) -> Result<LiveGpuCancelReport, String> {
    let Some(active) = read_active_live_gpu_job(workspace_dir)? else {
        return Ok(LiveGpuCancelReport {
            had_active_job: false,
            prompt_id: None,
            outcome: None,
        });
    };
    let outcome = LiveComfyAdapter::cancel_prompt_targeted(
        &active.endpoint,
        approved_endpoint,
        &active.prompt_id,
        timeouts,
    )
    .map_err(|e| e.to_string())?;
    clear_active_live_gpu_job(workspace_dir);
    Ok(LiveGpuCancelReport {
        had_active_job: true,
        prompt_id: Some(active.prompt_id),
        outcome: Some(outcome),
    })
}

/// Executes strictly ONE explicit user-clicked live ComfyUI GPU job for a single shot.
/// Enforces per-workspace concurrency locking, timeout resume, targeted cancel, real `/upload/image`,
/// standard ComfyUI nodes, reload-merge-save (preserving concurrent edits), and frame-count mismatch safety.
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
        if cluster.is_forbidden_gpu(&req.target_node_id, req.target_gpu_index) {
            return Err(format!(
                "forbidden reserved/disabled GPU '{gpu_key}' blocked by vcue_cluster.json"
            ));
        }
    }

    // 3. Single approved loopback endpoint validation BEFORE socket open
    validate_approved_live_endpoint(&req.target_endpoint, &req.approved_endpoint)
        .map_err(|e| e.to_string())?;

    // 4. Read-only snapshot for pre-flight validation & workflow assembly (NEVER saved back!)
    let (project_ro, history_ro) = load_v4_workspace(workspace_dir)?;
    let shot_ro = project_ro
        .shot(&req.shot_id)
        .ok_or_else(|| format!("unknown shot_id '{}'", req.shot_id))?
        .clone();

    let guidance_abs_opt = match &req.mode {
        LiveGpuRenderMode::ShotVideo => None,
        LiveGpuRenderMode::GuidedI2vOrV2v { guidance_path } => {
            let rel_or_abs = guidance_path.to_string_lossy();
            Some(resolve_workspace_path(workspace_dir, &rel_or_abs))
        }
    };
    let template_abs_opt =
        resolve_workflow_template_path(workspace_dir, req.workflow_template_path.as_deref());

    let guard_paths = collect_all_shot_guard_paths(
        workspace_dir,
        &project_ro,
        &shot_ro,
        guidance_abs_opt.as_deref(),
        template_abs_opt.as_deref(),
    );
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
        ],
    )
    .map_err(|e| e.to_string())?;

    let profile = catalog
        .profile(ModelStage::VideoShot, req.tier)
        .ok_or_else(|| format!("missing VideoShot model profile for tier '{}'", req.tier.as_str()))?;

    // 5. Acquire exclusive non-blocking per-workspace live GPU lock (refuses concurrent clicks!)
    let _live_lock = WorkspaceLiveLock::try_acquire(workspace_dir)?;

    // 6. Check persistent work/live_gpu_active.json: resume polling existing prompt_id on timeout
    //    re-click instead of submitting a duplicate POST /prompt!
    let mut resumed_existing_job = false;
    let mut existing_prompt_to_resume: Option<String> = None;
    if let Some(prev) = read_active_live_gpu_job(workspace_dir)? {
        let server_knows = check_server_still_knows_job(
            &prev,
            &req.approved_endpoint,
            req.timeouts,
            &cancel,
        )?;
        if server_knows {
            if prev.shot_id == req.shot_id && prev.endpoint == req.target_endpoint {
                resumed_existing_job = true;
                existing_prompt_to_resume = Some(prev.prompt_id);
            } else {
                return Err(format!(
                    "active live GPU job already running on server for shot '{}' (prompt_id='{}'); wait or cancel before starting '{}'",
                    prev.shot_id, prev.prompt_id, req.shot_id
                ));
            }
        } else {
            clear_active_live_gpu_job(workspace_dir);
        }
    }

    // 7. Either resume polling existing prompt_id OR upload media + record lock + POST /prompt
    let (
        server_prompt_id,
        payload_sha256,
        prompt_text,
        seed_used,
        inputs_used,
        guidance_used,
        uploaded_files,
    ) = if let Some(resume_id) = existing_prompt_to_resume {
        let prompt_fallback = req
            .prompt_override
            .clone()
            .unwrap_or_else(|| format!("{}: {}", shot_ro.title, shot_ro.direction));
        (
            resume_id,
            String::new(),
            prompt_fallback,
            req.seed.unwrap_or(0),
            Vec::new(),
            None,
            Vec::new(),
        )
    } else {
        let prepared = prepare_and_upload_live_workflow(
            workspace_dir,
            &project_ro,
            &shot_ro,
            profile,
            req.tier,
            req.prompt_override.as_deref(),
            &req.negative_prompt_extra,
            req.seed,
            guidance_abs_opt.as_deref(),
            template_abs_opt.as_deref(),
            &req.target_endpoint,
            &req.approved_endpoint,
            req.timeouts,
            &cancel,
        )?;

        let client_prompt_id = uuid_v5(
            &VCUE_JOB_NAMESPACE,
            format!(
                "vcue_live_single:{}:{}:{}:{}:{}",
                project_ro.chapter.id,
                shot_ro.id,
                prepared.payload_sha256,
                history_ro.next_asset_seq,
                history_ro.next_take_seq
            )
            .as_bytes(),
        );

        // Record active job BEFORE POST /prompt
        let mut active_rec = LiveGpuActiveJob {
            prompt_id: client_prompt_id.clone(),
            shot_id: shot_ro.id.clone(),
            tier: req.tier.as_str().to_string(),
            endpoint: req.target_endpoint.clone(),
            started_at: now_rfc3339(),
            pid: std::process::id(),
        };
        write_active_live_gpu_job(workspace_dir, &active_rec)?;

        let adapter_req = LiveComfySubmitRequest {
            endpoint_url: req.target_endpoint.clone(),
            approved_endpoint: req.approved_endpoint.clone(),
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
        let server_id = match LiveComfyAdapter::submit_prompt(&adapter_req, &cancel) {
            Ok(id) => id,
            Err(e) => {
                // Server never accepted the job -> clean up active file
                clear_active_live_gpu_job(workspace_dir);
                return Err(e.to_string());
            }
        };
        // Persist server-assigned prompt_id immediately (P1-3)
        if server_id != active_rec.prompt_id {
            active_rec.prompt_id = server_id.clone();
            write_active_live_gpu_job(workspace_dir, &active_rec)?;
        }
        (
            server_id,
            prepared.payload_sha256,
            prepared.prompt,
            prepared.seed,
            prepared.inputs,
            prepared.guidance_used,
            prepared.uploaded_files,
        )
    };

    // 8. Poll server_prompt_id until ready, then download & verify container bytes.
    //    On timeout: PRESERVE work/live_gpu_active.json so next click resumes polling!
    //    On cancel or server error: clear work/live_gpu_active.json.
    let output = match LiveComfyAdapter::poll_and_download(
        &req.target_endpoint,
        &req.approved_endpoint,
        &server_prompt_id,
        ExpectedMediaKind::Mp4,
        req.timeouts,
        &cancel,
    ) {
        Ok(out) => out,
        Err(err) => {
            let msg = err.to_string();
            let is_timeout = msg.contains("poll timeout") || msg.contains("HTTP read timeout");
            if !is_timeout {
                clear_active_live_gpu_job(workspace_dir);
            }
            return Err(msg);
        }
    };

    // 9. Stage to RAII-cleaned temp file + verify with ffprobe BEFORE touching project state
    let tmp_path = build_temp_download_path(workspace_dir);
    let mut tmp_guard = TempFileGuard::new(tmp_path.clone());
    {
        let mut f = File::create(&tmp_path)
            .map_err(|e| format!("create temp download {}: {e}", tmp_path.display()))?;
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

    // 10. Acquire workspace mutation lock, RELOAD latest vcue_project.json + vcue_history.json,
    //     merge ONLY the new Take (+ conditional selected_take_id when frame count matches),
    //     push Undo snapshot of the latest state, and atomically save! (P0-1 + P1-2)
    let _mut_lock = WorkspaceMutationLock::acquire(workspace_dir)?;
    let (mut project, mut history) = load_v4_workspace(workspace_dir)?;
    let shot_latest = project
        .shot(&req.shot_id)
        .ok_or_else(|| {
            clear_active_live_gpu_job(workspace_dir);
            format!("shot '{}' was deleted while live GPU render ran", req.shot_id)
        })?
        .clone();

    let pre_snapshot = project.clone();
    let prev_approved = shot_latest.approved_take_id.clone();
    let expected_frame_count = shot_latest.duration_frames;
    let frame_count_mismatch = probed.frame_count != expected_frame_count;

    let shot_slug = slugify_id(&shot_latest.id);
    let (video_rel_path, video_abs_path) = loop {
        let seq = history.allocate_asset_seq();
        let rel = format!(
            "media/takes/{shot_slug}_live_{}_{seq:04}.mp4",
            req.tier.as_str()
        );
        let abs = workspace_dir.join(&rel);
        if !abs.exists() {
            break (rel, abs);
        }
    };
    let take_id = loop {
        let seq = history.allocate_take_seq(&project);
        let candidate = format!("take_{shot_slug}_live_{}_{seq:04}", req.tier.as_str());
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
            engine: format!("comfyui:{}", profile.model_id),
            workflow_sha: payload_sha256,
            prompt: prompt_text,
            seed: seed_used,
            inputs: inputs_used,
        }),
        quality_tier: Some(req.tier),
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

    history.push_undo(
        format!("실시간 GPU 생성: {} ({take_id})", shot_latest.id),
        pre_snapshot,
    );
    if let Err(e) = save_v4_workspace_pair(workspace_dir, &project, &history) {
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
        tier: req.tier,
    })
}

fn check_server_still_knows_job(
    active: &LiveGpuActiveJob,
    approved_endpoint: &str,
    timeouts: LiveGpuTimeouts,
    cancel: &AtomicBool,
) -> Result<bool, String> {
    if validate_approved_live_endpoint(&active.endpoint, approved_endpoint).is_err() {
        return Ok(false);
    }
    let queue_res =
        LiveComfyAdapter::get_queue(&active.endpoint, approved_endpoint, timeouts, cancel);
    let hist_res = LiveComfyAdapter::get_history_once(
        &active.endpoint,
        approved_endpoint,
        &active.prompt_id,
        timeouts,
        cancel,
    );
    if let Ok(Some(_)) = hist_res {
        return Ok(true);
    }
    match queue_res {
        Ok(q) if q.has_queue_fields => Ok(q.contains(&active.prompt_id)),
        Ok(_) => {
            // Minimal/unknown /queue JSON without standard queue_running/queue_pending fields:
            // conservatively assume active so a timeout re-click resumes instead of duplicating!
            Ok(true)
        }
        Err(_) => Ok(false),
    }
}

fn build_temp_download_path(workspace_dir: &Path) -> PathBuf {
    let pid = std::process::id();
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    let mut seq = 0u32;
    loop {
        let name = if seq == 0 {
            format!(".vcue_live_dl_{pid}_{nanos}.mp4")
        } else {
            format!(".vcue_live_dl_{pid}_{nanos}_{seq}.mp4")
        };
        let candidate = workspace_dir.join(name);
        if !candidate.exists() {
            return candidate;
        }
        seq = seq.saturating_add(1);
    }
}
