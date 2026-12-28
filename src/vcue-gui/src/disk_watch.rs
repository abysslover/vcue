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
use std::path::Path;
use std::time::{Duration, Instant};
use vcue_core::{
    load_remarks, load_v4_workspace_recovering_history, save_v4_workspace_pair_merging_disk,
    workspace_project_sha256, ReviewLoopMode,
};
use vcue_gui_primitives::controls::TextInputTarget;
use vcue_model::{
    audit_project_tiers_with_history, PROJECT_V4_FILENAME, REMARKS_V1_FILENAME,
};

const DISK_WATCH_POLL_INTERVAL: Duration = Duration::from_millis(1000);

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

    /// Persist `vcue_project.json` + `vcue_history.json` under the workspace mutation lock,
    /// performing a 3-way merge of any externally written takes/selections/first_frames/audio/BGM
    /// so concurrent CLI/GPU writers are never silently overwritten, and re-syncing GUI
    /// selection indices (`selected_shot`, `selected_line`, `selected_sheet`) by stable ID.
    pub(crate) fn persist_workspace_merging_disk(&mut self) -> Result<(), String> {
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

        let new_sha = save_v4_workspace_pair_merging_disk(
            &self.workspace_dir,
            self.v0.last_saved_project_snapshot.as_ref(),
            self.v0.last_saved_project_sha.as_deref(),
            &mut self.project,
            &mut self.history,
        )?;
        self.v0.last_saved_project_sha = Some(new_sha);
        self.v0.last_saved_project_snapshot = Some(self.project.clone());
        self.v0.project_disk_stamp =
            file_disk_stamp(&self.workspace_dir.join(PROJECT_V4_FILENAME));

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
            self.proxy_prefetcher.reset();
            self.proxy_cache.clear();
            self.proxy_window = None;
            self.proxy_take_id = None;
            self.take_hash_cache.clear();
            self.first_frame_cache.clear();
            self.review.fallback_first_frame_shot_id = None;
            self.review.fallback_first_frame = None;
            self.review.audio_wav_cache_gen.clear();
            self.v0.waveform_cache_gen = None;
            self.bgm_ui.chapter_mix_cache_gen = None;
            self.tier_summary = audit_project_tiers_with_history(&self.project, Some(&self.history));
            self.candidate_files = scan_candidate_videos(&self.workspace_dir);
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
        Ok(())
    }

    /// Perform persistent Undo via 3-way disk-aware merge save (preserving any external takes
    /// added after the last snapshot while strictly reverting the user's undone change).
    pub(crate) fn undo_merging_disk(&mut self) -> Result<String, String> {
        let old_project = self.project.clone();
        let old_history = self.history.clone();
        let Some((label, restored)) = self.history.undo(old_project.clone()) else {
            return Err("되돌릴 작업 이력이 없습니다".to_string());
        };
        if let Err(e) = restored.validate() {
            self.history = old_history;
            return Err(format!("undo snapshot failed validation: {e}"));
        }
        self.project = restored;
        if let Err(e) = self.persist_workspace() {
            self.project = old_project;
            self.history = old_history;
            return Err(e);
        }
        Ok(label)
    }

    /// Perform persistent Redo via 3-way disk-aware merge save.
    pub(crate) fn redo_merging_disk(&mut self) -> Result<String, String> {
        let old_project = self.project.clone();
        let old_history = self.history.clone();
        let Some((label, restored)) = self.history.redo(old_project.clone()) else {
            return Err("다시 실행할 작업 이력이 없습니다".to_string());
        };
        if let Err(e) = restored.validate() {
            self.history = old_history;
            return Err(format!("redo snapshot failed validation: {e}"));
        }
        self.project = restored;
        if let Err(e) = self.persist_workspace() {
            self.project = old_project;
            self.history = old_history;
            return Err(e);
        }
        Ok(label)
    }

    /// Record the current on-disk stamp of `vcue_remarks.json` after an internal load or save.
    pub(crate) fn record_remarks_disk_stamp(&mut self) {
        if self.is_demo || !self.project_loaded {
            return;
        }
        self.v0.remarks_disk_stamp =
            file_disk_stamp(&self.workspace_dir.join(REMARKS_V1_FILENAME));
    }

    /// Snapshot both `vcue_project.json` and `vcue_remarks.json` stamps for the active workspace.
    pub(crate) fn sync_disk_watch_stamps(&mut self) {
        self.record_project_disk_stamp();
        self.record_remarks_disk_stamp();
        self.v0.last_watch_poll = Some(Instant::now());
    }

    /// Throttled 1-second wrapper called from the native window event loop.
    pub fn poll_external_disk_changes_throttled(&mut self) -> bool {
        if self.is_demo || !self.project_loaded || self.is_text_input_active() {
            return false;
        }
        if let Some(last) = self.v0.last_watch_poll {
            if last.elapsed() < DISK_WATCH_POLL_INTERVAL {
                return false;
            }
        }
        self.poll_external_disk_changes()
    }

    /// Poll `vcue_project.json` and `vcue_remarks.json` for external updates and hot-reload
    /// cleanly while preserving the user's current shot, playhead, tab, and review range.
    ///
    /// Skipped in demo mode, when no project is loaded, or while actively editing text.
    /// Returns `true` if any state changed and the UI should redraw.
    pub fn poll_external_disk_changes(&mut self) -> bool {
        if self.is_demo || !self.project_loaded || self.is_text_input_active() {
            return false;
        }
        self.v0.last_watch_poll = Some(Instant::now());

        let proj_path = self.workspace_dir.join(PROJECT_V4_FILENAME);
        let rem_path = self.workspace_dir.join(REMARKS_V1_FILENAME);
        let cur_proj_stamp = file_disk_stamp(&proj_path);
        let cur_rem_stamp = file_disk_stamp(&rem_path);

        let mut changed = false;

        if cur_proj_stamp.is_some() && cur_proj_stamp != self.v0.project_disk_stamp {
            if self.hot_reload_external_project(cur_proj_stamp) {
                changed = true;
            }
        }

        if cur_rem_stamp != self.v0.remarks_disk_stamp {
            if self.hot_reload_external_remarks(cur_rem_stamp) {
                changed = true;
            }
        }

        changed
    }

    fn hot_reload_external_project(&mut self, new_stamp: Option<DiskFileStamp>) -> bool {
        let Ok((new_project, new_history, _hist_warn)) =
            load_v4_workspace_recovering_history(&self.workspace_dir)
        else {
            // Half-written or temporarily invalid JSON: do not crash and retry on next poll.
            return false;
        };

        let saved_shot_id = self.current_shot().map(|s| s.id.clone());
        let saved_line_id = self.project.lines.get(self.selected_line).map(|l| l.id.clone());
        let saved_sheet_id = self.project.sheets.get(self.selected_sheet).map(|s| s.id.clone());
        let saved_playhead = self.playhead_frame;
        let saved_tab = self.active_tab;
        let saved_loop_mode = self.review.review_loop_mode;
        let saved_range_start = self.review.review_range_start;
        let saved_range_end = self.review.review_range_end;
        let saved_playing = self.playing;

        self.project = new_project;
        self.history = new_history;
        self.v0.project_disk_stamp = new_stamp;
        self.v0.last_saved_project_sha = workspace_project_sha256(&self.workspace_dir);
        self.v0.last_saved_project_snapshot = Some(self.project.clone());

        // Invalidate media / proxy / waveform caches so new takes render immediately
        self.proxy_prefetcher.reset();
        self.proxy_cache.clear();
        self.proxy_window = None;
        self.proxy_take_id = None;
        self.take_hash_cache.clear();
        self.first_frame_cache.clear();
        self.review.fallback_first_frame_shot_id = None;
        self.review.fallback_first_frame = None;
        self.review.audio_wav_cache_gen.clear();
        self.v0.waveform_cache_gen = None;
        self.v0.fallback_blocking_shot_id = None;
        self.v0.fallback_blocking_frame = None;
        self.bgm_ui.chapter_mix_cache_gen = None;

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
        let fast_watch = self.active_tab == crate::state::WorkbenchTab::Main
            && self.is_large_media_workspace();
        if fast_watch {
            self.refresh_change_impact_fast();
        } else {
            self.refresh_change_impact();
        }
        self.sync_shot_context_inner(Some(preserved_frame), !fast_watch || saved_playing);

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
        self.dirty = false;

        self.ensure_v0_waveform_cached();
        self.refresh_remarks_from_disk();

        let kept_shot = self
            .current_shot()
            .map(|s| s.id.clone())
            .unwrap_or_else(|| "-".to_string());
        self.status_line = self
            .i18n
            .tf("v0.reloaded_external", &[("shot", &kept_shot)]);
        true
    }

    fn hot_reload_external_remarks(&mut self, new_stamp: Option<DiskFileStamp>) -> bool {
        let Ok(store) = load_remarks(&self.workspace_dir) else {
            return false;
        };
        self.remarks.items = store.remarks;
        self.remarks.lico_session = store.lico_session.clone();
        if self.focused_text_input != Some(TextInputTarget::LicoSessionInput) {
            self.remarks.lico_session_input = store.lico_session.unwrap_or_default();
        }
        let max_sc = self.remarks.items.len().saturating_sub(1);
        self.remarks.scroll = self.remarks.scroll.min(max_sc);
        self.v0.remarks_disk_stamp = new_stamp;
        true
    }
}
