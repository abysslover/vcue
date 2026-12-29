//! Persistent disk-read / save-failure tracking for the desktop workbench.
//!
//! Ensures an open VCUE window NEVER silently pretends edits were saved when `vcue_project.json`
//! on disk becomes unreadable, incompatible (`deny_unknown_fields`), corrupt, missing, or
//! unwritable. The error stays visible across all tabs and actions until a save or clean reload
//! succeeds.

use crate::disk_watch::is_lock_busy_err;
use crate::state::WorkbenchState;
use std::time::Duration;

impl WorkbenchState {
    /// Returns the active persistent disk-read or workspace-save error reason, if any.
    pub fn disk_save_error(&self) -> Option<&str> {
        self.v0.disk_save_error.as_deref()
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
