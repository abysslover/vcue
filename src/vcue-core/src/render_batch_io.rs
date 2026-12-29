//! Atomic output staging/validation, approval-preserving project registration (`select: false`
//! & approved take/first-frame protection), and checkpoint-resume recovery for persist failures.

use crate::render_batch_queue::{RenderBatchQueueConfig, MAX_BATCH_TRIES_PER_JOB};
use crate::render_batch_resume::try_resume_active_checkpoint;
use crate::still_image_correction::{preserve_bytes_unique, write_bytes_create_new};
use crate::v4_keyframe_ops::attach_shot_first_frame_with_select;
use crate::v4_live_gpu_lock::{
    create_unique_temp_download_file, validate_live_media_file, ProbedLiveMedia, TempFileGuard,
};
use crate::v4_pipeline_backends::{resolve_workspace_path, slugify_id};
use crate::v4_workflow::{load_v4_workspace, save_v4_workspace_pair_unlocked};
use crate::v4_workspace_merge::WorkspaceLockGuard;
use serde_json::{json, Value};
use std::fs::{self, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread;
use std::time::Duration;
use vcue_job::{
    canonical_gpu_machine_name, ExpectedMediaKind, GpuMachineLock, JobError, RenderBatchJob,
};
use vcue_model::{sha256_file, FileRef, QualityTier, Recipe, Take, TakeOrigin};

pub const APPROVED_TAKE_SELECTION_KEPT_NOTE: &str = "승인된 테이크가 있어 선택을 유지함";
pub const APPROVED_FIRST_FRAME_SELECTION_KEPT_NOTE: &str = "승인된 첫 프레임이 있어 선택을 유지함";
const BATCH_TIMES_LOG_REL: &str = "work/render_batch_times.jsonl";

pub(crate) enum BatchJobError {
    /// Server outcome is uncertain (timeout / ambiguous network failure): MUST keep checkpoint
    /// and stop queue immediately without re-submitting or overwriting checkpoint.
    Uncertain(String),
    /// Definite server/execution failure: checkpoint cleared; eligible for retry with a fresh `prompt_id`.
    Retryable(String),
    /// Output persist/validation failed AFTER GPU completion while checkpoint is still preserved:
    /// retry via `try_resume_active_checkpoint` (re-download + persist) WITHOUT re-submitting to GPU.
    PersistRetryable(String),
    /// Non-retryable pre-flight validation failure (bad shot_id, args, or output path): 0 POSTs.
    Permanent(String),
    /// Output written on disk, but `ProjectV4` registration failed: checkpoint preserved as
    /// `output_written_pending_register` so next run retries registration only (0 GPU POSTs).
    RegisterFailed(String),
}

pub(crate) fn format_seconds_json(secs: Option<f64>) -> Value {
    match secs {
        Some(s) if s.is_finite() && s >= 0.0 => json!((s * 1000.0).round() / 1000.0),
        _ => Value::Null,
    }
}

pub(crate) fn append_timing_row(workspace_dir: &Path, row: &Value) {
    let path = workspace_dir.join(BATCH_TIMES_LOG_REL);
    if let Some(parent) = path.parent() {
        let _ = fs::create_dir_all(parent);
    }
    if let Ok(mut f) = OpenOptions::new().create(true).append(true).open(&path) {
        let _ = writeln!(f, "{row}");
    }
}

pub(crate) fn acquire_batch_lock(cfg: &RenderBatchQueueConfig) -> Result<GpuMachineLock, String> {
    let lock_machine = canonical_gpu_machine_name(&cfg.target_node_id);
    match &cfg.lock_path_override {
        Some(p) => GpuMachineLock::acquire_path(p).map_err(|e| e.to_string()),
        None => GpuMachineLock::acquire_for_machine(&lock_machine).map_err(|e| e.to_string()),
    }
}

pub(crate) fn try_acquire_batch_lock(
    cfg: &RenderBatchQueueConfig,
) -> Result<Option<GpuMachineLock>, String> {
    let lock_machine = canonical_gpu_machine_name(&cfg.target_node_id);
    let res = match &cfg.lock_path_override {
        Some(p) => GpuMachineLock::try_acquire_path(p),
        None => GpuMachineLock::try_acquire_for_machine(&lock_machine),
    };
    match res {
        Ok(lock) => Ok(Some(lock)),
        Err(JobError::Task(_)) => Ok(None),
        Err(e) => Err(e.to_string()),
    }
}

fn parse_tier_opt(raw: Option<&str>) -> QualityTier {
    match raw.map(|s| s.trim().to_ascii_lowercase()).as_deref() {
        Some("standard") | Some("std") => QualityTier::Standard,
        Some("highlight") | Some("hero") => QualityTier::Highlight,
        _ => QualityTier::Draft,
    }
}

/// Outcome of [`persist_validated_output_file`].
pub(crate) enum PersistBatchOutput {
    WrittenOrIdentical {
        out_abs: PathBuf,
        probed: ProbedLiveMedia,
    },
    CollidedPreserved {
        out_abs: PathBuf,
        preserved_path: PathBuf,
    },
}

/// Validates downloaded media bytes in an atomically created (`create_new(true)` + `AtomicU64`)
/// temp file with the exact target extension and writes them to `out_rel` without overwriting
/// an existing file.
pub(crate) fn persist_validated_output_file(
    workspace_dir: &Path,
    out_rel: &str,
    bytes: &[u8],
    expected_media: ExpectedMediaKind,
    cancel: &AtomicBool,
) -> Result<PersistBatchOutput, String> {
    let out_abs = resolve_workspace_path(workspace_dir, out_rel);
    if let Some(parent) = out_abs.parent() {
        fs::create_dir_all(parent)
            .map_err(|e| format!("create output dir {}: {e}", parent.display()))?;
    }
    let ext = expected_media.extension();
    let (tmp_path, mut f) = create_unique_temp_download_file(workspace_dir, ext)?;
    let mut tmp_guard = TempFileGuard::new(tmp_path.clone());
    {
        f.write_all(bytes)
            .and_then(|()| f.sync_all())
            .map_err(|e| format!("write temp file {}: {e}", tmp_path.display()))?;
    }
    let probed = validate_live_media_file(&tmp_path, expected_media, Some(cancel))?;

    match write_bytes_create_new(&out_abs, bytes) {
        Ok(()) => {
            let _ = fs::remove_file(&tmp_path);
            tmp_guard.disarm();
            Ok(PersistBatchOutput::WrittenOrIdentical { out_abs, probed })
        }
        Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {
            let _ = fs::remove_file(&tmp_path);
            tmp_guard.disarm();
            if let Ok(existing_sha) = sha256_file(&out_abs) {
                if existing_sha == probed.sha256 {
                    return Ok(PersistBatchOutput::WrittenOrIdentical { out_abs, probed });
                }
            }
            let stem = out_abs
                .file_stem()
                .and_then(|s| s.to_str())
                .unwrap_or("batch_out");
            let prefix = format!("{stem}_preserved");
            let preserved_path = if let Some(parent) = out_abs.parent() {
                match preserve_bytes_unique(parent, &prefix, ext, bytes) {
                    Ok(p) => p,
                    Err(_) => {
                        preserve_bytes_unique(&workspace_dir.join("work"), &prefix, ext, bytes)?
                    }
                }
            } else {
                preserve_bytes_unique(&workspace_dir.join("work"), &prefix, ext, bytes)?
            };
            Ok(PersistBatchOutput::CollidedPreserved {
                out_abs,
                preserved_path,
            })
        }
        Err(e) => Err(format!("write output {}: {e}", out_abs.display())),
    }
}

/// Registers an already-persisted, validated output file onto `shot_id` in `ProjectV4` under
/// `WorkspaceLockGuard`, preserving concurrent GUI/Web/`import-take` edits, respecting
/// `select_when_ready`, and NEVER displacing an already-approved selected take or first frame.
#[allow(clippy::too_many_arguments)]
pub(crate) fn register_output_in_project(
    workspace_dir: &Path,
    out_abs: &Path,
    make: &str,
    probed: &ProbedLiveMedia,
    shot_id: &str,
    tier: Option<&str>,
    recipe: Recipe,
    select_when_ready: bool,
) -> Result<Option<String>, String> {
    let _ws_lock = WorkspaceLockGuard::acquire(workspace_dir)?;
    let (mut project, mut history) = load_v4_workspace(workspace_dir)?;
    let Some(shot_latest) = project.shot(shot_id).cloned() else {
        return Err(format!(
            "shot '{shot_id}' not found in workspace during batch register"
        ));
    };

    if make.eq_ignore_ascii_case("still") {
        let approved_ff_selected = shot_latest.approved_first_frame_id.is_some()
            && shot_latest.selected_first_frame_id == shot_latest.approved_first_frame_id;
        let should_select = select_when_ready && !approved_ff_selected;
        let note = (select_when_ready && approved_ff_selected)
            .then(|| APPROVED_FIRST_FRAME_SELECTION_KEPT_NOTE.to_string());
        let _cand = attach_shot_first_frame_with_select(
            workspace_dir,
            &mut project,
            &mut history,
            shot_id,
            out_abs,
            Some(recipe),
            should_select,
        )?;
        save_v4_workspace_pair_unlocked(workspace_dir, &project, &history)?;
        Ok(note)
    } else {
        let tier_used = parse_tier_opt(tier);
        let shot_slug = slugify_id(&shot_latest.id);
        let (video_rel, video_abs) = loop {
            let seq = history.allocate_asset_seq();
            let rel = format!(
                "media/takes/{shot_slug}_batch_{}_{seq:04}.mp4",
                tier_used.as_str()
            );
            let abs = workspace_dir.join(&rel);
            if !abs.exists() {
                break (rel, abs);
            }
        };
        let take_id = loop {
            let seq = history.allocate_take_seq(&project);
            let cand = format!("take_{shot_slug}_batch_{}_{seq:04}", tier_used.as_str());
            if project.take(&cand).is_none() {
                break cand;
            }
        };
        if let Some(parent) = video_abs.parent() {
            fs::create_dir_all(parent)
                .map_err(|e| format!("create takes dir {}: {e}", parent.display()))?;
        }
        fs::copy(out_abs, &video_abs)
            .map_err(|e| format!("copy batch take to {}: {e}", video_abs.display()))?;
        let final_sha = sha256_file(&video_abs)
            .map_err(|e| format!("sha256 {}: {e}", video_abs.display()))?;
        let take = Take {
            id: take_id.clone(),
            shot_id: shot_latest.id.clone(),
            origin: TakeOrigin::Generated,
            video: FileRef {
                path: video_rel,
                sha256: final_sha,
            },
            in_frame: 0,
            frame_count: probed.frame_count.max(1),
            parent_take_id: None,
            repair_id: None,
            recipe: Some(recipe),
            quality_tier: Some(tier_used),
            first_frame_sha256: None,
        };
        project
            .append_take(take)
            .map_err(|e| format!("append batch take '{take_id}': {e}"))?;
        let mut note = None;
        if select_when_ready && probed.frame_count == shot_latest.duration_frames {
            if shot_latest.is_selected_approved() {
                note = Some(APPROVED_TAKE_SELECTION_KEPT_NOTE.to_string());
            } else if let Some(shot_mut) = project.shot_mut(&shot_latest.id) {
                shot_mut.selected_take_id = Some(take_id.clone());
            }
        }
        save_v4_workspace_pair_unlocked(workspace_dir, &project, &history)?;
        Ok(note)
    }
}

/// Runs one batch job and, if output persistence fails AFTER GPU completion while the active
/// checkpoint is preserved, recovers from the checkpoint via [`resume_after_persist_failure`]
/// without ever re-submitting to GPU.
#[allow(clippy::too_many_arguments)]
pub(crate) fn run_one_batch_job_with_persist_retry(
    workspace_dir: &Path,
    job: &RenderBatchJob,
    all_jobs: &[RenderBatchJob],
    cfg: &RenderBatchQueueConfig,
    endpoint: &str,
    ckpt_path: &Path,
    out_abs: &Path,
    cancel: &AtomicBool,
) -> Result<(Option<f64>, Option<String>), BatchJobError> {
    match crate::render_batch_queue::run_one_batch_job(workspace_dir, job, cfg, ckpt_path, cancel) {
        Err(BatchJobError::PersistRetryable(err_msg)) => {
            match resume_after_persist_failure(
                workspace_dir,
                all_jobs,
                cfg,
                endpoint,
                ckpt_path,
                cancel,
                err_msg,
            ) {
                Ok((Some(_), note)) => Ok((None, note)),
                Ok((None, note)) if out_abs.is_file() => Ok((None, note)),
                Ok((None, _)) => Err(BatchJobError::Uncertain(format!(
                    "persist recovery returned no output for '{}'",
                    job.out
                ))),
                Err(final_err) => Err(BatchJobError::Uncertain(format!(
                    "output persist failed after retries: {final_err}"
                ))),
            }
        }
        other => other,
    }
}

/// Retries recovering an already-submitted batch job from its preserved active checkpoint
/// (re-downloading and persisting via `try_resume_active_checkpoint`, NEVER re-submitting to GPU)
/// up to `MAX_BATCH_TRIES_PER_JOB - 1` times after a transient persist error.
pub(crate) fn resume_after_persist_failure(
    workspace_dir: &Path,
    all_jobs: &[RenderBatchJob],
    cfg: &RenderBatchQueueConfig,
    endpoint: &str,
    ckpt_path: &Path,
    cancel: &AtomicBool,
    initial_err: String,
) -> Result<(Option<String>, Option<String>), String> {
    let mut last_err = initial_err;
    let retries = MAX_BATCH_TRIES_PER_JOB.saturating_sub(1);
    for _ in 0..retries {
        if cancel.load(Ordering::SeqCst) {
            return Err(format!("cancelled while retrying output persist: {last_err}"));
        }
        if cfg.retry_delay_ms > 0 {
            thread::sleep(Duration::from_millis(cfg.retry_delay_ms));
        }
        if !ckpt_path.is_file() {
            return Ok((None, None));
        }
        match try_resume_active_checkpoint(workspace_dir, all_jobs, cfg, endpoint, ckpt_path, cancel)
        {
            Ok(resumed) => return Ok(resumed),
            Err(e) => last_err = e,
        }
    }
    Err(last_err)
}
