//! v0.0.4 repair immutability & safe fork, monotonic take/repair IDs, keyframe validation,
//! repair-span candidate splicing, hash-bound seam verification & warning-acknowledgement gate,
//! and non-destructive candidate adoption.

use crate::v4_workflow::{resolve_workspace_path, save_v4_workspace_pair};
use serde::{Deserialize, Serialize};
use std::fs;
use std::path::Path;
use std::sync::atomic::AtomicBool;
use vcue_grid::overlap_profile_by_engine;
use vcue_model::{
    sha256_file, FileRef, ProjectHistoryV4, ProjectV4, Repair, RepairAfter, SeamReviewProgress,
    Take, HISTORY_V4_FILENAME, PROJECT_V4_FILENAME, SCHEMA_HISTORY_V4,
};
use vcue_splice::{check_cancelled, SeamVerification, SpliceBranch, DEFAULT_OVERLAP_FRAMES};

pub use crate::v4_repair_detached::{
    merge_detached_splice_in_memory, merge_detached_splice_result,
    merge_detached_splice_result_merging_disk, run_repair_splice_detached, DetachedSpliceResult,
};

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CandidateBuildReport {
    pub repair_id: String,
    pub candidate_take_id: String,
    pub out_frame_count: u32,
    pub entry_seam: SeamVerification,
    pub exit_seam: Option<SeamVerification>,
    pub ledger_png_count: usize,
    #[serde(default)]
    pub seam_passed: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum RepairUpsertPlan {
    UpdateInPlace(String),
    ReuseExisting(String),
    CreateNew,
}

pub(crate) fn resolve_engine_overlap(engine: &str) -> usize {
    let lower = engine.trim().to_ascii_lowercase();
    if lower.is_empty() || lower == "default" {
        return DEFAULT_OVERLAP_FRAMES;
    }
    let profile = overlap_profile_by_engine(engine);
    if lower.contains("h3") || lower.contains("hunyuan") || lower.contains("wan") {
        profile.default_overlap_frames as usize
    } else {
        DEFAULT_OVERLAP_FRAMES
    }
}

/// Allocate a strictly monotonic unique `Repair.id` (`rep_{shot_id}_{seq:04}`) that is never
/// reused even after Undo/Redo.
pub fn allocate_next_repair_id(
    project: &ProjectV4,
    history: &mut ProjectHistoryV4,
    shot_id: &str,
) -> String {
    loop {
        let seq = history.allocate_repair_seq(project);
        let cand = format!("rep_{shot_id}_{seq:04}");
        if project.repair(&cand).is_none() {
            return cand;
        }
    }
}

/// Allocate a strictly monotonic unique repair candidate `Take.id`
/// (`take_{repair_id}_cand_{seq:04}`) whose output MP4 (`media/repairs/{id}.mp4`) does not
/// already exist on disk, preventing ID reuse and file clobbering even after Undo.
pub fn allocate_next_candidate_take_id(
    root: &Path,
    project: &ProjectV4,
    history: &mut ProjectHistoryV4,
    repair_id: &str,
) -> String {
    loop {
        let seq = history.allocate_take_seq(project);
        let take_id = format!("take_{repair_id}_cand_{seq:04}");
        let repair_mp4 = root.join(format!("media/repairs/{take_id}.mp4"));
        let legacy_mp4 = root.join(format!("media/takes/{take_id}.mp4"));
        if project.take(&take_id).is_none() && !repair_mp4.exists() && !legacy_mp4.exists() {
            return take_id;
        }
    }
}

/// Resolve the existing mutable/matching `Repair.id` or allocate a fresh monotonic `Repair.id`
/// for detached splicing workflows (such as GUI background workers).
pub fn plan_repair_id_for_upsert(
    project: &ProjectV4,
    history: &mut ProjectHistoryV4,
    shot_id: &str,
    base_take_id: &str,
    defect: [u32; 2],
    before_frame: u32,
    after: &RepairAfter,
) -> String {
    match classify_upsert_or_fork(project, history, base_take_id, defect, before_frame, after) {
        RepairUpsertPlan::UpdateInPlace(id) | RepairUpsertPlan::ReuseExisting(id) => id,
        RepairUpsertPlan::CreateNew => allocate_next_repair_id(project, history, shot_id),
    }
}

pub(crate) fn validate_repair_bounds(
    base_take: &Take,
    defect: [u32; 2],
    before_frame: u32,
    after: &RepairAfter,
) -> Result<SpliceBranch, String> {
    if defect[0] >= defect[1] {
        return Err(format!(
            "invalid defect range [{}, {}): start must be < end",
            defect[0], defect[1]
        ));
    }
    if defect[1] > base_take.frame_count {
        return Err(format!(
            "defect end {} exceeds base take '{}' frame_count {}",
            defect[1], base_take.id, base_take.frame_count
        ));
    }
    if before_frame > defect[0] {
        return Err(format!(
            "before_frame {} must be <= defect[0] {}",
            before_frame, defect[0]
        ));
    }
    match after {
        RepairAfter::KeepAfter { frame } => {
            if *frame < defect[1] || *frame > base_take.frame_count {
                return Err(format!(
                    "KeepAfter frame {} must be in [defect[1]={}, frame_count={}]",
                    frame, defect[1], base_take.frame_count
                ));
            }
            Ok(SpliceBranch::KeepAfter {
                after_frame: *frame,
            })
        }
        RepairAfter::RegenerateToCut { keyframe } => {
            if keyframe.path.trim().is_empty() {
                return Err("RegenerateToCut keyframe path must not be empty".to_string());
            }
            if keyframe.sha256.trim().is_empty() {
                return Err("RegenerateToCut keyframe sha256 must not be empty".to_string());
            }
            Ok(SpliceBranch::RegenerateToCut)
        }
    }
}

/// Strictly verify that a `RegenerateToCut` keyframe exists as a real file on disk
/// and that its SHA-256 digest matches `keyframe.sha256` (refuses fabricated keyframes).
pub fn validate_repair_keyframe_on_disk(root: &Path, keyframe: &FileRef) -> Result<(), String> {
    if keyframe.path.trim().is_empty() {
        return Err("RegenerateToCut keyframe path is empty".to_string());
    }
    if keyframe.sha256.trim().is_empty() {
        return Err(format!(
            "RegenerateToCut keyframe '{}' has empty sha256",
            keyframe.path
        ));
    }
    let abs = resolve_workspace_path(root, &keyframe.path);
    if !abs.is_file() {
        return Err(format!(
            "RegenerateToCut keyframe missing on disk: {}",
            abs.display()
        ));
    }
    let actual_sha = sha256_file(&abs)
        .map_err(|e| format!("failed to hash keyframe {}: {e}", abs.display()))?;
    if actual_sha != keyframe.sha256 {
        return Err(format!(
            "RegenerateToCut keyframe '{}' sha256 mismatch: expected {}, actual {}",
            keyframe.path, keyframe.sha256, actual_sha
        ));
    }
    Ok(())
}

fn classify_upsert_or_fork(
    project: &ProjectV4,
    history: &ProjectHistoryV4,
    base_take_id: &str,
    defect: [u32; 2],
    before_frame: u32,
    after: &RepairAfter,
) -> RepairUpsertPlan {
    if let Some(active_id) = history.active_repair_id.as_deref() {
        if let Some(active) = project.repair(active_id) {
            if active.base_take_id == base_take_id {
                if !active.is_immutable() {
                    return RepairUpsertPlan::UpdateInPlace(active_id.to_string());
                }
                if active.defect == defect
                    && active.before_frame == before_frame
                    && &active.after == after
                {
                    return RepairUpsertPlan::ReuseExisting(active_id.to_string());
                }
                return RepairUpsertPlan::CreateNew;
            }
        }
    }

    if let Some(existing) = project.repairs.iter().find(|r| {
        r.base_take_id == base_take_id
            && r.defect == defect
            && r.before_frame == before_frame
            && &r.after == after
    }) {
        return RepairUpsertPlan::ReuseExisting(existing.id.clone());
    }

    RepairUpsertPlan::CreateNew
}

/// Update the active mutable `Repair` in place, or safely fork a brand-new `Repair`
/// whenever the active `Repair` is already immutable (`candidate_take_ids` non-empty)
/// and any of `(defect, before_frame, after)` differs.
#[allow(clippy::too_many_arguments)]
pub fn upsert_or_fork_repair(
    project: &mut ProjectV4,
    history: &mut ProjectHistoryV4,
    shot_id: &str,
    base_take_id: &str,
    defect: [u32; 2],
    before_frame: u32,
    after: RepairAfter,
    instruction: impl Into<String>,
) -> Result<String, String> {
    if project.shot(shot_id).is_none() {
        return Err(format!("unknown shot_id '{shot_id}'"));
    }
    let base_take = project
        .take(base_take_id)
        .ok_or_else(|| format!("unknown base take '{base_take_id}'"))?
        .clone();
    if base_take.shot_id != shot_id {
        return Err(format!(
            "base take '{base_take_id}' belongs to shot '{}', not '{shot_id}'",
            base_take.shot_id
        ));
    }
    let _ = validate_repair_bounds(&base_take, defect, before_frame, &after)?;

    let instruction = instruction.into();
    let plan = classify_upsert_or_fork(project, history, base_take_id, defect, before_frame, &after);

    match plan {
        RepairUpsertPlan::UpdateInPlace(id) => {
            if let Some(rep) = project.repair_mut(&id) {
                rep.defect = defect;
                rep.before_frame = before_frame;
                rep.after = after;
                if !instruction.is_empty() || rep.instruction.is_empty() {
                    rep.instruction = instruction;
                }
            }
            history.active_repair_id = Some(id.clone());
            Ok(id)
        }
        RepairUpsertPlan::ReuseExisting(id) => {
            history.active_repair_id = Some(id.clone());
            Ok(id)
        }
        RepairUpsertPlan::CreateNew => {
            let new_id = allocate_next_repair_id(project, history, shot_id);
            project.repairs.push(Repair {
                id: new_id.clone(),
                base_take_id: base_take_id.to_string(),
                defect,
                before_frame,
                after,
                instruction,
                candidate_take_ids: Vec::new(),
                chosen_take_id: None,
            });
            history.active_repair_id = Some(new_id.clone());
            Ok(new_id)
        }
    }
}

pub(crate) fn push_unique_file_ref(list: &mut Vec<FileRef>, item: FileRef) {
    if !list.iter().any(|existing| existing == &item) {
        list.push(item);
    }
}

pub(crate) fn normalize_bridge_path(
    root: &Path,
    bridge_video_rel: &str,
    bridge_video_abs: &Path,
) -> String {
    if Path::new(bridge_video_rel).is_absolute() {
        if let Ok(stripped) = bridge_video_abs.strip_prefix(root) {
            return stripped.to_string_lossy().replace('\\', "/");
        }
    }
    bridge_video_rel.replace('\\', "/")
}

pub(crate) fn format_seam_detail(
    entry: &SeamVerification,
    exit: Option<&SeamVerification>,
) -> String {
    let mut detail = format!(
        "entry: {} (psnr={:.2}dB, motion={:.2}, luma={:.2})",
        if entry.passed { "PASS" } else { "FAIL" },
        entry.min_overlap_psnr_db,
        entry.max_motion_divergence,
        entry.max_luma_drift,
    );
    if let Some(ex) = exit {
        detail.push_str(&format!(
            "; exit: {} (psnr={:.2}dB, motion={:.2}, luma={:.2})",
            if ex.passed { "PASS" } else { "FAIL" },
            ex.min_overlap_psnr_db,
            ex.max_motion_divergence,
            ex.max_luma_drift,
        ));
    }
    detail
}

/// Create (or safely fork/attach to) a `Repair` on `shot_id`, splice an already-spliced
/// full-shot immutable candidate Take MP4 using a repair-span-only PNG ledger, record hash-bound
/// seam verification in `history`, append the immutable `Take`, push undo, and save atomically.
#[allow(clippy::too_many_arguments)]
pub fn create_repair_and_splice_candidate(
    root: &Path,
    project: &mut ProjectV4,
    history: &mut ProjectHistoryV4,
    shot_id: &str,
    defect: [u32; 2],
    before_frame: u32,
    after: RepairAfter,
    instruction: &str,
    bridge_video_rel: &str,
    engine: &str,
    allow_failed_seam: bool,
) -> Result<CandidateBuildReport, String> {
    create_repair_and_splice_candidate_with_cancel(
        root,
        project,
        history,
        shot_id,
        defect,
        before_frame,
        after,
        instruction,
        bridge_video_rel,
        engine,
        allow_failed_seam,
        None,
    )
}

#[allow(clippy::too_many_arguments)]
fn prepare_and_run_repair_splice_detached(
    root: &Path,
    project: &ProjectV4,
    history: &mut ProjectHistoryV4,
    shot_id: &str,
    explicit_base_take_id: Option<&str>,
    defect: [u32; 2],
    before_frame: u32,
    after: RepairAfter,
    instruction: &str,
    bridge_video_rel: &str,
    engine: &str,
    allow_failed_seam: bool,
    cancel: Option<&AtomicBool>,
) -> Result<DetachedSpliceResult, String> {
    check_cancelled(cancel).map_err(|e| format!("repair candidate cancelled: {e}"))?;
    project
        .validate()
        .map_err(|e| format!("project invalid before repair: {e}"))?;

    let shot = project
        .shot(shot_id)
        .ok_or_else(|| format!("unknown shot_id '{shot_id}'"))?
        .clone();
    let base_take_id = match explicit_base_take_id {
        Some(tid) => tid.to_string(),
        None => shot
            .selected_take_id
            .clone()
            .or_else(|| shot.approved_take_id.clone())
            .ok_or_else(|| format!("shot '{shot_id}' has no selected or approved base take"))?,
    };
    let base_take = project
        .take(&base_take_id)
        .ok_or_else(|| format!("unknown base take '{base_take_id}'"))?
        .clone();

    let _ = validate_repair_bounds(&base_take, defect, before_frame, &after)?;
    if let RepairAfter::RegenerateToCut { keyframe } = &after {
        validate_repair_keyframe_on_disk(root, keyframe)?;
    }

    let planned_repair_id = plan_repair_id_for_upsert(
        project,
        history,
        shot_id,
        &base_take_id,
        defect,
        before_frame,
        &after,
    );
    let candidate_take_id =
        allocate_next_candidate_take_id(root, project, history, &planned_repair_id);

    run_repair_splice_detached(
        root,
        project,
        shot_id,
        &base_take_id,
        &planned_repair_id,
        defect,
        before_frame,
        after,
        instruction,
        bridge_video_rel,
        engine,
        &candidate_take_id,
        allow_failed_seam,
        cancel,
    )
}

/// Cancellable variant of [`create_repair_and_splice_candidate`] using monotonic take/repair IDs,
/// detached splicing, hash-bound seam verification, and transactional merge.
#[allow(clippy::too_many_arguments)]
pub fn create_repair_and_splice_candidate_with_cancel(
    root: &Path,
    project: &mut ProjectV4,
    history: &mut ProjectHistoryV4,
    shot_id: &str,
    defect: [u32; 2],
    before_frame: u32,
    after: RepairAfter,
    instruction: &str,
    bridge_video_rel: &str,
    engine: &str,
    allow_failed_seam: bool,
    cancel: Option<&AtomicBool>,
) -> Result<CandidateBuildReport, String> {
    let detached = prepare_and_run_repair_splice_detached(
        root,
        project,
        history,
        shot_id,
        None,
        defect,
        before_frame,
        after,
        instruction,
        bridge_video_rel,
        engine,
        allow_failed_seam,
        cancel,
    )?;
    merge_detached_splice_result(root, project, history, detached)
}

/// 3-way disk-merging variant of [`create_repair_and_splice_candidate`] for CLI stages.
/// Preserves concurrent external edits and takes made during long bridge synthesis / ffmpeg
/// splicing, returning `(report, new_project_sha256)`.
#[allow(clippy::too_many_arguments)]
pub(crate) fn create_repair_and_splice_candidate_merging_disk(
    root: &Path,
    base_project: Option<&ProjectV4>,
    expected_disk_sha: Option<&str>,
    project: &mut ProjectV4,
    history: &mut ProjectHistoryV4,
    shot_id: &str,
    base_take_id: &str,
    defect: [u32; 2],
    before_frame: u32,
    after: RepairAfter,
    instruction: &str,
    bridge_video_rel: &str,
    engine: &str,
    allow_failed_seam: bool,
) -> Result<(CandidateBuildReport, String), String> {
    let detached = prepare_and_run_repair_splice_detached(
        root,
        project,
        history,
        shot_id,
        Some(base_take_id),
        defect,
        before_frame,
        after,
        instruction,
        bridge_video_rel,
        engine,
        allow_failed_seam,
        None,
    )?;
    merge_detached_splice_result_merging_disk(
        root,
        base_project,
        expected_disk_sha,
        project,
        history,
        detached,
    )
}

/// Record that the user reviewed either the entry (`is_after_seam == false`) or exit
/// (`is_after_seam == true`) seam for `(repair_id, candidate_take_id)` bound to the candidate
/// take's video SHA-256 hash, auto-saving `vcue_history.json`.
pub fn mark_seam_reviewed(
    root: &Path,
    project: &ProjectV4,
    history: &mut ProjectHistoryV4,
    repair_id: &str,
    candidate_take_id: &str,
    is_after_seam: bool,
) -> Result<SeamReviewProgress, String> {
    let repair = project
        .repair(repair_id)
        .ok_or_else(|| format!("unknown repair_id '{repair_id}'"))?;
    if !repair
        .candidate_take_ids
        .iter()
        .any(|id| id == candidate_take_id)
    {
        return Err(format!(
            "candidate take '{candidate_take_id}' does not belong to repair '{repair_id}'"
        ));
    }
    let candidate_take = project
        .take(candidate_take_id)
        .ok_or_else(|| format!("unknown candidate take '{candidate_take_id}'"))?;
    if candidate_take.video.sha256.trim().is_empty() {
        return Err(format!(
            "candidate take '{candidate_take_id}' has empty video sha256"
        ));
    }

    if is_after_seam {
        history.mark_after_checked_for_hash(
            repair_id,
            candidate_take_id,
            &candidate_take.video.sha256,
        );
    } else {
        history.mark_before_checked_for_hash(
            repair_id,
            candidate_take_id,
            &candidate_take.video.sha256,
        );
    }

    let history_path = root.join(HISTORY_V4_FILENAME);
    history
        .save_atomic(&history_path)
        .map_err(|e| format!("save {}: {e}", history_path.display()))?;

    Ok(history.seam_progress_for_hash(repair_id, candidate_take_id, &candidate_take.video.sha256))
}

/// Explicitly acknowledge a failed-seam warning bound to `(repair_id, candidate_take_id, sha256)`
/// resolved directly from `project`, and atomically persist `vcue_history.json`.
pub fn acknowledge_seam_warning_for_take_v4(
    root: &Path,
    project: &ProjectV4,
    history: &mut ProjectHistoryV4,
    repair_id: &str,
    candidate_take_id: &str,
) -> Result<(), String> {
    if repair_id.trim().is_empty() || candidate_take_id.trim().is_empty() {
        return Err("repair_id and candidate_take_id must not be empty".to_string());
    }
    if history.schema != SCHEMA_HISTORY_V4 {
        return Err(format!(
            "refusing to save invalid history schema '{}', expected '{}'",
            history.schema, SCHEMA_HISTORY_V4
        ));
    }
    let candidate_take = project
        .take(candidate_take_id)
        .ok_or_else(|| format!("unknown candidate take '{candidate_take_id}'"))?;
    if candidate_take.video.sha256.trim().is_empty() {
        return Err(format!(
            "candidate take '{candidate_take_id}' has empty video sha256"
        ));
    }
    history.acknowledge_seam_warning_for_hash(
        repair_id,
        candidate_take_id,
        &candidate_take.video.sha256,
    );
    fs::create_dir_all(root)
        .map_err(|e| format!("create workspace dir {}: {e}", root.display()))?;
    let history_path = root.join(HISTORY_V4_FILENAME);
    history
        .save_atomic(&history_path)
        .map_err(|e| format!("save {}: {e}", history_path.display()))?;
    Ok(())
}

/// Explicitly acknowledge a failed-seam warning for `(repair_id, candidate_take_id)` by resolving
/// `candidate_take.video.sha256` from `vcue_project.json` in `root` and persisting
/// `vcue_history.json` atomically.
pub fn acknowledge_seam_warning_v4(
    root: &Path,
    history: &mut ProjectHistoryV4,
    repair_id: &str,
    candidate_take_id: &str,
) -> Result<(), String> {
    let project_path = root.join(PROJECT_V4_FILENAME);
    let project = ProjectV4::load(&project_path)
        .map_err(|e| format!("failed to load {}: {e}", project_path.display()))?;
    acknowledge_seam_warning_for_take_v4(root, &project, history, repair_id, candidate_take_id)
}

/// Validate seam review + candidate video SHA-256 on disk and adopt the candidate take in memory.
pub fn apply_adopt_repair_candidate_in_memory(
    root: &Path,
    project: &mut ProjectV4,
    history: &mut ProjectHistoryV4,
    repair_id: &str,
    candidate_take_id: &str,
    approve: bool,
) -> Result<(), String> {
    let repair = project
        .repair(repair_id)
        .ok_or_else(|| format!("unknown repair_id '{repair_id}'"))?
        .clone();
    if !repair
        .candidate_take_ids
        .iter()
        .any(|id| id == candidate_take_id)
    {
        return Err(format!(
            "candidate take '{candidate_take_id}' is not registered under repair '{repair_id}'"
        ));
    }
    let candidate_take = project
        .take(candidate_take_id)
        .ok_or_else(|| format!("unknown candidate take '{candidate_take_id}'"))?
        .clone();

    history.can_adopt_take(&repair, &candidate_take)?;

    let abs_video = resolve_workspace_path(root, &candidate_take.video.path);
    let sha_ok = abs_video.is_file()
        && sha256_file(&abs_video)
            .map(|actual| actual == candidate_take.video.sha256)
            .unwrap_or(false);
    if !sha_ok {
        return Err(format!(
            "후보 영상 파일이 디스크에서 변조되었거나 누락되어 채택할 수 없습니다 (SHA-256 불일치): {}",
            candidate_take.video.path
        ));
    }

    let pre_snapshot = project.clone();
    history.push_undo(format!("후보 채택 ({candidate_take_id})"), pre_snapshot);

    let shot = project
        .shot_mut(&candidate_take.shot_id)
        .ok_or_else(|| format!("unknown shot '{}'", candidate_take.shot_id))?;
    shot.selected_take_id = Some(candidate_take_id.to_string());
    if approve {
        shot.approved_take_id = Some(candidate_take_id.to_string());
    }

    if let Some(rep) = project.repair_mut(repair_id) {
        rep.chosen_take_id = Some(candidate_take_id.to_string());
    }
    Ok(())
}

/// Adopt a verified repair candidate take onto its shot (non-destructively switching
/// `selected_take_id` while leaving the original base `Take` 100% immutable).
/// Strictly enforces hash-bound seam review and failed-seam warning acknowledgement
/// via `ProjectHistoryV4::can_adopt_take`.
pub fn adopt_repair_candidate(
    root: &Path,
    project: &mut ProjectV4,
    history: &mut ProjectHistoryV4,
    repair_id: &str,
    candidate_take_id: &str,
    approve: bool,
) -> Result<(), String> {
    apply_adopt_repair_candidate_in_memory(
        root,
        project,
        history,
        repair_id,
        candidate_take_id,
        approve,
    )?;
    save_v4_workspace_pair(root, project, history)?;
    Ok(())
}
