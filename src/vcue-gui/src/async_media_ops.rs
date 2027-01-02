//! Non-blocking media, hash-cache, change-impact, and first-frame operations on `WorkbenchState`.
//! Split from `bg_poll.rs` so every GUI module stays cleanly under the 800-line limit.

use crate::async_media::ExternalDiskDiff;
use crate::bg_poll::{would_evict_frame, TAMPERED_CANDIDATE_MSG};
use crate::bg_worker::{CACHED_TAKE_MAX_BYTES, PrefetchDone, PROXY_RING_CAPACITY_FRAMES, PROXY_RING_MAX_BYTES};
use crate::disk_watch::{is_lock_busy_err, PersistOutcome, UndoRedoError, QUIT_FLUSH_LOCK_TIMEOUT};
use crate::state::WorkbenchState;
use crate::workspace::resolve_workspace_path;
use std::collections::BTreeSet;
use std::fs;
use std::path::Path;
use std::time::{Duration, Instant, UNIX_EPOCH};
use vcue_core::{
    apply_redo_preserving_media, apply_undo_preserving_media, merge_external_disk_project,
    validate_chapter_line_timings,
};
use vcue_model::{ProjectHistoryV4, ProjectV4, Take};
use vcue_splice::{FrameRingBuffer, ProxyFrameWindow};

const MAX_PROXY_CACHE_TAKES: usize = 4;

pub(crate) fn file_mtime_and_len(path: &Path) -> Option<(u64, u64)> {
    let meta = fs::metadata(path).ok()?;
    if !meta.is_file() {
        return None;
    }
    let mtime_nanos = meta
        .modified()
        .ok()
        .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
        .map(|d| d.as_nanos() as u64)
        .unwrap_or(0);
    Some((mtime_nanos, meta.len()))
}

impl WorkbenchState {
    pub fn is_proxy_loading(&self) -> bool {
        self.proxy_prefetcher.is_busy() && self.async_ui.proxy_loading_take_id.is_some()
    }

    pub fn has_pending_async_ui(&self) -> bool {
        self.async_ui.is_busy() || self.proxy_prefetcher.is_busy() || self.diag_advisor.is_busy()
    }

    /// Persist the workspace immediately or defer for non-blocking auto-retry when another
    /// writer holds `work/.vcue_workspace.lock`. Only returns `Err` on genuine non-lock errors.
    pub(crate) fn persist_workspace_or_defer(&mut self) -> Result<PersistOutcome, String> {
        match self.persist_workspace() {
            Ok(()) => Ok(PersistOutcome::Saved),
            Err(e) if is_lock_busy_err(&e) => {
                self.dirty = true;
                self.auto_saved_note = self.i18n.t("status.save_waiting_lock").to_string();
                Ok(PersistOutcome::DeferredWaitingLock)
            }
            Err(e) => Err(e),
        }
    }

    /// Non-blocking retry (`Duration::ZERO` `flock(LOCK_NB)` + backoff interval) of a deferred
    /// workspace save so the window loop never stalls while another writer holds the lock.
    pub(crate) fn try_retry_pending_workspace_save(&mut self) -> bool {
        if !self.async_ui.pending_workspace_save || self.is_demo || !self.project_loaded {
            return false;
        }
        if let Some(next_at) = self.async_ui.next_save_retry_at {
            if Instant::now() < next_at {
                return false;
            }
        }
        if self
            .persist_workspace_merging_disk_with_timeout(Duration::ZERO)
            .is_ok()
        {
            self.dirty = false;
            self.finish_retried_workspace_save_status();
            return true;
        }
        false
    }

    pub(crate) fn transfer_history_epochs_on_reload(
        &self,
        incoming: &mut ProjectHistoryV4,
        will_record_diff: bool,
    ) {
        let cur = self.history.current_epoch;
        let fresh_epoch = if will_record_diff {
            cur.saturating_add(1)
        } else {
            cur
        };
        incoming.current_epoch = cur;
        for (i, entry) in incoming.undo_stack.iter_mut().enumerate() {
            if let Some(old) = self.history.undo_stack.get(i) {
                if old.label == entry.label {
                    entry.epoch = old.epoch;
                    continue;
                }
            }
            entry.epoch = fresh_epoch;
        }
        for (i, entry) in incoming.redo_stack.iter_mut().enumerate() {
            if let Some(old) = self.history.redo_stack.get(i) {
                if old.label == entry.label {
                    entry.epoch = old.epoch;
                    continue;
                }
            }
            entry.epoch = fresh_epoch;
        }
    }

    pub(crate) fn record_external_diff_for_history(&mut self, base: ProjectV4, disk: ProjectV4) {
        self.history.current_epoch = self.history.current_epoch.saturating_add(1);
        let epoch = self.history.current_epoch;
        self.async_ui
            .external_diff_log
            .push(ExternalDiskDiff { epoch, base, disk });
        self.prune_external_diff_log();
    }

    pub(crate) fn prune_external_diff_log(&mut self) {
        let min_epoch = self
            .history
            .undo_stack
            .iter()
            .chain(self.history.redo_stack.iter())
            .map(|e| e.epoch)
            .min();
        match min_epoch {
            None => self.async_ui.external_diff_log.clear(),
            Some(min_ep) => self.async_ui.external_diff_log.retain(|d| d.epoch > min_ep),
        }
    }

    fn rebase_snapshot_with_external_diffs(&mut self, entry_epoch: u64, snapshot: &mut ProjectV4) {
        let diffs: Vec<(ProjectV4, ProjectV4)> = self
            .async_ui
            .external_diff_log
            .iter()
            .filter(|d| d.epoch > entry_epoch)
            .map(|d| (d.base.clone(), d.disk.clone()))
            .collect();
        for (base, disk) in &diffs {
            merge_external_disk_project(Some(base), disk, snapshot, &mut self.history);
        }
    }

    /// Perform persistent Undo via 3-way disk-aware merge save, preserving any externally added
    /// takes/repairs/selections that arrived after this undo snapshot was recorded.
    pub(crate) fn undo_merging_disk(&mut self) -> Result<(String, PersistOutcome), UndoRedoError> {
        let old_project = self.project.clone();
        let old_history = self.history.clone();
        let Some((label, entry_epoch, mut restored)) =
            apply_undo_preserving_media(&old_project, &mut self.history)
        else {
            self.history = old_history;
            return Err(UndoRedoError::Empty);
        };
        self.rebase_snapshot_with_external_diffs(entry_epoch, &mut restored);
        if let Err(e) = restored.validate() {
            self.history = old_history;
            return Err(UndoRedoError::Failed(format!("undo snapshot failed validation: {e}")));
        }
        self.project = restored;
        match self.persist_workspace_or_defer() {
            Ok(outcome) => { self.prune_external_diff_log(); Ok((label, outcome)) }
            Err(e) => {
                self.project = old_project;
                self.history = old_history;
                Err(UndoRedoError::Failed(e))
            }
        }
    }

    pub(crate) fn redo_merging_disk(&mut self) -> Result<(String, PersistOutcome), UndoRedoError> {
        let old_project = self.project.clone();
        let old_history = self.history.clone();
        let Some((label, entry_epoch, mut restored)) =
            apply_redo_preserving_media(&old_project, &mut self.history)
        else {
            self.history = old_history;
            return Err(UndoRedoError::Empty);
        };
        self.rebase_snapshot_with_external_diffs(entry_epoch, &mut restored);
        if let Err(e) = restored.validate() {
            self.history = old_history;
            return Err(UndoRedoError::Failed(format!("redo snapshot failed validation: {e}")));
        }
        self.project = restored;
        match self.persist_workspace_or_defer() {
            Ok(outcome) => { self.prune_external_diff_log(); Ok((label, outcome)) }
            Err(e) => {
                self.project = old_project;
                self.history = old_history;
                Err(UndoRedoError::Failed(e))
            }
        }
    }

    /// Best-effort single non-blocking save attempt (used in `Drop` without stalling shutdown).
    pub(crate) fn try_flush_pending_workspace_save_nonblocking(&mut self) {
        if (!self.async_ui.pending_workspace_save && !self.dirty)
            || self.is_demo
            || !self.project_loaded
        {
            return;
        }
        if self
            .persist_workspace_merging_disk_with_timeout(Duration::ZERO)
            .is_ok()
        {
            self.dirty = false;
        }
    }

    /// Wait up to 5 seconds to flush a pending deferred save before closing the window.
    pub(crate) fn flush_pending_workspace_save_blocking(&mut self) -> Result<(), String> {
        if (!self.async_ui.pending_workspace_save && !self.dirty)
            || self.is_demo
            || !self.project_loaded
        {
            return Ok(());
        }
        self.persist_workspace_merging_disk_with_timeout(QUIT_FLUSH_LOCK_TIMEOUT)?;
        self.dirty = false;
        self.flush_background_fsync_checked()?;
        Ok(())
    }

    pub(crate) fn action_undo(&mut self) {
        self.focused_text_input = None;
        self.ime_preedit = None;
        self.note_non_text_mutation();
        let prev_shot_id = self.current_shot().map(|s| s.id.clone());
        let prev_line_id = self.project.lines.get(self.selected_line).map(|l| l.id.clone());
        let prev_sheet_id = self.project.sheets.get(self.selected_sheet).map(|s| s.id.clone());
        let (label, outcome) = if self.is_demo {
            let Some((lbl, _, prev)) =
                apply_undo_preserving_media(&self.project, &mut self.history)
            else {
                self.status_line = self.i18n.t("status.undo_empty").to_string();
                return;
            };
            self.project = prev;
            (lbl, PersistOutcome::Saved)
        } else {
            match self.undo_merging_disk() {
                Ok(ok) => ok,
                Err(UndoRedoError::Empty) => {
                    self.status_line = self.i18n.t("status.undo_empty").to_string();
                    return;
                }
                Err(UndoRedoError::Failed(err)) => {
                    self.status_line = self.i18n.tf("status.undo_failed_fmt", &[("err", &err)]);
                    return;
                }
            }
        };
        self.refresh_tier_summary();
        self.refresh_change_impact_async();
        self.resync_selection_by_ids(
            prev_shot_id.as_deref(),
            prev_line_id.as_deref(),
            prev_sheet_id.as_deref(),
        );
        let cur_f = self.playhead_frame;
        self.sync_shot_context(Some(cur_f));
        self.refresh_selected_sheet_views();
        self.dirty = outcome == PersistOutcome::DeferredWaitingLock;
        self.refresh_auto_saved_note();
        let count_s = self.history.undo_stack.len().to_string();
        self.status_line = if outcome == PersistOutcome::DeferredWaitingLock {
            format!(
                "{} ({})",
                self.i18n
                    .tf("status.undo_done", &[("label", &label), ("count", &count_s)]),
                self.i18n.t("status.save_waiting_lock")
            )
        } else {
            self.i18n
                .tf("status.undo_done", &[("label", &label), ("count", &count_s)])
        };
    }

    pub(crate) fn action_redo(&mut self) {
        self.focused_text_input = None;
        self.ime_preedit = None;
        self.note_non_text_mutation();
        let prev_shot_id = self.current_shot().map(|s| s.id.clone());
        let prev_line_id = self.project.lines.get(self.selected_line).map(|l| l.id.clone());
        let prev_sheet_id = self.project.sheets.get(self.selected_sheet).map(|s| s.id.clone());
        let (label, outcome) = if self.is_demo {
            let Some((lbl, _, next)) =
                apply_redo_preserving_media(&self.project, &mut self.history)
            else {
                self.status_line = self.i18n.t("status.redo_empty").to_string();
                return;
            };
            self.project = next;
            (lbl, PersistOutcome::Saved)
        } else {
            match self.redo_merging_disk() {
                Ok(ok) => ok,
                Err(UndoRedoError::Empty) => {
                    self.status_line = self.i18n.t("status.redo_empty").to_string();
                    return;
                }
                Err(UndoRedoError::Failed(err)) => {
                    self.status_line = self.i18n.tf("status.redo_failed_fmt", &[("err", &err)]);
                    return;
                }
            }
        };
        self.refresh_tier_summary();
        self.refresh_change_impact_async();
        self.resync_selection_by_ids(
            prev_shot_id.as_deref(),
            prev_line_id.as_deref(),
            prev_sheet_id.as_deref(),
        );
        let cur_f = self.playhead_frame;
        self.sync_shot_context(Some(cur_f));
        self.refresh_selected_sheet_views();
        self.dirty = outcome == PersistOutcome::DeferredWaitingLock;
        self.refresh_auto_saved_note();
        let count_s = self.history.undo_stack.len().to_string();
        self.status_line = if outcome == PersistOutcome::DeferredWaitingLock {
            format!(
                "{} ({})",
                self.i18n
                    .tf("status.redo_done", &[("label", &label), ("count", &count_s)]),
                self.i18n.t("status.save_waiting_lock")
            )
        } else {
            self.i18n
                .tf("status.redo_done", &[("label", &label), ("count", &count_s)])
        };
    }

    /// Inject an artificial delay on async media/impact worker threads (for slow-read tests).
    pub fn set_async_io_test_delay(&mut self, delay: Duration) {
        self.proxy_prefetcher.set_test_delay(delay);
        self.async_ui.impact_worker.set_test_delay(delay);
        self.async_ui.first_frame_worker.set_test_delay(delay);
    }

    /// Retain `take_hash_cache` entries whose `(take_id, video_path, expected_sha256)` still
    /// exist in `self.project.takes`, avoiding redundant full-file re-hashing across reloads.
    pub(crate) fn retain_valid_take_hash_cache(&mut self) {
        let ws = &self.workspace_dir;
        let project = &self.project;
        self.take_hash_cache.retain(|tid, (c_path, _, _, c_sha, _)| {
            project.take(tid).is_some_and(|t| {
                resolve_workspace_path(ws, &t.video.path) == *c_path && t.video.sha256 == *c_sha
            })
        });
    }

    /// Retain cached proxy frame windows whose take still exists with identical path, `in_frame`,
    /// expected SHA-256, and unchanged on-disk `(mtime, len)` (stat-only, 0 media bytes read).
    pub(crate) fn retain_valid_proxy_caches(&mut self) {
        let ws = &self.workspace_dir;
        let project = &self.project;
        let hash_cache = &self.take_hash_cache;
        let still_valid = |tid: &str, inf: u32, win_path: &Path| -> bool {
            let Some(t) = project.take(tid) else {
                return false;
            };
            if t.in_frame != inf || resolve_workspace_path(ws, &t.video.path) != win_path {
                return false;
            }
            let Some((mtime, len)) = file_mtime_and_len(win_path) else {
                return false;
            };
            matches!(
                hash_cache.get(tid),
                Some((cp, cm, cl, csha, true))
                    if *cp == win_path && *cm == mtime && *cl == len && *csha == t.video.sha256
            )
        };
        let keep_active = match (&self.proxy_take_id, &self.proxy_window) {
            (Some(tid), Some(win)) => still_valid(tid, self.proxy_in_frame, &win.video_path),
            _ => false,
        };
        if !keep_active {
            self.proxy_window = None;
            self.proxy_take_id = None;
            self.proxy_in_frame = 0;
        }
        self.proxy_cache
            .retain(|(tid, inf, win)| still_valid(tid, *inf, &win.video_path));
    }

    /// Fast structural impact on the window thread (`< 1ms`, 0 media reads) + background full
    /// on-disk SHA-256 verification via `ChangeImpactWorker` guarded by request ID.
    pub(crate) fn refresh_change_impact_async(&mut self) {
        if self.v0.async_io_enabled {
            self.change_impact = self.project.compute_change_impact();
        } else {
            self.refresh_change_impact_fast();
        }
        if !self.is_demo && self.project_loaded {
            self.async_ui
                .impact_worker
                .request(self.workspace_dir.clone(), self.project.clone());
        }
    }

    /// Load bounded first-frame thumbnails + fallback still off the window thread (`0` PNG reads).
    pub(crate) fn request_selected_shot_first_frames_async(&mut self) {
        if self.is_demo || !self.project_loaded {
            self.first_frame_cache.clear();
            self.review.fallback_first_frame_shot_id = None;
            self.review.fallback_first_frame = None;
            return;
        }
        let Some(shot) = self.current_shot().cloned() else {
            self.first_frame_cache.clear();
            self.review.fallback_first_frame_shot_id = None;
            self.review.fallback_first_frame = None;
            return;
        };
        let keep_ids: BTreeSet<&str> = shot.first_frames.iter().map(|c| c.id.as_str()).collect();
        self.first_frame_cache
            .retain(|k, _| keep_ids.contains(k.as_str()));
        let thumbs: Vec<(String, vcue_model::FileRef)> = shot
            .first_frames
            .iter()
            .filter(|c| !self.first_frame_cache.contains_key(&c.id))
            .map(|c| (c.id.clone(), c.image.clone()))
            .collect();
        let needs_fallback = self.active_preview_take().is_none()
            && self.review.fallback_first_frame_shot_id.as_deref() != Some(shot.id.as_str());
        let fallback = if needs_fallback {
            shot.approved_first_frame_id
                .as_deref()
                .and_then(|id| shot.first_frames.iter().find(|c| c.id == id))
                .or_else(|| {
                    shot.selected_first_frame_id
                        .as_deref()
                        .and_then(|id| shot.first_frames.iter().find(|c| c.id == id))
                })
                .or_else(|| shot.first_frames.first())
                .map(|c| c.image.clone())
        } else {
            if self.active_preview_take().is_some() {
                self.review.fallback_first_frame_shot_id = None;
                self.review.fallback_first_frame = None;
            }
            None
        };
        if thumbs.is_empty() && fallback.is_none() {
            return;
        }
        self.async_ui.first_frame_worker.request(
            self.workspace_dir.clone(),
            shot.id,
            thumbs,
            fallback,
        );
    }

    /// Stat-only lookup in `take_hash_cache` (`0` media bytes read on the window thread).
    /// Returns `None` if file is missing, `Some((mtime, len, Some(ok)))` on cache hit, or
    /// `Some((mtime, len, None))` on cache miss (requiring worker SHA-256 verification).
    pub(crate) fn lookup_take_hash_cache(
        &self,
        take: &Take,
        video_path: &Path,
    ) -> Option<(u64, u64, Option<bool>)> {
        let (mtime_nanos, file_len) = file_mtime_and_len(video_path)?;
        if self.is_demo {
            return Some((mtime_nanos, file_len, Some(true)));
        }
        if let Some((c_path, c_mtime, c_len, c_sha, c_ok)) = self.take_hash_cache.get(&take.id) {
            if *c_path == video_path
                && *c_mtime == mtime_nanos
                && *c_len == file_len
                && *c_sha == take.video.sha256
            {
                return Some((mtime_nanos, file_len, Some(*c_ok)));
            }
        }
        Some((mtime_nanos, file_len, None))
    }

    /// Non-blocking scrub/selection request (`0` media bytes read on the window thread):
    /// hits cached ring in `< 1ms`, or enqueues background SHA-256 verification + proxy decode
    /// via `ProxyPrefetcher` on cache miss while setting `proxy_loading_take_id`.
    /// Returns `true` ONLY if the active take was synchronously detected as tampered on disk.
    pub(crate) fn request_proxy_frame_async(&mut self, frame: u32) -> bool {
        let Some(take) = self.active_preview_take().cloned() else {
            self.proxy_window = None;
            self.proxy_take_id = None;
            self.proxy_in_frame = 0;
            self.async_ui.proxy_loading_take_id = None;
            return false;
        };
        let video_path = resolve_workspace_path(&self.workspace_dir, &take.video.path);
        let Some((mtime_nanos, file_len, cached_hash)) =
            self.lookup_take_hash_cache(&take, &video_path)
        else {
            self.proxy_cache.retain(|(id, _, _)| id != &take.id);
            self.proxy_window = None;
            self.proxy_take_id = None;
            self.proxy_in_frame = 0;
            self.async_ui.proxy_loading_take_id = None;
            return false;
        };
        if cached_hash == Some(false) {
            self.proxy_cache.retain(|(id, _, _)| id != &take.id);
            self.proxy_window = None;
            self.proxy_take_id = None;
            self.proxy_in_frame = 0;
            self.async_ui.proxy_loading_take_id = None;
            self.status_line = TAMPERED_CANDIDATE_MSG.to_string();
            return true;
        }
        if self.status_line == TAMPERED_CANDIDATE_MSG {
            self.status_line.clear();
        }
        let same_active_verified = cached_hash == Some(true)
            && self.proxy_take_id.as_deref() == Some(take.id.as_str())
            && self.proxy_in_frame == take.in_frame
            && self.proxy_window.as_ref().is_some_and(|w| w.video_path == video_path);
        if cached_hash == Some(true) {
            if self.proxy_take_id.as_deref() != Some(take.id.as_str()) {
                self.save_current_proxy_to_cache();
                if let Some(pos) = self.proxy_cache.iter().position(|(id, inf, win)| {
                    id == &take.id && *inf == take.in_frame && win.video_path == video_path
                }) {
                    let (tid, inf, win) = self.proxy_cache.remove(pos);
                    self.proxy_window = Some(win);
                    self.proxy_take_id = Some(tid);
                    self.proxy_in_frame = inf;
                }
            }
            if let Some(ref win) = self.proxy_window {
                if self.proxy_take_id.as_deref() == Some(take.id.as_str())
                    && win.video_path == video_path
                    && self.proxy_in_frame == take.in_frame
                    && win.ring.get(frame).is_some()
                {
                    self.async_ui.proxy_loading_take_id = None;
                    self.maybe_request_proxy_prefetch(frame);
                    return false;
                }
            }
        } else {
            if self.proxy_take_id.as_deref() != Some(take.id.as_str()) {
                self.save_current_proxy_to_cache();
            }
            self.proxy_window = None;
            self.proxy_take_id = None;
            self.proxy_in_frame = 0;
        }
        if self.proxy_take_id.as_deref() != Some(take.id.as_str())
            || self.proxy_in_frame != take.in_frame
            || self.proxy_window.as_ref().is_some_and(|w| w.video_path != video_path)
        {
            self.proxy_window = None;
            self.proxy_take_id = None;
            self.proxy_in_frame = 0;
        }
        let verify_req = (cached_hash.is_none() && !self.is_demo)
            .then(|| (mtime_nanos, file_len, take.video.sha256.clone()));
        let total = take.frame_count.max(self.current_shot_frames()).max(1);
        let clamped = frame.min(total.saturating_sub(1));
        let chunk_align = self.active_chunk_align_for(&take.id, &video_path, take.in_frame);
        let chunk_start = (clamped / chunk_align) * chunk_align;
        let count = total.saturating_sub(chunk_start).min(chunk_align).max(1);
        self.async_ui.proxy_loading_take_id = Some(take.id.clone());
        if same_active_verified && self.proxy_prefetcher.is_in_flight_for(&take.id, &video_path, take.in_frame, chunk_start) {
            return false;
        }
        if same_active_verified { self.proxy_prefetcher.bump_generation(); } else { self.proxy_prefetcher.reset(); }
        self.proxy_prefetcher.request(&take.id, &video_path, verify_req, total, take.in_frame, chunk_start, count);
        false
    }

    /// Drain all non-blocking async UI workers (proxy hash+decode, change impact, first frames,
    /// and deferred workspace save retries). Returns `true` if visible state changed.
    pub(crate) fn poll_async_media_workers(&mut self) -> bool {
        let mut changed = false;

        if self.try_retry_pending_workspace_save() {
            changed = true;
        }
        let _ = self.async_ui.history_save_worker.retry_deferred_if_due();

        let cur_gen = self.proxy_prefetcher.current_gen_id();
        let cur_req = self.proxy_prefetcher.current_req_id();
        let cur_shot_id = self.current_shot().map(|s| s.id.clone());
        for done in self.proxy_prefetcher.try_recv() {
            match done {
                PrefetchDone::Tampered { gen_id, take_id, video_path, mtime_nanos, file_len, expected_sha256, .. } => {
                    self.take_hash_cache.insert(
                        take_id.clone(),
                        (video_path.clone(), mtime_nanos, file_len, expected_sha256, false),
                    );
                    let active_matches = gen_id == cur_gen
                        && self.active_preview_take().is_some_and(|t| {
                            t.id == take_id
                                && resolve_workspace_path(&self.workspace_dir, &t.video.path)
                                    == video_path
                        });
                    if active_matches {
                        self.clear_proxy_for_take(&take_id);
                        self.async_ui.proxy_loading_take_id = None;
                        self.playing = false;
                        self.audio_player.pause();
                        self.status_line = TAMPERED_CANDIDATE_MSG.to_string();
                        changed = true;
                    }
                }
                PrefetchDone::Failed { gen_id, req_id, take_id } => {
                    if gen_id == cur_gen
                        && req_id == cur_req
                        && self.async_ui.proxy_loading_take_id.as_deref() == Some(take_id.as_str())
                    {
                        self.async_ui.proxy_loading_take_id = None;
                        changed = true;
                    }
                }
                PrefetchDone::Decoded { gen_id, take_id, video_path, verified_hash, in_frame, start_frame, frames, .. } => {
                    if let Some((m, l, sha)) = verified_hash {
                        self.take_hash_cache
                            .insert(take_id.clone(), (video_path.clone(), m, l, sha, true));
                    }
                    if gen_id != cur_gen {
                        continue;
                    }
                    let active_take = self.active_preview_take().cloned();
                    let matches_active = active_take.as_ref().is_some_and(|t| {
                        let p = resolve_workspace_path(&self.workspace_dir, &t.video.path);
                        t.id == take_id && p == video_path && t.in_frame == in_frame && p.is_file()
                    });
                    if matches_active {
                        self.async_ui.proxy_loading_take_id = None;
                        let active_tid = active_take.map(|t| t.id);
                        let fps = self.project.chapter.fps.max(1);
                        let win = self.proxy_window.get_or_insert_with(|| ProxyFrameWindow {
                            ring: FrameRingBuffer::new(
                                PROXY_RING_CAPACITY_FRAMES,
                                PROXY_RING_MAX_BYTES,
                            ),
                            start_frame,
                            end_frame: start_frame,
                            video_path: video_path.clone(),
                            fps,
                        });
                        if win.video_path != video_path
                            || self.proxy_in_frame != in_frame
                            || self.proxy_take_id != active_tid
                        {
                            win.ring.clear();
                            win.video_path = video_path;
                            win.fps = fps;
                            self.proxy_in_frame = in_frame;
                            self.proxy_take_id = active_tid;
                        }
                        let incoming_meta: Vec<(u32, usize)> = frames.iter().map(|pf| (pf.frame_index, pf.pixels.len())).collect();
                        let skip_evicting_cur = !incoming_meta.iter().any(|(i, _)| *i == self.playhead_frame)
                            && would_evict_frame(&win.ring, self.playhead_frame, &incoming_meta);
                        if !skip_evicting_cur {
                            for pf in frames {
                                win.end_frame = win.end_frame.max(pf.frame_index.saturating_add(1));
                                win.ring.push(pf.frame_index, pf.into_rgb_frame());
                            }
                            changed = true;
                        }
                    } else if let Some(lookahead_take) = self
                        .project
                        .takes
                        .iter()
                        .find(|t| {
                            let p = resolve_workspace_path(&self.workspace_dir, &t.video.path);
                            cur_shot_id.as_deref() != Some(t.shot_id.as_str())
                                && t.id == take_id
                                && p == video_path
                                && t.in_frame == in_frame
                                && p.is_file()
                        })
                        .cloned()
                    {
                        let fps = self.project.chapter.fps.max(1);
                        if let Some(pos) = self.proxy_cache.iter().position(|(id, inf, win)| {
                            id == &lookahead_take.id
                                && *inf == lookahead_take.in_frame
                                && win.video_path == video_path
                        }) {
                            let win = &mut self.proxy_cache[pos].2;
                            for pf in frames {
                                win.end_frame =
                                    win.end_frame.max(pf.frame_index.saturating_add(1));
                                win.ring.push(pf.frame_index, pf.into_rgb_frame());
                            }
                        } else {
                            let mut ring = FrameRingBuffer::new(
                                PROXY_RING_CAPACITY_FRAMES,
                                CACHED_TAKE_MAX_BYTES,
                            );
                            let mut end_f = start_frame;
                            for pf in frames {
                                end_f = end_f.max(pf.frame_index.saturating_add(1));
                                ring.push(pf.frame_index, pf.into_rgb_frame());
                            }
                            while self.proxy_cache.len() >= MAX_PROXY_CACHE_TAKES {
                                self.proxy_cache.remove(0);
                            }
                            self.proxy_cache.push((
                                lookahead_take.id,
                                lookahead_take.in_frame,
                                ProxyFrameWindow {
                                    ring,
                                    start_frame,
                                    end_frame: end_f,
                                    video_path,
                                    fps,
                                },
                            ));
                        }
                    }
                }
            }
        }

        if !self.proxy_prefetcher.is_busy() && self.async_ui.proxy_loading_take_id.is_some() {
            self.async_ui.proxy_loading_take_id = None;
        }

        if let Some(done) = self.async_ui.impact_worker.try_recv() {
            self.change_impact = done.report;
            self.line_timing_violations = if self.project_loaded {
                validate_chapter_line_timings(&self.workspace_dir, &self.project)
            } else {
                Vec::new()
            };
            self.load_errors = self.base_load_errors.clone();
            if !self.is_demo && self.project_loaded {
                for missing in &self.change_impact.missing_files {
                    self.load_errors
                        .push(self.i18n.tf("status.missing_file", &[("path", missing)]));
                }
            }
            changed = true;
        }

        if let Some(done) = self.async_ui.first_frame_worker.try_recv() {
            if self.current_shot().is_some_and(|s| s.id == done.shot_id) {
                for (cid, frame) in done.thumbs {
                    self.first_frame_cache.insert(cid, frame);
                }
                if let Some(fb) = done.fallback {
                    self.review.fallback_first_frame_shot_id = Some(done.shot_id);
                    self.review.fallback_first_frame = Some(fb);
                }
                changed = true;
            }
        }

        if let Some(done) = self.async_ui.chapter_mix_worker.try_recv() {
            if self.handle_chapter_mix_done(done) {
                changed = true;
            }
        }
        if let Some(done) = self.async_ui.lico_verify_worker.try_recv() {
            self.handle_lico_verify_done(done);
            changed = true;
        }
        if let Some(err) = self.audio_player.take_last_error() {
            let msg = format!("Audio error: {err}");
            self.v0.last_audio_error = Some(msg.clone());
            self.status_line = msg;
            changed = true;
        }
        if let Some(err) = self.async_ui.history_save_worker.take_last_error() {
            self.record_disk_save_error(err, true);
            changed = true;
        }
        if let Some(err) = self.async_ui.fsync_worker.take_last_error() {
            self.record_disk_save_error(err, true);
            changed = true;
        }
        if self.poll_fsync_completion() {
            changed = true;
        }
        if self.poll_startup_workers() || self.poll_diag_advisor() {
            changed = true;
        }
        changed
    }
}
