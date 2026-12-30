//! Persistent disk-read / save-failure tracking for the desktop workbench.
//!
//! Ensures an open VCUE window NEVER silently pretends edits were saved when `vcue_project.json`
//! on disk becomes unreadable, incompatible (`deny_unknown_fields`), corrupt, missing, or
//! unwritable. The error stays visible across all tabs and actions until a save or clean reload
//! succeeds.

use crate::disk_watch::{is_lock_busy_err, QUIT_FLUSH_LOCK_TIMEOUT};
use crate::state::WorkbenchState;
use vcue_core::{save_v4_history_merging_disk_no_fsync, HistoryDiskUpdate};
use std::collections::BTreeSet;
use std::fs::File;
use std::io::ErrorKind;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::thread::{self, JoinHandle};
use std::time::Duration;

struct FsyncShared {
    pending: BTreeSet<PathBuf>,
    syncing: bool,
    shutdown: bool,
    completed_notice: bool,
    last_error: Option<String>,
    test_fail_next: Option<String>,
}

/// Cloneable producer handle into [`WorkspaceFsyncWorker`] so both interactive saves and
/// `HistorySaveWorker` coalesce durability `fsync()` calls onto one background thread.
#[derive(Clone)]
pub(crate) struct FsyncQueue {
    state: Arc<(Mutex<FsyncShared>, Condvar)>,
}

impl FsyncQueue {
    pub fn request<I: IntoIterator<Item = PathBuf>>(&self, paths: I) {
        let (lock, cv) = &*self.state;
        if let Ok(mut g) = lock.lock() {
            let mut added = false;
            for p in paths {
                if !p.as_os_str().is_empty() {
                    g.pending.insert(p);
                    added = true;
                }
            }
            if added {
                cv.notify_all();
            }
        }
    }
}

/// Dedicated coalescing background durability worker (`vcue-disk-fsync`) that performs `fsync()`
/// on atomically renamed project/history/snapshot files and their parent directories off the UI
/// thread, flushing synchronously on quit and drop.
pub(crate) struct WorkspaceFsyncWorker {
    state: Arc<(Mutex<FsyncShared>, Condvar)>,
    completed_batches: Arc<AtomicU64>,
    test_delay_ms: Arc<AtomicU64>,
    handle: Option<JoinHandle<()>>,
}

impl WorkspaceFsyncWorker {
    pub fn new() -> Self {
        let state = Arc::new((
            Mutex::new(FsyncShared {
                pending: BTreeSet::new(),
                syncing: false,
                shutdown: false,
                completed_notice: false,
                last_error: None,
                test_fail_next: None,
            }),
            Condvar::new(),
        ));
        let completed_batches = Arc::new(AtomicU64::new(0));
        let test_delay_ms = Arc::new(AtomicU64::new(0));
        let st2 = Arc::clone(&state);
        let done2 = Arc::clone(&completed_batches);
        let delay2 = Arc::clone(&test_delay_ms);
        let handle = thread::Builder::new()
            .name("vcue-disk-fsync".to_string())
            .spawn(move || loop {
                let (batch, injected_err): (Vec<PathBuf>, Option<String>) = {
                    let (lock, cv) = &*st2;
                    let Ok(mut g) = lock.lock() else {
                        break;
                    };
                    while g.pending.is_empty() && !g.shutdown {
                        let Ok(ng) = cv.wait(g) else {
                            return;
                        };
                        g = ng;
                    }
                    if !g.pending.is_empty() {
                        g.syncing = true;
                        let err = g.test_fail_next.take();
                        (std::mem::take(&mut g.pending).into_iter().collect(), err)
                    } else if g.shutdown {
                        break;
                    } else {
                        continue;
                    }
                };
                let delay_ms = delay2.load(Ordering::Relaxed);
                if delay_ms > 0 {
                    thread::sleep(Duration::from_millis(delay_ms));
                }
                // Sync regular files first, then parent directories.
                let mut first_err = injected_err;
                if first_err.is_none() {
                    for pass_dirs in [false, true] {
                        for path in &batch {
                            if path.is_dir() != pass_dirs {
                                continue;
                            }
                            if let Err(e) = sync_one_path(path) {
                                if first_err.is_none() {
                                    first_err = Some(e);
                                }
                            }
                        }
                    }
                }
                done2.fetch_add(1, Ordering::SeqCst);
                let (lock, cv) = &*st2;
                if let Ok(mut g) = lock.lock() {
                    if let Some(e) = first_err {
                        g.last_error = Some(e);
                    }
                    g.syncing = false;
                    g.completed_notice = true;
                    cv.notify_all();
                }
            })
            .ok();
        Self {
            state,
            completed_batches,
            test_delay_ms,
            handle,
        }
    }

    pub fn queue(&self) -> FsyncQueue {
        FsyncQueue {
            state: Arc::clone(&self.state),
        }
    }

    pub fn request<I: IntoIterator<Item = PathBuf>>(&self, paths: I) {
        self.queue().request(paths);
    }

    pub fn is_busy(&self) -> bool {
        let (lock, _) = &*self.state;
        lock.lock()
            .map(|g| !g.pending.is_empty() || g.syncing)
            .unwrap_or(false)
    }

    /// True while a batch is queued/running OR an unpolled completion notice / error awaits the UI.
    pub fn needs_poll(&self) -> bool {
        let (lock, _) = &*self.state;
        lock.lock()
            .map(|g| {
                !g.pending.is_empty()
                    || g.syncing
                    || g.completed_notice
                    || g.last_error.is_some()
            })
            .unwrap_or(false)
    }

    pub fn take_completed_notice(&self) -> bool {
        let (lock, _) = &*self.state;
        lock.lock()
            .map(|mut g| {
                let was = g.completed_notice;
                g.completed_notice = false;
                was
            })
            .unwrap_or(false)
    }

    pub fn set_test_delay(&self, delay: Duration) {
        self.test_delay_ms
            .store(delay.as_millis() as u64, Ordering::Relaxed);
    }

    pub fn inject_next_error_for_test(&self, err: String) {
        let (lock, _) = &*self.state;
        if let Ok(mut g) = lock.lock() {
            g.test_fail_next = Some(err);
        }
    }

    pub fn take_last_error(&self) -> Option<String> {
        let (lock, _) = &*self.state;
        lock.lock().ok().and_then(|mut g| g.last_error.take())
    }

    pub fn completed_batches(&self) -> u64 {
        self.completed_batches.load(Ordering::SeqCst)
    }

    pub fn flush_blocking(&self) {
        let (lock, cv) = &*self.state;
        if let Ok(mut g) = lock.lock() {
            while !g.pending.is_empty() || g.syncing {
                let Ok(ng) = cv.wait(g) else {
                    break;
                };
                g = ng;
            }
        }
    }
}

impl Drop for WorkspaceFsyncWorker {
    fn drop(&mut self) {
        {
            let (lock, cv) = &*self.state;
            if let Ok(mut g) = lock.lock() {
                g.shutdown = true;
                cv.notify_all();
            }
        }
        if let Some(h) = self.handle.take() {
            let _ = h.join();
        }
    }
}

fn sync_one_path(path: &Path) -> Result<(), String> {
    let f = match File::open(path) {
        Ok(f) => f,
        Err(e) if e.kind() == ErrorKind::NotFound => return Ok(()),
        Err(e) if path.is_dir() && e.kind() == ErrorKind::PermissionDenied => return Ok(()),
        Err(e) => return Err(format!("open {} for fsync: {e}", path.display())),
    };
    match f.sync_all() {
        Ok(()) => Ok(()),
        Err(e)
            if path.is_dir()
                && (e.kind() == ErrorKind::PermissionDenied
                    || e.kind() == ErrorKind::InvalidInput
                    || e.raw_os_error() == Some(22)) =>
        {
            Ok(())
        }
        Err(e) => Err(format!("fsync {}: {e}", path.display())),
    }
}

impl WorkbenchState {
    /// Returns the active persistent disk-read or workspace-save error reason, if any.
    pub fn disk_save_error(&self) -> Option<&str> {
        self.v0.disk_save_error.as_deref()
    }

    /// Returns true while a background history write or `fsync()` durability batch is in flight.
    /// Checks `history_save_worker` before `fsync_worker` to match the handoff order
    /// (`fsync_queue.request` before clearing `writing`) so there is never an idle gap.
    pub fn is_fsync_busy(&self) -> bool {
        self.async_ui.history_save_worker.is_busy() || self.async_ui.fsync_worker.is_busy()
    }

    /// Returns true when a workspace save is waiting for an external process lock to release.
    pub fn has_pending_workspace_save(&self) -> bool {
        self.async_ui.pending_workspace_save
    }

    /// Inject an artificial delay in `vcue-disk-fsync` (for deterministic slow-fsync tests).
    pub fn set_fsync_test_delay(&self, delay: Duration) {
        self.async_ui.fsync_worker.set_test_delay(delay);
    }

    /// Inject a one-shot error on the next `vcue-disk-fsync` batch (for background failure tests).
    pub fn inject_next_fsync_error_for_test(&self, err: String) {
        self.async_ui.fsync_worker.inject_next_error_for_test(err);
    }

    /// Number of background `fsync()` durability batches completed by `vcue-disk-fsync`.
    pub fn fsync_completed_batches(&self) -> u64 {
        self.async_ui.fsync_worker.completed_batches()
    }

    /// Synchronously wait for any queued background `fsync()` durability batches to finish.
    pub fn flush_background_fsync(&self) {
        self.async_ui.history_save_worker.flush_blocking();
        self.async_ui.fsync_worker.flush_blocking();
    }

    /// Wait for all queued background writes/`fsync()` batches and surface any error as a
    /// persistent `disk_save_error` (used before closing the window).
    pub(crate) fn flush_background_fsync_checked(&mut self) -> Result<(), String> {
        self.flush_background_fsync();
        if let Some(err) = self
            .async_ui
            .fsync_worker
            .take_last_error()
            .or_else(|| self.async_ui.history_save_worker.take_last_error())
        {
            self.record_disk_save_error(err.clone(), true);
            return Err(err);
        }
        self.refresh_auto_saved_note();
        self.sync_tracked_fsync_status_line();
        Ok(())
    }

    /// Refresh `auto_saved_note` and replace any lock-waiting `status_line` after a deferred
    /// workspace save succeeds, tracking `status_line` while `"Saving..."` awaits `fsync()`.
    pub(crate) fn finish_retried_workspace_save_status(&mut self) {
        self.refresh_auto_saved_note();
        let waiting_lbl = self.i18n.t("status.save_waiting_lock").to_string();
        if self.status_line == waiting_lbl || self.status_line.contains(&waiting_lbl) {
            self.status_line = self.auto_saved_note.clone();
            self.async_ui.fsync_status_line_text =
                self.is_fsync_busy().then(|| self.status_line.clone());
        }
    }

    /// Update `status_line` when background `fsync()` completes ONLY if `status_line` still
    /// holds the `"Saving..."` text copied by `finish_retried_workspace_save_status()`.
    pub(crate) fn sync_tracked_fsync_status_line(&mut self) -> bool {
        let Some(tracked) = self.async_ui.fsync_status_line_text.as_deref() else {
            return false;
        };
        if self.status_line != tracked {
            self.async_ui.fsync_status_line_text = None;
            return false;
        }
        if self.auto_saved_note != self.status_line {
            self.status_line = self.auto_saved_note.clone();
            self.async_ui.fsync_status_line_text = None;
            return true;
        }
        false
    }

    /// Drain background `fsync()` completion notices and update `auto_saved_note` (plus any
    /// tracked lock-retry `"Saving..."` `status_line`).
    pub(crate) fn poll_fsync_completion(&mut self) -> bool {
        let noticed = self.async_ui.fsync_worker.take_completed_notice();
        let stale_tracked =
            self.async_ui.fsync_status_line_text.is_some() && !self.is_fsync_busy();
        if !noticed && !stale_tracked {
            return false;
        }
        let prev_note = self.auto_saved_note.clone();
        self.refresh_auto_saved_note();
        let note_changed = self.auto_saved_note != prev_note;
        let status_changed = self.sync_tracked_fsync_status_line();
        note_changed || status_changed
    }

    /// Current Watch/Review position `(selected_shot_id, playhead_frame)`.
    pub(crate) fn current_watch_position(&self) -> (Option<String>, u32) {
        (self.current_shot().map(|s| s.id.clone()), self.playhead_frame)
    }

    /// True when the active workspace is healthy and allowed to auto-save Watch position.
    /// Strictly blocks `--demo`, unloaded, startup-loading, and errored workspaces.
    pub(crate) fn can_autosave_watch_position(&self) -> bool {
        self.project_loaded
            && !self.is_demo
            && !self.v0.startup_loading
            && self.load_errors.is_empty()
    }

    /// Record that disk reflects the current `(selected_shot_id, playhead_frame)` (after load
    /// or full workspace save) so idle close never performs redundant writes.
    pub(crate) fn record_persisted_watch_position(&mut self) {
        if self.is_demo || !self.project_loaded {
            return;
        }
        self.v0.last_persisted_watch_pos = Some(self.current_watch_position());
    }

    /// Queue a non-blocking, coalesced Watch/Review last-position auto-save to `vcue_history.json`.
    /// Runs off the UI thread under `work/.vcue_workspace.lock` and merges into the latest
    /// on-disk history so concurrent CLI updates are never clobbered.
    pub(crate) fn persist_watch_position_async(&mut self) {
        if !self.can_autosave_watch_position() {
            return;
        }
        let cur_pos = self.current_watch_position();
        self.history.selected_shot_id = cur_pos.0.clone();
        self.history.playhead_frame = cur_pos.1;
        if self.v0.last_persisted_watch_pos.as_ref() == Some(&cur_pos)
            && !self.async_ui.history_save_worker.has_deferred_update()
        {
            return;
        }
        let update = HistoryDiskUpdate::watch_position(cur_pos.0.clone(), cur_pos.1);
        self.async_ui
            .history_save_worker
            .request(self.workspace_dir.clone(), update);
        self.v0.last_persisted_watch_pos = Some(cur_pos);
        self.refresh_auto_saved_note();
    }

    fn needs_quit_watch_position_save(&self) -> bool {
        if !self.can_autosave_watch_position() {
            return false;
        }
        self.v0.last_persisted_watch_pos.as_ref() != Some(&self.current_watch_position())
            || self.async_ui.history_save_worker.has_deferred_update()
    }

    fn flush_watch_position_before_quit(&mut self) -> Result<(), String> {
        let cur_pos = self.current_watch_position();
        self.history.selected_shot_id = cur_pos.0.clone();
        self.history.playhead_frame = cur_pos.1;
        let queued = self
            .async_ui
            .history_save_worker
            .drain_coalesced_and_wait(&self.workspace_dir);
        let mut update = queued.unwrap_or_else(|| {
            HistoryDiskUpdate::watch_position(cur_pos.0.clone(), cur_pos.1)
        });
        update.merge_newer(HistoryDiskUpdate::watch_position(cur_pos.0.clone(), cur_pos.1));
        match save_v4_history_merging_disk_no_fsync(
            &self.workspace_dir,
            &update,
            QUIT_FLUSH_LOCK_TIMEOUT,
        ) {
            Ok(sync_paths) => {
                if !sync_paths.is_empty() {
                    self.async_ui.fsync_worker.request(sync_paths);
                }
                self.v0.last_persisted_watch_pos = Some(cur_pos);
                if self
                    .v0
                    .disk_save_error
                    .as_deref()
                    .is_some_and(|err| is_lock_busy_err(err) || err.contains("history"))
                {
                    self.clear_disk_save_error();
                }
                Ok(())
            }
            Err(e) => {
                // Re-defer the coalesced update and invalidate `last_persisted_watch_pos` so
                // background retry and any subsequent CloseRequested reliably persist it!
                self.async_ui
                    .history_save_worker
                    .defer_update(self.workspace_dir.clone(), update);
                self.v0.last_persisted_watch_pos = None;
                self.record_disk_save_error(e.clone(), false);
                Err(e)
            }
        }
    }

    pub(crate) fn flush_all_saves_before_quit(&mut self) -> Result<(), String> {
        if self.is_demo || !self.project_loaded || self.v0.startup_loading {
            return Ok(());
        }
        if self.playing {
            self.stop_watch_playback_and_resolve_shot();
        }
        if self.async_ui.pending_workspace_save || self.dirty {
            self.flush_pending_workspace_save_blocking()?;
            return Ok(());
        }
        self.async_ui.history_save_worker.flush_blocking();
        if self.needs_quit_watch_position_save() {
            self.flush_watch_position_before_quit()?;
        }
        self.flush_background_fsync_checked()
    }

    pub(crate) fn save_error_short_summary(err: &str) -> String {
        let one_line = err
            .lines()
            .map(str::trim)
            .filter(|l| !l.is_empty())
            .collect::<Vec<_>>()
            .join(" ");
        let mut out = String::new();
        for (idx, ch) in one_line.chars().enumerate() {
            if idx >= 120 {
                out.push_str("...");
                break;
            }
            out.push(ch);
        }
        out
    }

    /// Record a persistent disk-read or save failure so the top banner and footer stay visibly
    /// warning the user until disk persistence actually recovers.
    pub(crate) fn record_disk_save_error(&mut self, err: String, mark_dirty: bool) {
        if self.is_demo {
            return;
        }
        if mark_dirty {
            self.dirty = true;
        }
        let clean = err
            .lines()
            .map(str::trim)
            .filter(|l| !l.is_empty())
            .collect::<Vec<_>>()
            .join(" ");
        let short = Self::save_error_short_summary(&clean);
        self.v0.disk_save_error = Some(clean);
        self.auto_saved_note = self.i18n.t("status.save_failed_note").to_string();
        self.status_line = self
            .i18n
            .tf("status.save_failed_status", &[("err", &short)]);
    }

    pub(crate) fn clear_disk_save_error(&mut self) {
        self.v0.disk_save_error = None;
        let _ = self.async_ui.history_save_worker.take_last_error();
        let _ = self.async_ui.fsync_worker.take_last_error();
    }

    /// Recomputes `auto_saved_note` from canonical state (used on language toggle, text edits,
    /// and recovery after disk errors).
    pub(crate) fn refresh_auto_saved_note(&mut self) {
        self.auto_saved_note = if self.is_demo {
            self.i18n.t("status.demo_save_disabled").to_string()
        } else if self.missing_project {
            self.i18n.t("status.no_project_note").to_string()
        } else if !self.project_loaded {
            self.i18n.t("status.save_blocked_note").to_string()
        } else if self.v0.disk_save_error.is_some() {
            self.i18n.t("status.save_failed_note").to_string()
        } else if self.async_ui.pending_workspace_save {
            self.i18n.t("status.save_waiting_lock").to_string()
        } else if self.dirty {
            self.i18n.t("status.unsaved").to_string()
        } else if self.is_fsync_busy() {
            self.i18n.t("status.saving").to_string()
        } else {
            self.i18n.t("status.autosaved").to_string()
        };
    }

    /// After an external disk file becomes readable again:
    /// - If recovering from a prior `disk_save_error` while local unsaved edits were preserved via
    ///   3-way merge, immediately flush them so the warning clears only if the write succeeds.
    /// - If only waiting on a transient workspace lock (`!had_disk_error && preserve_local`), keep
    ///   `dirty = true` so the existing non-blocking lock-retry timer handles the flush.
    pub(crate) fn finish_reloaded_disk_save_state(
        &mut self,
        preserve_local: bool,
        had_disk_error: bool,
    ) {
        if preserve_local && had_disk_error {
            match self.persist_workspace_merging_disk_with_timeout(Duration::ZERO) {
                Ok(()) => {
                    self.dirty = false;
                    self.clear_disk_save_error();
                    self.refresh_auto_saved_note();
                }
                Err(e) if is_lock_busy_err(&e) => {
                    self.dirty = true;
                    self.clear_disk_save_error();
                    self.refresh_auto_saved_note();
                }
                Err(_) => {
                    // `persist_workspace_merging_disk_with_timeout` already recorded the write error.
                }
            }
        } else if preserve_local {
            self.dirty = true;
        } else {
            self.dirty = false;
            self.clear_disk_save_error();
            self.refresh_auto_saved_note();
        }
    }
}
