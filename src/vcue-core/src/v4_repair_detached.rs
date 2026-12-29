//! Detached non-destructive repair splice worker API (`P0-1`).
//!
//! `run_repair_splice_detached` runs ffmpeg splicing into a unique candidate MP4 without
//! touching `vcue_project.json` or `vcue_history.json` on disk. `merge_detached_splice_result`
//! merges ONLY the repair/candidate delta into the live workspace state on the main thread,
//! preserving every concurrent user edit made while the background job was running.

use crate::v4_repair::{
    allocate_next_repair_id, format_seam_detail, normalize_bridge_path, push_unique_file_ref,
    resolve_engine_overlap, validate_repair_bounds, validate_repair_keyframe_on_disk,
    CandidateBuildReport,
};
use crate::v4_workflow::{resolve_workspace_path, save_v4_workspace_pair};
use crate::v4_workspace_merge::save_v4_workspace_pair_merging_disk;
use serde::{Deserialize, Serialize};
use std::fs;
use std::path::Path;
use std::sync::atomic::AtomicBool;
use vcue_model::{
    is_mock_asset_path, sha256_file, FileRef, ProjectHistoryV4, ProjectV4, Recipe, Repair,
    RepairAfter, Take, TakeOrigin,
};
use vcue_splice::{
    check_cancelled, find_ffmpeg_bin, splice_repair_candidate_mp4_with_options, SeamVerification,
    SpanSpliceRequest,
};

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DetachedSpliceResult {
    pub repair_id: String,
    pub base_take_id: String,
    pub defect: [u32; 2],
    pub before_frame: u32,
    pub after: RepairAfter,
    pub instruction: String,
    pub candidate_take: Take,
    pub entry_seam: SeamVerification,
    pub exit_seam: Option<SeamVerification>,
    pub ledger_png_count: usize,
    pub seam_passed: bool,
    pub seam_detail: String,
}

/// Run ffmpeg repair splicing into `media/repairs/{candidate_take_id}.mp4` from an immutable
/// `project_snapshot` WITHOUT touching `vcue_project.json` or `vcue_history.json` on disk.
#[allow(clippy::too_many_arguments)]
pub fn run_repair_splice_detached(
    root: &Path,
    project_snapshot: &ProjectV4,
    shot_id: &str,
    base_take_id: &str,
    repair_id: &str,
    defect: [u32; 2],
    before_frame: u32,
    after: RepairAfter,
    instruction: &str,
    bridge_video_rel: &str,
    engine: &str,
    candidate_take_id: &str,
    allow_failed_seam: bool,
    cancel: Option<&AtomicBool>,
) -> Result<DetachedSpliceResult, String> {
    check_cancelled(cancel).map_err(|e| format!("repair candidate cancelled: {e}"))?;
    if repair_id.trim().is_empty() {
        return Err("repair_id must not be empty".to_string());
    }
    if candidate_take_id.trim().is_empty() {
        return Err("candidate_take_id must not be empty".to_string());
    }
    project_snapshot
        .validate()
        .map_err(|e| format!("project snapshot invalid before repair: {e}"))?;

    let shot = project_snapshot
        .shot(shot_id)
        .ok_or_else(|| format!("unknown shot_id '{shot_id}'"))?
        .clone();
    let base_take = project_snapshot
        .take(base_take_id)
        .ok_or_else(|| format!("unknown base take '{base_take_id}'"))?
        .clone();
    if base_take.shot_id != shot_id {
        return Err(format!(
            "base take '{base_take_id}' belongs to shot '{}', not '{shot_id}'",
            base_take.shot_id
        ));
    }
    if project_snapshot.take(candidate_take_id).is_some() {
        return Err(format!(
            "refusing to reuse existing candidate take_id '{candidate_take_id}'"
        ));
    }

    let splice_branch = validate_repair_bounds(&base_take, defect, before_frame, &after)?;
    if let RepairAfter::RegenerateToCut { keyframe } = &after {
        validate_repair_keyframe_on_disk(root, keyframe)?;
    }

    let base_video_abs = resolve_workspace_path(root, &base_take.video.path);
    if !base_video_abs.is_file() {
        return Err(format!(
            "base take video missing: {}",
            base_video_abs.display()
        ));
    }
    let bridge_video_abs = resolve_workspace_path(root, bridge_video_rel);
    if !bridge_video_abs.is_file() {
        return Err(format!(
            "bridge candidate video missing: {}",
            bridge_video_abs.display()
        ));
    }
    let bridge_sha256 = sha256_file(&bridge_video_abs)
        .map_err(|e| format!("sha256 {}: {e}", bridge_video_abs.display()))?;
    let bridge_ref = FileRef {
        path: normalize_bridge_path(root, bridge_video_rel, &bridge_video_abs),
        sha256: bridge_sha256,
    };

    let out_take_rel = format!("media/repairs/{candidate_take_id}.mp4");
    let out_take_abs = root.join(&out_take_rel);
    if out_take_abs.exists() {
        return Err(format!(
            "refusing to overwrite existing repair candidate file: {}",
            out_take_abs.display()
        ));
    }

    let overlap_frames = resolve_engine_overlap(engine);
    let ffmpeg = find_ffmpeg_bin().map_err(|e| format!("locate ffmpeg: {e}"))?;
    let work_dir = root
        .join("work")
        .join("repairs")
        .join(repair_id)
        .join(candidate_take_id);

    let splice_res = match splice_repair_candidate_mp4_with_options(
        &ffmpeg,
        &SpanSpliceRequest {
            base_video: base_video_abs,
            bridge_video: bridge_video_abs,
            work_dir,
            out_video: out_take_abs.clone(),
            fps: project_snapshot.chapter.fps.max(1),
            total_shot_frames: base_take.frame_count,
            before_frame,
            branch: splice_branch,
            overlap_frames,
            allow_failed_seam_for_comparison: allow_failed_seam,
        },
        base_take.in_frame,
        cancel,
    ) {
        Ok(res) => res,
        Err(e) => {
            let _ = fs::remove_file(&out_take_abs);
            return Err(format!("splice repair candidate failed: {e}"));
        }
    };

    let out_sha256 = sha256_file(&out_take_abs)
        .map_err(|e| format!("sha256 {}: {e}", out_take_abs.display()))?;

    let mut recipe_inputs = Vec::new();
    for line_ref in &shot.lines {
        if let Some(line) = project_snapshot.line(&line_ref.line_id) {
            if let Some(audio) = &line.audio {
                push_unique_file_ref(&mut recipe_inputs, audio.clone());
            }
        }
    }
    for sid in &shot.sheet_ids {
        if let Some(sheet) = project_snapshot.sheet(sid) {
            for (_, view_ref) in sheet.views.iter_named() {
                push_unique_file_ref(&mut recipe_inputs, view_ref.clone());
            }
        }
    }
    let spans = project_snapshot.computed_shot_spans();
    if let Some(shot_span) = spans.iter().find(|s| s.shot_id == shot.id) {
        for region in &project_snapshot.chapter.bgm_regions {
            let Some((bgm_start, bgm_end)) = project_snapshot.resolve_bgm_region_frames(region)
            else {
                continue;
            };
            if bgm_start < bgm_end
                && bgm_start < shot_span.end_frame
                && bgm_end > shot_span.start_frame
            {
                push_unique_file_ref(&mut recipe_inputs, region.audio.clone());
            }
        }
    }
    let bridge_or_engine_is_mock = is_mock_asset_path(&bridge_ref.path)
        || engine.to_ascii_lowercase().contains("mock")
        || engine.to_ascii_lowercase().contains("synthetic");

    push_unique_file_ref(&mut recipe_inputs, base_take.video.clone());
    push_unique_file_ref(&mut recipe_inputs, bridge_ref);
    if let RepairAfter::RegenerateToCut { keyframe } = &after {
        push_unique_file_ref(&mut recipe_inputs, keyframe.clone());
    }

    let seam_passed = splice_res.entry_seam.passed
        && splice_res.exit_seam.as_ref().is_none_or(|ex| ex.passed);
    let seam_detail = format_seam_detail(&splice_res.entry_seam, splice_res.exit_seam.as_ref());

    let workflow_sha = if bridge_or_engine_is_mock {
        format!("repair_span_splice_{overlap_frames}f_mock")
    } else {
        format!("repair_span_splice_{overlap_frames}f")
    };

    let candidate_take = Take {
        id: candidate_take_id.to_string(),
        shot_id: shot_id.to_string(),
        origin: TakeOrigin::Repaired,
        video: FileRef {
            path: out_take_rel,
            sha256: out_sha256,
        },
        in_frame: 0,
        frame_count: splice_res.out_frame_count,
        parent_take_id: Some(base_take_id.to_string()),
        repair_id: Some(repair_id.to_string()),
        recipe: Some(Recipe {
            engine: if engine.trim().is_empty() {
                "default".to_string()
            } else {
                engine.trim().to_string()
            },
            workflow_sha,
            prompt: instruction.to_string(),
            seed: (project_snapshot.takes.len() as u64).saturating_add(1),
            inputs: recipe_inputs,
            steps: None, role_inputs: Vec::new(),
        }),
        quality_tier: Some(shot.quality_tier),
        first_frame_sha256: shot
            .current_first_frame_sha256()
            .or_else(|| base_take.first_frame_sha256.clone()),
    };

    Ok(DetachedSpliceResult {
        repair_id: repair_id.to_string(),
        base_take_id: base_take_id.to_string(),
        defect,
        before_frame,
        after,
        instruction: instruction.to_string(),
        candidate_take,
        entry_seam: splice_res.entry_seam,
        exit_seam: splice_res.exit_seam,
        ledger_png_count: splice_res.ledger_png_count,
        seam_passed,
        seam_detail,
    })
}

/// Merge ONLY the repair + candidate take delta produced by [`run_repair_splice_detached`]
/// into `live_project` and `live_history` in memory without persisting to disk yet.
pub fn merge_detached_splice_in_memory(
    live_project: &mut ProjectV4,
    live_history: &mut ProjectHistoryV4,
    mut res: DetachedSpliceResult,
) -> Result<CandidateBuildReport, String> {
    if live_project.shot(&res.candidate_take.shot_id).is_none() {
        return Err(format!(
            "cannot merge repair candidate: unknown shot '{}'",
            res.candidate_take.shot_id
        ));
    }
    if live_project.take(&res.base_take_id).is_none() {
        return Err(format!(
            "cannot merge repair candidate: unknown base take '{}'",
            res.base_take_id
        ));
    }
    if live_project.take(&res.candidate_take.id).is_some() {
        return Err(format!(
            "cannot merge repair candidate: take '{}' already exists",
            res.candidate_take.id
        ));
    }

    let pre_snapshot = live_project.clone();
    live_history.push_undo("수리 후보 생성", pre_snapshot);

    let effective_repair_id = if let Some(existing) = live_project.repair(&res.repair_id).cloned()
    {
        if !existing.is_immutable() {
            if let Some(rep) = live_project.repair_mut(&res.repair_id) {
                rep.base_take_id = res.base_take_id.clone();
                rep.defect = res.defect;
                rep.before_frame = res.before_frame;
                rep.after = res.after.clone();
                if !res.instruction.is_empty() || rep.instruction.is_empty() {
                    rep.instruction = res.instruction.clone();
                }
            }
            res.repair_id.clone()
        } else if existing.base_take_id == res.base_take_id
            && existing.defect == res.defect
            && existing.before_frame == res.before_frame
            && existing.after == res.after
        {
            res.repair_id.clone()
        } else {
            let forked_id =
                allocate_next_repair_id(live_project, live_history, &res.candidate_take.shot_id);
            live_project.repairs.push(Repair {
                id: forked_id.clone(),
                base_take_id: res.base_take_id.clone(),
                defect: res.defect,
                before_frame: res.before_frame,
                after: res.after.clone(),
                instruction: res.instruction.clone(),
                candidate_take_ids: Vec::new(),
                chosen_take_id: None,
            });
            forked_id
        }
    } else {
        live_project.repairs.push(Repair {
            id: res.repair_id.clone(),
            base_take_id: res.base_take_id.clone(),
            defect: res.defect,
            before_frame: res.before_frame,
            after: res.after.clone(),
            instruction: res.instruction.clone(),
            candidate_take_ids: Vec::new(),
            chosen_take_id: None,
        });
        res.repair_id.clone()
    };

    res.candidate_take.repair_id = Some(effective_repair_id.clone());
    let candidate_take_id = res.candidate_take.id.clone();
    let candidate_sha256 = res.candidate_take.video.sha256.clone();
    let out_frame_count = res.candidate_take.frame_count;

    live_project
        .append_take(res.candidate_take)
        .map_err(|e| format!("append candidate take: {e}"))?;

    if let Some(rep) = live_project.repair_mut(&effective_repair_id) {
        if !rep.candidate_take_ids.iter().any(|id| id == &candidate_take_id) {
            rep.candidate_take_ids.push(candidate_take_id.clone());
        }
    }

    live_history.active_repair_id = Some(effective_repair_id.clone());
    live_history.tag_last_undo_created_media(live_project);
    live_history.record_seam_verification_for_hash(
        &effective_repair_id,
        &candidate_take_id,
        &candidate_sha256,
        res.seam_passed,
        res.seam_detail,
    );

    Ok(CandidateBuildReport {
        repair_id: effective_repair_id,
        candidate_take_id,
        out_frame_count,
        entry_seam: res.entry_seam,
        exit_seam: res.exit_seam,
        ledger_png_count: res.ledger_png_count,
        seam_passed: res.seam_passed,
    })
}

/// Merge ONLY the repair + candidate take delta produced by [`run_repair_splice_detached`]
/// into `live_project` and `live_history`, preserving every concurrent edit made while the
/// detached splice ran, pushing a pre-merge undo snapshot, recording hash-bound seam
/// verification, and atomically persisting `vcue_project.json` + `vcue_history.json`.
pub fn merge_detached_splice_result(
    root: &Path,
    live_project: &mut ProjectV4,
    live_history: &mut ProjectHistoryV4,
    res: DetachedSpliceResult,
) -> Result<CandidateBuildReport, String> {
    let report = merge_detached_splice_in_memory(live_project, live_history, res)?;
    save_v4_workspace_pair(root, live_project, live_history)?;
    Ok(report)
}

/// 3-way disk-merging variant of [`merge_detached_splice_result`] for long-running CLI stages
/// (such as `run-stage --stage video_repair_bridge`), preserving concurrent external edits and
/// takes made while the detached ffmpeg splice ran. Returns `(report, new_project_sha256)`.
pub fn merge_detached_splice_result_merging_disk(
    root: &Path,
    base_project: Option<&ProjectV4>,
    expected_disk_sha: Option<&str>,
    live_project: &mut ProjectV4,
    live_history: &mut ProjectHistoryV4,
    res: DetachedSpliceResult,
) -> Result<(CandidateBuildReport, String), String> {
    let report = merge_detached_splice_in_memory(live_project, live_history, res)?;
    let new_sha = save_v4_workspace_pair_merging_disk(
        root,
        base_project,
        expected_disk_sha,
        live_project,
        live_history,
    )?;
    Ok((report, new_sha))
}
