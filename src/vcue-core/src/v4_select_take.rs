//! Non-destructive `select-take` command: selects an existing take for a shot under
//! `WorkspaceLockGuard`, recording an undo snapshot, strictly preserving `approved_take_id`,
//! and matching the desktop GUI's frame-count mismatch rule.

use crate::commands::{CommandOutcome, DispatchOptions};
use crate::v4_workflow::{load_v4_workspace, save_v4_workspace_pair_unlocked};
use crate::v4_workspace_merge::WorkspaceLockGuard;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::path::Path;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SelectTakeReport {
    pub shot_id: String,
    pub take_id: String,
    pub previous_take_id: Option<String>,
    pub approved_take_id: Option<String>,
    pub changed: bool,
    pub take_frame_count: u32,
    pub shot_duration_frames: u32,
    pub frame_count_mismatch: bool,
    pub undo_depth: usize,
}

fn validate_shot_and_take(
    project: &vcue_model::ProjectV4,
    shot_id: &str,
    take_id: &str,
) -> Result<(vcue_model::Shot, vcue_model::Take), String> {
    let shot = project
        .shot(shot_id)
        .cloned()
        .ok_or_else(|| format!("shot '{shot_id}' not found in workspace"))?;
    let take = project
        .take(take_id)
        .cloned()
        .ok_or_else(|| format!("take '{take_id}' not found in workspace"))?;
    if take.shot_id != shot.id {
        return Err(format!(
            "take '{}' belongs to shot '{}', not shot '{}'",
            take.id, take.shot_id, shot.id
        ));
    }
    Ok((shot, take))
}

/// Selects an existing take for `shot_id` in `workspace_dir` under `WorkspaceLockGuard`.
///
/// Matches desktop GUI (`action_select_shot_version`) semantics:
/// - Refuses without mutating disk if `shot_id` or `take_id` does not exist or `take.shot_id != shot_id`.
/// - Strictly preserves `shot.approved_take_id` and `shot.duration_frames`.
/// - Allows takes whose `frame_count != shot.duration_frames` (clamping `history.playhead_frame`
///   if this shot is currently selected, and reporting `frame_count_mismatch: true`).
/// - Pushes an undo snapshot whenever `selected_take_id` actually changes.
pub fn select_shot_take(
    workspace_dir: &Path,
    shot_id: &str,
    take_id: &str,
) -> Result<SelectTakeReport, String> {
    let _lock = WorkspaceLockGuard::acquire(workspace_dir)?;
    let (mut project, mut history) = load_v4_workspace(workspace_dir)?;
    let (shot, take) = validate_shot_and_take(&project, shot_id, take_id)?;

    let previous_take_id = shot.selected_take_id.clone();
    let approved_take_id = shot.approved_take_id.clone();
    let changed = previous_take_id.as_deref() != Some(take.id.as_str());
    let max_f = take
        .frame_count
        .max(1)
        .min(shot.duration_frames.max(1))
        .saturating_sub(1);
    let mut playhead_clamped = false;

    if changed {
        let undo_label = format!("Select take {} for {}", take.id, shot.id);
        history.push_undo(undo_label, project.clone());
        if let Some(shot_mut) = project.shot_mut(&shot.id) {
            shot_mut.selected_take_id = Some(take.id.clone());
        }
    }
    if history.selected_shot_id.as_deref() == Some(shot.id.as_str())
        && history.playhead_frame > max_f
    {
        history.playhead_frame = max_f;
        playhead_clamped = true;
    }

    if changed || playhead_clamped {
        save_v4_workspace_pair_unlocked(workspace_dir, &project, &history)?;
    }

    Ok(SelectTakeReport {
        shot_id: shot.id,
        take_id: take.id,
        previous_take_id,
        approved_take_id,
        changed,
        take_frame_count: take.frame_count,
        shot_duration_frames: shot.duration_frames,
        frame_count_mismatch: take.frame_count != shot.duration_frames,
        undo_depth: history.undo_stack.len(),
    })
}

const ALLOWED_SELECT_TAKE_KEYS: &[&str] = &["shot", "take"];

pub(crate) fn cmd_select_take(
    root: &Path,
    args: &Value,
    opts: &DispatchOptions,
) -> CommandOutcome {
    if let Some(map) = args.as_object() {
        for key in map.keys() {
            if !ALLOWED_SELECT_TAKE_KEYS.contains(&key.as_str()) {
                return CommandOutcome::err(
                    "select-take",
                    2,
                    opts.dry_run,
                    format!("unknown flag '--{}'", key.replace('_', "-")),
                );
            }
        }
    }

    let shot_id = match args.get("shot").and_then(|v| v.as_str()).map(str::trim) {
        Some(s) if !s.is_empty() && !s.starts_with('-') => s,
        _ => {
            return CommandOutcome::err(
                "select-take",
                2,
                opts.dry_run,
                "missing required flag --shot <shot_id>",
            )
        }
    };
    let take_id = match args.get("take").and_then(|v| v.as_str()).map(str::trim) {
        Some(s) if !s.is_empty() && !s.starts_with('-') => s,
        _ => {
            return CommandOutcome::err(
                "select-take",
                2,
                opts.dry_run,
                "missing required flag --take <take_id>",
            )
        }
    };

    if opts.dry_run {
        let (project, history) = match load_v4_workspace(root) {
            Ok(v) => v,
            Err(e) => return CommandOutcome::err("select-take", 1, true, e),
        };
        let (shot, take) = match validate_shot_and_take(&project, shot_id, take_id) {
            Ok(v) => v,
            Err(e) => return CommandOutcome::err("select-take", 1, true, e),
        };
        let changed = shot.selected_take_id.as_deref() != Some(take.id.as_str());
        let report = SelectTakeReport {
            shot_id: shot.id,
            take_id: take.id,
            previous_take_id: shot.selected_take_id,
            approved_take_id: shot.approved_take_id,
            changed,
            take_frame_count: take.frame_count,
            shot_duration_frames: shot.duration_frames,
            frame_count_mismatch: take.frame_count != shot.duration_frames,
            undo_depth: history.undo_stack.len(),
        };
        let human = format!(
            "select-take (dry-run): shot={} take={} prev={} approved={} changed={} ({}f vs {}f)",
            report.shot_id,
            report.take_id,
            report.previous_take_id.as_deref().unwrap_or("<none>"),
            report.approved_take_id.as_deref().unwrap_or("<none>"),
            report.changed,
            report.take_frame_count,
            report.shot_duration_frames,
        );
        return CommandOutcome::ok(
            "select-take",
            true,
            json!({ "status": "dry_run", "result": report }),
            human,
        );
    }

    match select_shot_take(root, shot_id, take_id) {
        Ok(report) => {
            let mismatch_note = if report.frame_count_mismatch {
                format!(
                    " [length mismatch: take={}f, shot={}f]",
                    report.take_frame_count, report.shot_duration_frames
                )
            } else {
                String::new()
            };
            let human = format!(
                "select-take: shot={} take={} prev={} approved={} changed={} undo_depth={}{}",
                report.shot_id,
                report.take_id,
                report.previous_take_id.as_deref().unwrap_or("<none>"),
                report.approved_take_id.as_deref().unwrap_or("<none>"),
                report.changed,
                report.undo_depth,
                mismatch_note,
            );
            CommandOutcome::ok(
                "select-take",
                false,
                json!({ "status": "ok", "result": report }),
                human,
            )
        }
        Err(e) => CommandOutcome::err("select-take", 1, false, e),
    }
}
