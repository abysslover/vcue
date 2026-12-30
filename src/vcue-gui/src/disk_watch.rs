//! V10 Zero-Refresh Auto Hot-Reload (`1s` disk watcher for `vcue_project.json` and
//! `vcue_remarks.json`).
//!
//! - Tracks `(mtime, len, inode)` stamps so internal GUI saves never trigger needless self-reloads.
//! - Reloads `vcue_remarks.json` silently without interrupting playback when a background Lico
//!   thread or CLI command writes a reply or flags `fixed_watch_again`.
//! - Hot-reloads `vcue_project.json` when an external CLI (`vcue import-take`) updates takes,
//!   strictly preserving `(shot_id, playhead_frame, active_tab, review.review_loop_mode,
//!   review.review_range_start, review.review_range_end)` and never crashing on half-written JSON.

use crate::state::WorkbenchState;
use crate::state_types::DiskFileStamp;
use crate::workspace::scan_candidate_videos;
use std::fs;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};
use vcue_core::{
    load_remarks, load_v4_workspace_recovering_history, merge_external_disk_history,
    merge_external_disk_project, save_v4_workspace_pair_merging_disk_no_fsync,
    workspace_project_sha256, ReviewLoopMode,
};
use vcue_gui_primitives::controls::{Action, TextInputTarget};
use vcue_model::{
    audit_project_tiers_with_history, PROJECT_V4_FILENAME, REMARKS_V1_FILENAME,
};

/// Stable entity IDs captured immediately before `Action::BlurTextInput` commits and 3-way merges
/// external disk changes, so a pending click `Action` can be safely remapped to its intended
/// target (or cancelled if the target was deleted externally).
#[derive(Clone, Debug)]
pub struct PreBlurActionSnapshot {
    pub shot_ids: Vec<String>,
    pub line_ids: Vec<String>,
    pub sheet_ids: Vec<String>,
    pub bgm_candidate_ids: Vec<String>,
    pub compare_take_ids: Vec<String>,
    pub first_frame_ids: Vec<String>,
    /// Per-character `(character_id, occ_index_within_same_id, total_count_of_same_id)`
    /// so duplicate `character_id` entries remain unambiguous across blur merges.
    pub blocking_char_ids: Vec<(String, usize, usize)>,
    pub blocking_keyframe_paths: Vec<String>,
    pub candidate_paths: Vec<PathBuf>,
    pub remark_ids: Vec<String>,
    pub selected_shot_id: Option<String>,
    pub selected_sheet_id: Option<String>,
}

const DISK_WATCH_POLL_INTERVAL: Duration = Duration::from_millis(1000);
const EXTERNAL_RELOAD_COALESCE_WINDOW: Duration = Duration::from_millis(180);
pub(crate) const INTERACTIVE_SAVE_LOCK_TIMEOUT: Duration = Duration::from_millis(25);
pub(crate) const SAVE_RETRY_INTERVAL: Duration = Duration::from_millis(150);
pub(crate) const QUIT_FLUSH_LOCK_TIMEOUT: Duration = Duration::from_secs(5);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum PersistOutcome {
    Saved,
    DeferredWaitingLock,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum UndoRedoError {
    Empty,
    Failed(String),
}

pub(crate) fn is_lock_busy_err(err: &str) -> bool {
    err.contains("timed out") || err.contains("workspace lock") || err.contains("WouldBlock")
}

pub(crate) fn file_disk_stamp(path: &Path) -> Option<DiskFileStamp> {
    let meta = fs::metadata(path).ok()?;
    let mtime = meta.modified().ok()?;
    let len = meta.len();
    #[cfg(unix)]
    let ino = {
        use std::os::unix::fs::MetadataExt;
        meta.ino()
    };
    #[cfg(not(unix))]
    let ino = 0u64;
    Some((mtime, len, ino))
}

impl WorkbenchState {
    /// Record the current on-disk stamp, SHA-256, and baseline snapshot of `vcue_project.json`
    /// after an internal load or save.
    pub(crate) fn record_project_disk_stamp(&mut self) {
        if self.is_demo || !self.project_loaded {
            return;
        }
        self.v0.project_disk_stamp =
            file_disk_stamp(&self.workspace_dir.join(PROJECT_V4_FILENAME));
        self.v0.last_saved_project_sha = workspace_project_sha256(&self.workspace_dir);
        self.v0.last_saved_project_snapshot = Some(self.project.clone());
    }

    /// Re-resolve `selected_shot`, `selected_line`, and `selected_sheet` by stable entity ID
    /// after an external merge, hot-reload, or undo/redo (clamping safely if deleted).
    pub(crate) fn resync_selection_by_ids(
        &mut self,
        preferred_shot_id: Option<&str>,
        preferred_line_id: Option<&str>,
        preferred_sheet_id: Option<&str>,
    ) {
        let max_shot = self.project.chapter.shot_ids.len().saturating_sub(1);
        self.selected_shot = preferred_shot_id
            .and_then(|sid| self.project.chapter.shot_ids.iter().position(|id| id == sid))
            .unwrap_or_else(|| self.selected_shot.min(max_shot));
        self.shot_scroll = self.shot_scroll.min(max_shot);
        self.history.selected_shot_id = self.current_shot().map(|s| s.id.clone());

        let max_line = self.project.lines.len().saturating_sub(1);
        self.selected_line = preferred_line_id
            .and_then(|lid| self.project.lines.iter().position(|l| l.id == lid))
            .unwrap_or_else(|| self.selected_line.min(max_line));
        self.line_scroll = self.line_scroll.min(max_line);

        let max_sheet = self.project.sheets.len().saturating_sub(1);
        self.selected_sheet = preferred_sheet_id
            .and_then(|sid| self.project.sheets.iter().position(|s| s.id == sid))
            .unwrap_or_else(|| self.selected_sheet.min(max_sheet));
    }

    /// Capture stable entity IDs immediately before `Action::BlurTextInput` triggers a 3-way merge.
    pub fn capture_pre_blur_snapshot(&self) -> PreBlurActionSnapshot {
        let cur_shot = self.current_shot();
        PreBlurActionSnapshot {
            shot_ids: self.project.chapter.shot_ids.clone(),
            line_ids: self.project.lines.iter().map(|l| l.id.clone()).collect(),
            sheet_ids: self.project.sheets.iter().map(|s| s.id.clone()).collect(),
            bgm_candidate_ids: self
                .project
                .chapter
                .bgm_candidates
                .iter()
                .map(|c| c.id.clone())
                .collect(),
            compare_take_ids: self.compare_take_ids(),
            first_frame_ids: cur_shot
                .map(|s| s.first_frames.iter().map(|f| f.id.clone()).collect())
                .unwrap_or_default(),
            blocking_char_ids: cur_shot
                .and_then(|s| s.blocking.as_ref())
                .map(|b| {
                    let mut totals = std::collections::HashMap::<&str, usize>::new();
                    for c in &b.characters {
                        *totals.entry(c.character_id.as_str()).or_insert(0) += 1;
                    }
                    let mut seen = std::collections::HashMap::<&str, usize>::new();
                    b.characters
                        .iter()
                        .map(|c| {
                            let id = c.character_id.as_str();
                            let occ = *seen.get(id).unwrap_or(&0);
                            seen.insert(id, occ + 1);
                            let total = *totals.get(id).unwrap_or(&1);
                            (c.character_id.clone(), occ, total)
                        })
                        .collect()
                })
                .unwrap_or_default(),
            blocking_keyframe_paths: cur_shot
                .and_then(|s| s.blocking.as_ref())
                .map(|b| {
                    b.animatic_2d
                        .keyframes
                        .iter()
                        .map(|k| k.path.clone())
                        .collect()
                })
                .unwrap_or_default(),
            candidate_paths: self.candidate_files.clone(),
            remark_ids: self.remarks.items.iter().map(|r| r.id.clone()).collect(),
            selected_shot_id: cur_shot.map(|s| s.id.clone()),
            selected_sheet_id: self
                .project
                .sheets
                .get(self.selected_sheet)
                .map(|s| s.id.clone()),
        }
    }

    /// Remap any index-based `Action` captured before `Action::BlurTextInput` onto the latest
    /// post-merge entity indices using stable IDs. Returns `None` if the target entity was
    /// removed externally during the merge so the caller cancels safely without mutating neighbors.
    pub fn remap_action_after_blur(
        &self,
        action: Action,
        snap: &PreBlurActionSnapshot,
    ) -> Option<Action> {
        let remap_shot = |idx: usize| -> Option<usize> {
            let sid = snap.shot_ids.get(idx)?;
            self.project.chapter.shot_ids.iter().position(|id| id == sid)
        };
        let remap_line = |idx: usize| -> Option<usize> {
            let lid = snap.line_ids.get(idx)?;
            self.project.lines.iter().position(|l| &l.id == lid)
        };
        let remap_sheet = |idx: usize| -> Option<usize> {
            let sid = snap.sheet_ids.get(idx)?;
            self.project.sheets.iter().position(|s| &s.id == sid)
        };
        let remap_bgm = |idx: usize| -> Option<usize> {
            let cid = snap.bgm_candidate_ids.get(idx)?;
            self.project
                .chapter
                .bgm_candidates
                .iter()
                .position(|c| &c.id == cid)
        };
        let remap_compare = |idx: usize| -> Option<usize> {
            let tid = snap.compare_take_ids.get(idx)?;
            self.compare_take_ids().iter().position(|id| id == tid)
        };
        let remap_first_frame = |idx: usize| -> Option<usize> {
            let fid = snap.first_frame_ids.get(idx)?;
            self.current_shot()?
                .first_frames
                .iter()
                .position(|f| &f.id == fid)
        };
        let remap_blocking_char = |idx: usize| -> Option<usize> {
            let (cid, occ, expected_count) = snap.blocking_char_ids.get(idx)?;
            let chars = &self.current_shot()?.blocking.as_ref()?.characters;
            let matching: Vec<usize> = chars
                .iter()
                .enumerate()
                .filter_map(|(i, c)| (&c.character_id == cid).then_some(i))
                .collect();
            if matching.len() != *expected_count {
                return None;
            }
            matching.get(*occ).copied()
        };
        let remap_blocking_kf = |idx: usize| -> Option<usize> {
            let path = snap.blocking_keyframe_paths.get(idx)?;
            self.current_shot()?
                .blocking
                .as_ref()?
                .animatic_2d
                .keyframes
                .iter()
                .position(|k| &k.path == path)
        };
        let remap_candidate = |idx: usize| -> Option<usize> {
            let path = snap.candidate_paths.get(idx)?;
            self.candidate_files.iter().position(|p| p == path)
        };
        let remap_remark = |idx: usize| -> Option<usize> {
            let rid = snap.remark_ids.get(idx)?;
            self.remarks.items.iter().position(|r| &r.id == rid)
        };
        let selected_shot_ok = || match snap.selected_shot_id.as_deref() {
            Some(sid) => self.project.chapter.shot_ids.iter().any(|id| id == sid),
            None => true,
        };
        let selected_sheet_ok = || match snap.selected_sheet_id.as_deref() {
            Some(sid) => self.project.sheets.iter().any(|s| s.id == sid),
            None => true,
        };

        match action {
            Action::SelectShot(i) => Some(Action::SelectShot(remap_shot(i)?)),
            Action::SelectSegment(i) => Some(Action::SelectSegment(remap_shot(i)?)),
            Action::JumpToScriptShot(i) => Some(Action::JumpToScriptShot(remap_shot(i)?)),
            Action::DeleteShot(i) => Some(Action::DeleteShot(remap_shot(i)?)),
            Action::MoveShotUp(i) => Some(Action::MoveShotUp(remap_shot(i)?)),
            Action::MoveShotDown(i) => Some(Action::MoveShotDown(remap_shot(i)?)),
            Action::SetShotTier(i, code) => Some(Action::SetShotTier(remap_shot(i)?, code)),
            Action::CycleShotTier(i) => Some(Action::CycleShotTier(remap_shot(i)?)),

            Action::SelectLine(i) => Some(Action::SelectLine(remap_line(i)?)),
            Action::DeleteLine(i) => Some(Action::DeleteLine(remap_line(i)?)),
            Action::ToggleLineShotAssignment(i) => {
                if !selected_shot_ok() {
                    return None;
                }
                Some(Action::ToggleLineShotAssignment(remap_line(i)?))
            }
            Action::NudgeShotLineOffset(i, d) => {
                if !selected_shot_ok() {
                    return None;
                }
                Some(Action::NudgeShotLineOffset(remap_line(i)?, d))
            }
            Action::GenerateVoiceMock(i) => Some(Action::GenerateVoiceMock(remap_line(i)?)),

            Action::SelectSheet(i) => Some(Action::SelectSheet(remap_sheet(i)?)),
            Action::SelectCharacter(i) => Some(Action::SelectCharacter(remap_sheet(i)?)),
            Action::OpenSheetLightbox(si, ai) => {
                Some(Action::OpenSheetLightbox(remap_sheet(si)?, ai))
            }
            Action::GenerateSheetMock(i) => Some(Action::GenerateSheetMock(remap_sheet(i)?)),
            Action::ToggleSheetLock | Action::EditSheetFork => {
                selected_sheet_ok().then_some(action)
            }

            Action::SelectCompareTake(i) => {
                if !selected_shot_ok() {
                    return None;
                }
                Some(Action::SelectCompareTake(remap_compare(i)?))
            }
            Action::SelectTake(ref tid)
            | Action::PreviewShotTake(ref tid)
            | Action::InsertVersionToRemark(ref tid) => {
                if !selected_shot_ok() {
                    return None;
                }
                let sid = self.current_shot().map(|s| s.id.as_str())?;
                self.project
                    .take(tid)
                    .filter(|t| t.shot_id == sid)
                    .map(|_| action)
            }
            Action::SelectFirstFrame(i) => {
                if !selected_shot_ok() {
                    return None;
                }
                Some(Action::SelectFirstFrame(remap_first_frame(i)?))
            }
            Action::ApproveFirstFrame(i) => {
                if !selected_shot_ok() {
                    return None;
                }
                Some(Action::ApproveFirstFrame(remap_first_frame(i)?))
            }
            Action::SelectMainBgmCandidate(i) => {
                Some(Action::SelectMainBgmCandidate(remap_bgm(i)?))
            }
            Action::TogglePlayBgmCandidate(i) => {
                Some(Action::TogglePlayBgmCandidate(remap_bgm(i)?))
            }
            Action::SeekBgmCandidate(i, r) => Some(Action::SeekBgmCandidate(remap_bgm(i)?, r)),

            Action::SelectBlockingChar(i) => {
                if !selected_shot_ok() {
                    return None;
                }
                Some(Action::SelectBlockingChar(remap_blocking_char(i)?))
            }
            Action::SelectStageHandle(0, i) => {
                if !selected_shot_ok() {
                    return None;
                }
                Some(Action::SelectStageHandle(0, remap_blocking_char(i)?))
            }
            Action::MoveBlockingCharTo(i, x, z) => {
                if !selected_shot_ok() {
                    return None;
                }
                Some(Action::MoveBlockingCharTo(remap_blocking_char(i)?, x, z))
            }
            Action::NudgeBlockingCharYaw(i, d) => {
                if !selected_shot_ok() {
                    return None;
                }
                Some(Action::NudgeBlockingCharYaw(remap_blocking_char(i)?, d))
            }
            Action::CycleBlockingCharPose(i) => {
                if !selected_shot_ok() {
                    return None;
                }
                Some(Action::CycleBlockingCharPose(remap_blocking_char(i)?))
            }
            Action::RemoveBlockingChar(i) => {
                if !selected_shot_ok() {
                    return None;
                }
                Some(Action::RemoveBlockingChar(remap_blocking_char(i)?))
            }
            Action::ImportCandidateFromFile(i) => {
                if !selected_shot_ok() {
                    return None;
                }
                Some(Action::ImportCandidateFromFile(remap_candidate(i)?))
            }
            Action::RemoveBlockingKeyframe(i) => {
                if !selected_shot_ok() {
                    return None;
                }
                Some(Action::RemoveBlockingKeyframe(remap_blocking_kf(i)?))
            }

            Action::AdjustShotDuration(_)
            | Action::ApproveSelectedTake
            | Action::GenerateShotVideoMock
            | Action::PromoteShotVideo
            | Action::GenerateKeyframeMock
            | Action::ToggleNoFirstFrame
            | Action::AdoptCandidate
            | Action::GenerateRepairCandidateMock
            | Action::SetBlockingMode(_)
            | Action::AssignBlockingSet(_)
            | Action::AddBlockingChar
            | Action::MoveBlockingCameraTo(_, _)
            | Action::MoveBlockingTargetTo(_, _)
            | Action::MoveSelectedBlockingEntityTo(_, _)
            | Action::NudgeBlockingFocal(_)
            | Action::ToggleBlockingRainbow
            | Action::ToggleBlockingPanZoom
            | Action::RenderBlockingAnimatic2D
            | Action::RenderBlenderPasses
            | Action::OpenInBlender
            | Action::ReimportBlenderPasses => selected_shot_ok().then_some(action),

            Action::WatchRemarkRange(i) => Some(Action::WatchRemarkRange(remap_remark(i)?)),
            Action::ToggleRemarkDetail(i) => Some(Action::ToggleRemarkDetail(remap_remark(i)?)),
            Action::ResolveRemark(i) => Some(Action::ResolveRemark(remap_remark(i)?)),
            Action::CarryForwardRemark(i) => Some(Action::CarryForwardRemark(remap_remark(i)?)),
            Action::RetryRemarkLico(i) => Some(Action::RetryRemarkLico(remap_remark(i)?)),
            other => Some(other),
        }
    }

    /// Resolve a pointer-click `Action` when a text input may be focused: captures pre-blur IDs,
    /// commits/merges via `Action::BlurTextInput`, and remaps the action onto post-merge indices.
    /// Returns `None` (with a localized status message) if the target was deleted externally.
    pub fn resolve_click_with_blur(&mut self, action: Action) -> Option<Action> {
        self.commit_active_ime_preedit_before_transition();
        let same_focus = matches!(
            (&action, self.focused_text_input),
            (Action::FocusTextInput(next) | Action::FocusTextInputAt(next, _, _), Some(cur)) if *next == cur
        ) || matches!((&action, self.focused_text_input), (Action::InsertVersionToRemark(_), Some(TextInputTarget::RemarkInput)));
        if self.focused_text_input.is_some() && !same_focus {
            let snap = self.capture_pre_blur_snapshot();
            self.apply_action(Action::BlurTextInput);
            match self.remap_action_after_blur(action, &snap) {
                Some(remapped) => Some(remapped),
                None => {
                    self.status_line = self.i18n.t("status.target_removed_external").to_string();
                    None
                }
            }
        } else {
            Some(action)
        }
    }

    /// Shared click-dispatch entrypoint used by both the native window host and integration tests.
    pub fn dispatch_click_with_blur_remap(&mut self, action: Action) -> bool {
        let Some(resolved) = self.resolve_click_with_blur(action) else {
            return false;
        };
        self.apply_action(resolved)
    }

    /// Persist `vcue_project.json` + `vcue_history.json` under the workspace mutation lock,
    /// performing a 3-way merge of any externally written takes/selections/first_frames/audio/BGM
    /// so concurrent CLI/GPU writers are never silently overwritten, and re-syncing GUI
    /// selection indices (`selected_shot`, `selected_line`, `selected_sheet`) by stable ID.
    pub(crate) fn persist_workspace_merging_disk(&mut self) -> Result<(), String> {
        self.persist_workspace_merging_disk_with_timeout(INTERACTIVE_SAVE_LOCK_TIMEOUT)
    }

    pub(crate) fn persist_workspace_merging_disk_with_timeout(
        &mut self,
        timeout: Duration,
    ) -> Result<(), String> {
        let prev_shot_id = self.current_shot().map(|s| s.id.clone());
        let prev_shot_idx = self.selected_shot;
        let prev_shot_ids = self.project.chapter.shot_ids.clone();
        let prev_line_id = self.project.lines.get(self.selected_line).map(|l| l.id.clone());
        let prev_sheet_id = self.project.sheets.get(self.selected_sheet).map(|s| s.id.clone());
        let prev_takes = self.project.takes.len();
        let prev_cur_sel = self.current_shot().and_then(|s| s.selected_take_id.clone());
        let prev_playhead = self.playhead_frame;
        let was_playing = self.playing;
        let saved_repair_draft = (self.focused_text_input == Some(TextInputTarget::RepairInstruction))
            .then(|| self.repair_instruction.clone());

        self.history.selected_shot_id = prev_shot_id.clone();
        self.history.playhead_frame = self.playhead_frame;
        self.async_ui.history_save_worker.cancel_pending_and_wait();
        let merge_base = self.v0.last_saved_project_snapshot.clone();

        let (new_sha, merged_disk_proj, sync_paths) = match save_v4_workspace_pair_merging_disk_no_fsync(
            &self.workspace_dir,
            self.v0.last_saved_project_snapshot.as_ref(),
            self.v0.last_saved_project_sha.as_deref(),
            &mut self.project,
            &mut self.history,
            timeout,
        ) {
            Ok(res) => {
                self.async_ui.pending_workspace_save = false;
                self.async_ui.next_save_retry_at = None;
                self.clear_disk_save_error();
                res
            }
            Err(e) if is_lock_busy_err(&e) => {
                self.async_ui.pending_workspace_save = true;
                self.async_ui.next_save_retry_at = Some(Instant::now() + SAVE_RETRY_INTERVAL);
                self.status_line = self.i18n.t("status.save_waiting_lock").to_string();
                return Err(e);
            }
            Err(e) => {
                self.record_disk_save_error(e.clone(), true);
                return Err(e);
            }
        };
        self.async_ui.fsync_worker.request(sync_paths);
        let merged_audio_changed = merged_disk_proj.is_some()
            && self.did_merged_project_change_audio(merge_base.as_ref());
        if let (Some(base), Some(disk_proj)) = (merge_base, merged_disk_proj) {
            if base != disk_proj {
                self.record_external_diff_for_history(base, disk_proj);
            }
        }
        self.v0.last_saved_project_sha = Some(new_sha);
        self.v0.last_saved_project_snapshot = Some(self.project.clone());
        self.v0.project_disk_stamp = file_disk_stamp(&self.workspace_dir.join(PROJECT_V4_FILENAME));

        let merged_shot_id = self.history.selected_shot_id.clone().or(prev_shot_id.clone());
        self.resync_selection_by_ids(
            merged_shot_id.as_deref(),
            prev_line_id.as_deref(),
            prev_sheet_id.as_deref(),
        );

        let shot_order_changed = self.project.chapter.shot_ids != prev_shot_ids;
        let new_shot_id = self.current_shot().map(|s| s.id.clone());
        let shot_changed = new_shot_id != prev_shot_id || self.selected_shot != prev_shot_idx;
        let new_cur_sel = self.current_shot().and_then(|s| s.selected_take_id.clone());
        let takes_changed = self.project.takes.len() != prev_takes || new_cur_sel != prev_cur_sel;

        if takes_changed || shot_order_changed || shot_changed {
            self.retain_valid_take_hash_cache();
            self.retain_valid_proxy_caches();
            self.proxy_prefetcher.reset();
            self.tier_summary = audit_project_tiers_with_history(&self.project, Some(&self.history));
            self.candidate_files = scan_candidate_videos(&self.workspace_dir);
        }
        if merged_audio_changed || shot_order_changed || shot_changed {
            self.invalidate_audio_caches_after_external_change();
        }
        if shot_order_changed || shot_changed {
            let preserved_frame = prev_playhead.min(self.current_shot_frames().saturating_sub(1));
            self.sync_shot_context_inner(Some(preserved_frame), !self.is_text_input_active());
            if new_shot_id == prev_shot_id {
                if let Some(draft) = saved_repair_draft {
                    self.repair_instruction = draft;
                }
                self.playing = was_playing;
            }
        }
        self.clamp_active_text_cursor();
        self.record_persisted_watch_position();
        Ok(())
    }

    /// Record the current on-disk stamp of `vcue_remarks.json` after an internal load or save.
    pub(crate) fn record_remarks_disk_stamp(&mut self) {
        if self.is_demo || !self.project_loaded {
            return;
        }
        self.v0.remarks_disk_stamp = file_disk_stamp(&self.workspace_dir.join(REMARKS_V1_FILENAME));
    }

    /// Snapshot both `vcue_project.json` and `vcue_remarks.json` stamps for the active workspace.
    pub(crate) fn sync_disk_watch_stamps(&mut self) {
        self.record_project_disk_stamp();
        self.record_remarks_disk_stamp();
        self.record_persisted_watch_position();
        self.v0.last_watch_poll = Some(Instant::now());
    }

    /// Throttled + coalescing wrapper called from the native window event loop:
    /// merges rapid consecutive external saves within `EXTERNAL_RELOAD_COALESCE_WINDOW` into one reload.
    pub fn poll_external_disk_changes_throttled(&mut self) -> bool {
        if self.is_demo || !self.project_loaded || self.is_text_input_active() {
            return false;
        }
        if self.async_ui.pending_project_reload_stamp.is_some() {
            return self.poll_external_disk_changes_coalesced(EXTERNAL_RELOAD_COALESCE_WINDOW);
        }
        if let Some(last) = self.v0.last_watch_poll {
            if last.elapsed() < DISK_WATCH_POLL_INTERVAL {
                return false;
            }
        }
        self.poll_external_disk_changes_coalesced(EXTERNAL_RELOAD_COALESCE_WINDOW)
    }

    /// Coalescing external disk watcher: when `vcue_project.json` changes rapidly in a burst,
    /// waits until writes settle for `debounce` before executing a single non-blocking hot-reload.
    pub fn poll_external_disk_changes_coalesced(&mut self, debounce: Duration) -> bool {
        if self.is_demo || !self.project_loaded || self.is_text_input_active() {
            return false;
        }
        self.v0.last_watch_poll = Some(Instant::now());

        let proj_path = self.workspace_dir.join(PROJECT_V4_FILENAME);
        let rem_path = self.workspace_dir.join(REMARKS_V1_FILENAME);
        let cur_proj_stamp = file_disk_stamp(&proj_path);
        let cur_rem_stamp = file_disk_stamp(&rem_path);
        let mut changed = false;

        if cur_proj_stamp != self.v0.project_disk_stamp {
            if cur_proj_stamp.is_none() {
                self.async_ui.pending_project_reload_stamp = None;
                self.async_ui.pending_project_reload_at = None;
                self.v0.project_disk_stamp = None;
                self.record_disk_save_error(format!("{PROJECT_V4_FILENAME} missing or unreadable on disk"), false);
                changed = true;
            } else if debounce.is_zero() {
                self.async_ui.pending_project_reload_stamp = None;
                self.async_ui.pending_project_reload_at = None;
                changed |= self.hot_reload_external_project(cur_proj_stamp);
            } else if self.async_ui.pending_project_reload_stamp != cur_proj_stamp {
                self.async_ui.pending_project_reload_stamp = cur_proj_stamp;
                self.async_ui.pending_project_reload_at = Some(Instant::now());
            } else if self.async_ui.pending_project_reload_at.is_some_and(|t| t.elapsed() >= debounce) {
                let stamp = self.async_ui.pending_project_reload_stamp.take();
                self.async_ui.pending_project_reload_at = None;
                changed |= self.hot_reload_external_project(stamp);
            }
        } else {
            self.async_ui.pending_project_reload_stamp = None;
            self.async_ui.pending_project_reload_at = None;
        }

        if cur_rem_stamp != self.v0.remarks_disk_stamp {
            changed |= self.hot_reload_external_remarks(cur_rem_stamp);
        }
        changed
    }

    /// Immediate external disk poll (used by CLI/tests and direct reload probes).
    pub fn poll_external_disk_changes(&mut self) -> bool {
        self.poll_external_disk_changes_coalesced(Duration::ZERO)
    }

    fn hot_reload_external_project(&mut self, new_stamp: Option<DiskFileStamp>) -> bool {
        let (new_project, new_history, _hist_warn) = match load_v4_workspace_recovering_history(&self.workspace_dir) {
            Ok(v) => v,
            Err(e) => {
                self.record_disk_save_error(format!("Failed to load {PROJECT_V4_FILENAME}: {e}"), false);
                self.v0.project_disk_stamp = new_stamp;
                return true;
            }
        };

        let saved_shot_id = self.current_shot().map(|s| s.id.clone());
        let saved_selected_take_id = self.current_shot().and_then(|s| s.selected_take_id.clone());
        let saved_compare_take_id = self.compare_take_id.clone();
        let default_compare_take_id = saved_selected_take_id.or_else(|| {
            saved_shot_id.as_deref().and_then(|sid| {
                self.project.takes.iter().find(|t| t.shot_id == sid).map(|t| t.id.clone())
            })
        });
        let was_explicit_preview = saved_compare_take_id.is_some()
            && saved_compare_take_id != default_compare_take_id;
        let saved_line_id = self.project.lines.get(self.selected_line).map(|l| l.id.clone());
        let saved_sheet_id = self.project.sheets.get(self.selected_sheet).map(|s| s.id.clone());
        let saved_playhead = self.playhead_frame;
        let saved_tab = self.active_tab;
        let saved_loop_mode = self.review.review_loop_mode;
        let saved_range_start = self.review.review_range_start;
        let saved_range_end = self.review.review_range_end;
        let saved_playing = self.playing;
        let prev_mix_key = self.current_chapter_mix_input_key();

        let prev_base = self.v0.last_saved_project_snapshot.clone();
        let had_disk_error = self.v0.disk_save_error.is_some();
        let disk_watch_pos = (new_history.selected_shot_id.clone(), new_history.playhead_frame);
        let preserve_local = self.async_ui.pending_workspace_save || self.dirty;
        let disk_changed_from_base = prev_base.as_ref().is_some_and(|b| b != &new_project);
        if preserve_local {
            // Preserve pending local mutations via 3-way merge against external disk state!
            merge_external_disk_history(&new_history, &mut self.history);
            merge_external_disk_project(prev_base.as_ref(), &new_project, &mut self.project, &mut self.history);
            if let Some(base) = prev_base {
                if base != new_project {
                    self.record_external_diff_for_history(base, new_project.clone());
                }
            }
            self.v0.project_disk_stamp = new_stamp;
            self.v0.last_saved_project_sha = workspace_project_sha256(&self.workspace_dir);
            self.v0.last_saved_project_snapshot = Some(new_project);
        } else {
            let mut incoming_history = new_history;
            self.transfer_history_epochs_on_reload(&mut incoming_history, disk_changed_from_base);
            self.project = new_project.clone();
            self.history = incoming_history;
            if let Some(base) = prev_base {
                if base != new_project {
                    self.record_external_diff_for_history(base, new_project);
                }
            }
            self.v0.project_disk_stamp = new_stamp;
            self.v0.last_saved_project_sha = workspace_project_sha256(&self.workspace_dir);
            self.v0.last_saved_project_snapshot = Some(self.project.clone());
        }

        self.v0.last_persisted_watch_pos = Some(disk_watch_pos);
        // Preserve verified take hashes and valid proxy windows whose path/mtime/size/sha256 match!
        self.retain_valid_take_hash_cache();
        self.retain_valid_proxy_caches();
        self.proxy_prefetcher.reset();
        let audio_changed = prev_mix_key != self.current_chapter_mix_input_key();
        if audio_changed {
            self.invalidate_audio_caches_after_external_change();
        }
        self.v0.fallback_blocking_shot_id = None;
        self.v0.fallback_blocking_frame = None;

        self.active_tab = saved_tab;
        self.resync_selection_by_ids(
            saved_shot_id.as_deref(),
            saved_line_id.as_deref(),
            saved_sheet_id.as_deref(),
        );

        let shot_max_frame = self.current_shot_frames().saturating_sub(1);
        let preserved_frame = saved_playhead.min(shot_max_frame);

        self.note_non_text_mutation();
        self.tier_summary = audit_project_tiers_with_history(&self.project, Some(&self.history));
        self.candidate_files = scan_candidate_videos(&self.workspace_dir);
        // Never run full-workspace SHA-256 on the UI thread during hot-reload: fast impact now + async worker.
        self.refresh_change_impact_async();
        let keep_shot = saved_playing && !self.bgm_preview_playing
            && (self.v0.chapter_audio_loaded
                || saved_shot_id.as_deref() == self.current_shot().map(|s| s.id.as_str()));
        let keep_live_audio = !audio_changed && (keep_shot || self.bgm_preview_playing)
            && self.audio_player.has_loaded_audio() && self.audio_player.state().is_playing;
        if keep_live_audio {
            self.async_ui.preserve_live_audio_once = true;
            self.v0.chapter_audio_checked_gen = self.project_mutation_gen;
        }
        self.sync_shot_context_inner(Some(preserved_frame), false);
        // P2-3: preserve the take the user was actively previewing across external disk saves,
        // ONLY when explicitly previewing a take different from the shot's selected take (never
        // revive the previous selected take when an external queue updates `selected_take_id`).
        if was_explicit_preview {
            if let (Some(prev_cid), Some(cur_shot)) = (saved_compare_take_id, self.current_shot()) {
                if self.project.take(&prev_cid).is_some_and(|t| t.shot_id == cur_shot.id)
                    && self.compare_take_id.as_deref() != Some(prev_cid.as_str())
                {
                    self.compare_take_id = Some(prev_cid);
                    self.request_proxy_frame_async(self.playhead_frame);
                }
            }
        }

        let tl = self.chapter_timeline();
        let clamp_opt = |opt: Option<u32>| opt.map(|g| tl.clamp_global(g));
        self.review.review_range_start = clamp_opt(saved_range_start);
        self.review.review_range_end = clamp_opt(saved_range_end);
        self.review.review_loop_mode = match saved_loop_mode {
            ReviewLoopMode::Range {
                start_global,
                end_global,
            } => {
                let lo = tl.clamp_global(start_global.min(end_global));
                let hi = tl.clamp_global(start_global.max(end_global));
                ReviewLoopMode::Range {
                    start_global: lo,
                    end_global: hi,
                }
            }
            other => other,
        };
        self.playing = saved_playing;
        if saved_playing && !keep_live_audio && !self.bgm_preview_playing && !self.is_demo {
            self.ensure_and_play_active_review_audio();
        }
        self.finish_reloaded_disk_save_state(preserve_local, had_disk_error);
        if self.active_tab == crate::state::WorkbenchTab::Main && audio_changed {
            if self.v0.async_io_enabled || self.is_large_media_workspace() { self.request_v0_waveform_async(); } else { self.ensure_v0_waveform_cached(); }
        }
        self.refresh_remarks_from_disk();
        self.clamp_active_text_cursor();
        if self.v0.disk_save_error.is_none() {
            let kept_shot = self.current_shot().map(|s| s.id.clone()).unwrap_or_else(|| "-".to_string());
            self.status_line = self.i18n.tf("v0.reloaded_external", &[("shot", &kept_shot)]);
        }
        true
    }

    fn hot_reload_external_remarks(&mut self, new_stamp: Option<DiskFileStamp>) -> bool {
        let Ok(store) = load_remarks(&self.workspace_dir) else {
            return false;
        };
        self.remarks.items = store.remarks;
        self.remarks.lico_session = store.lico_session.as_deref().and_then(vcue_core::normalize_lico_session_name);
        if self.focused_text_input != Some(TextInputTarget::LicoSessionInput) {
            self.remarks.lico_session_input = self.remarks.lico_session.clone().unwrap_or_default();
        }
        let max_sc = self.remarks.items.len().saturating_sub(1);
        self.remarks.scroll = self.remarks.scroll.min(max_sc);
        self.v0.remarks_disk_stamp = new_stamp;
        true
    }
}
