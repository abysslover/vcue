//! v0.0.4 core action dispatcher, non-blocking real-time playback ticking with audio master clock
//! and 1-revolution seam-loop verification, atomic pair persistence (`vcue_core`), persistent
//! undo/redo, demo-only change-impact simulation, and `Q` quit protection.

use crate::state::{SeamLoopMode, WorkbenchState, WorkbenchTab};
use crate::workspace::{load_real_jobs, scan_candidate_videos};
use vcue_core::{update_line_text_safely, ReviewLoopMode};
use vcue_gui_primitives::controls::{Action, FilePickerKind};
use vcue_model::{sha256_bytes, FileRef, HISTORY_V4_FILENAME, PROJECT_V4_FILENAME};

impl WorkbenchState {
    /// Persist `vcue_project.json` and `vcue_history.json` atomically as a rollback-safe pair.
    /// Never writes in `--demo` mode and never overwrites a failed/corrupt project file.
    pub(crate) fn persist_workspace(&mut self) -> Result<(), String> {
        if self.is_demo {
            self.auto_saved_note = self.i18n.t("status.demo_save_disabled").to_string();
            return Ok(());
        }
        if !self.project_loaded || self.v0.startup_loading {
            self.auto_saved_note = if self.v0.startup_loading {
                self.i18n.t("status.loading").to_string()
            } else if self.missing_project {
                self.i18n.t("status.no_project_note").to_string()
            } else {
                self.i18n.t("status.save_blocked_note").to_string()
            };
            return Err(self.i18n.t("status.save_blocked").to_string());
        }
        self.persist_workspace_merging_disk()?;
        self.dirty = false;
        self.refresh_auto_saved_note();
        Ok(())
    }

    pub(crate) fn persist_history_only(&mut self) {
        if self.is_demo || !self.project_loaded || self.v0.startup_loading {
            return;
        }
        self.history.selected_shot_id = self.current_shot().map(|s| s.id.clone());
        self.history.playhead_frame = self.playhead_frame;
        self.async_ui.history_save_worker.cancel_pending_and_wait();
        let hist_path = self.workspace_dir.join(HISTORY_V4_FILENAME);
        if let Ok((_, snaps)) = self.history.save_atomic_no_fsync(&hist_path) {
            self.enqueue_history_fsync(snaps, hist_path);
            self.refresh_auto_saved_note();
        }
    }

    /// Non-blocking coalesced `vcue_history.json` save off the UI thread (0 `fsync` stalls on
    /// `SelectShot` and seam-loop completion ticks; flushed cleanly on quit/drop/workspace save).
    pub(crate) fn persist_history_async(&mut self) {
        if self.is_demo || !self.project_loaded || self.v0.startup_loading {
            return;
        }
        self.history.selected_shot_id = self.current_shot().map(|s| s.id.clone());
        self.history.playhead_frame = self.playhead_frame;
        let hist_path = self.workspace_dir.join(HISTORY_V4_FILENAME);
        self.async_ui
            .history_save_worker
            .request(hist_path, self.history.clone());
        self.refresh_auto_saved_note();
    }

    /// Fast atomic-rename history write (no blocking `fsync` on the UI thread) used when
    /// recording `interrupted_job_note` during non-blocking background job dispatch.
    pub(crate) fn persist_history_fast(&mut self) {
        if self.is_demo || !self.project_loaded || self.v0.startup_loading {
            return;
        }
        self.history.selected_shot_id = self.current_shot().map(|s| s.id.clone());
        self.history.playhead_frame = self.playhead_frame;
        self.async_ui.history_save_worker.cancel_pending_and_wait();
        let hist_path = self.workspace_dir.join(HISTORY_V4_FILENAME);
        if let Ok(mut bytes) = serde_json::to_vec_pretty(&self.history) {
            bytes.push(b'\n');
            let tmp = self
                .workspace_dir
                .join(format!(".{HISTORY_V4_FILENAME}.fast.{}", std::process::id()));
            if std::fs::write(&tmp, &bytes).is_ok() {
                if std::fs::rename(&tmp, &hist_path).is_ok() {
                    self.refresh_auto_saved_note();
                } else {
                    let _ = std::fs::remove_file(&tmp);
                }
            }
        }
    }

    /// Advance playback by `delta_ms` strictly WITHOUT blocking on `ffmpeg`.
    /// - Uses `audio_player.audio_clock_frame()` as master clock when WAV audio is loaded & unmuted.
    /// - Falls back cleanly to `AudioSyncClock` (`delta_ms`) when no WAV is loaded or muted.
    /// - Marks seam review (`before_checked` / `after_checked`) ONLY after >= 1 full revolution.
    /// - Triggers non-blocking background proxy prefetch for upcoming windows.
    pub fn tick_playback(&mut self, delta_ms: f64) -> bool {
        let delta_ms = delta_ms.clamp(0.0, 100.0);
        let bg_changed = self.poll_background_tasks();
        let bgm_changed = self.tick_bgm_preview(delta_ms);
        if !self.playing || !self.project_loaded {
            return bg_changed || bgm_changed;
        }
        if self.seam_loop == SeamLoopMode::None {
            return self.tick_continuous_review(delta_ms, bg_changed);
        }
        let max_frame = self.current_shot_frames().saturating_sub(1);
        let prev_frame = self.playhead_frame;

        let seam_range = match self.seam_loop {
            SeamLoopMode::Before { start, end } | SeamLoopMode::After { start, end } => {
                let lo = start.min(max_frame);
                let hi = end.min(max_frame).max(lo);
                Some((lo, hi))
            }
            SeamLoopMode::None => None,
        };
        let seam_take_matches = self.seam_loop_take_id.is_some()
            && self.seam_loop_take_id.as_deref()
                == self.active_preview_take().map(|t| t.id.as_str());
        if let Some((lo, hi)) = seam_range {
            if seam_take_matches
                && prev_frame >= lo
                && prev_frame <= hi
                && self.current_proxy_frame().is_some()
            {
                self.seam_loop_seen_frames.insert(prev_frame);
            }
        }

        let audio_master = self.audio_player.has_loaded_audio()
            && !self.audio_muted
            && self.audio_player.state().is_playing;

        let mut next = if audio_master {
            if let Some(af) = self.audio_player.audio_clock_frame() {
                self.sync_clock.seek_frame(af as u64);
                af
            } else {
                self.sync_clock.advance_ms(delta_ms);
                self.sync_clock.video_frame as u32
            }
        } else {
            self.sync_clock.advance_ms(delta_ms);
            self.sync_clock.video_frame as u32
        };

        let mut seam_completed_now = false;
        let mut wrapped_seam = false;
        match seam_range {
            Some((lo, hi)) => {
                if lo == hi {
                    wrapped_seam = delta_ms > 0.0;
                    next = lo;
                } else {
                    if prev_frame >= hi.saturating_sub(1) || next >= hi {
                        self.seam_loop_seen_end = true;
                    }
                    if next > hi || next < lo {
                        if self.seam_loop_seen_end {
                            wrapped_seam = true;
                            self.seam_loop_seen_end = false;
                        }
                        next = lo;
                        self.sync_clock.seek_frame(lo as u64);
                    } else if self.seam_loop_seen_end && next < prev_frame {
                        wrapped_seam = true;
                        self.seam_loop_seen_end = false;
                    }
                }
            }
            None => {
                if next > max_frame {
                    next = 0;
                    self.sync_clock.seek_frame(0);
                    if self.audio_player.has_loaded_audio() {
                        self.audio_player.seek_frame(0);
                    }
                }
            }
        }

        let frame_changed = next != self.playhead_frame;
        if frame_changed {
            self.playhead_frame = next;
            self.history.playhead_frame = next;
        }

        if let Some((lo, hi)) = seam_range {
            if seam_take_matches
                && self.playhead_frame >= lo
                && self.playhead_frame <= hi
                && self.current_proxy_frame().is_some()
            {
                self.seam_loop_seen_frames.insert(self.playhead_frame);
            }
            if wrapped_seam {
                let span = (hi.saturating_sub(lo).saturating_add(1)) as usize;
                let required_frames = (span * 4 / 5).max(1);
                if seam_take_matches && self.seam_loop_seen_frames.len() >= required_frames {
                    self.seam_loop_revolutions = self.seam_loop_revolutions.saturating_add(1);
                    seam_completed_now = self.complete_active_seam_loop_check();
                } else {
                    self.seam_loop_seen_frames.clear();
                }
            }
        }

        self.maybe_request_proxy_prefetch(self.playhead_frame);
        frame_changed || bg_changed || seam_completed_now
    }

    fn complete_active_seam_loop_check(&mut self) -> bool {
        let Some((rid, cid, is_after)) = self.seam_loop_target.clone() else {
            return false;
        };
        let Some(cand_take) = self.project.take(&cid).cloned() else {
            return false;
        };
        if !self.verify_take_video_hash_on_disk(&cand_take) {
            self.clear_proxy_for_take(&cid);
            self.clear_seam_loop();
            self.playing = false;
            self.audio_player.pause();
            self.status_line = crate::bg_poll::TAMPERED_CANDIDATE_MSG.to_string();
            return false;
        }
        let video_sha = cand_take.video.sha256;
        let prog = self.history.seam_progress_for_hash(&rid, &cid, &video_sha);
        let already = if is_after {
            prog.after_checked
        } else {
            prog.before_checked
        };
        if already {
            return false;
        }
        if !self.is_demo {
            let valid_pair = self
                .project
                .repair(&rid)
                .is_some_and(|r| r.candidate_take_ids.iter().any(|id| id == &cid));
            if !valid_pair || video_sha.trim().is_empty() {
                self.status_line = format!("Failed to record seam review for {rid}:{cid}");
                return false;
            }
        }
        if is_after {
            self.history
                .mark_after_checked_for_hash(&rid, &cid, &video_sha);
        } else {
            self.history
                .mark_before_checked_for_hash(&rid, &cid, &video_sha);
        }
        if !self.is_demo {
            self.persist_history_async();
        }
        self.status_line = if is_after {
            self.i18n.t("video.loop_after_ok").to_string()
        } else {
            self.i18n.t("video.loop_before_ok").to_string()
        };
        true
    }

    /// Apply a UI `Action` and return `true` only when the application should exit (`Action::Quit`).
    pub fn apply_action(&mut self, action: Action) -> bool {
        if self.v0.startup_loading && !Self::allows_action_during_startup_loading(&action) {
            return false;
        }
        if !matches!(action, Action::Quit | Action::ForceQuit | Action::ToggleVideoExpand) {
            self.pending_quit_confirm = false;
        }
        match action {
            Action::SelectTab(idx) => {
                if matches!(self.active_tab, WorkbenchTab::Main | WorkbenchTab::Video) {
                    self.record_review_position();
                }
                self.active_tab = WorkbenchTab::from_index(idx);
                if !self.supports_video_expand() {
                    self.v0.video_expanded = false;
                }
                if self.active_tab != WorkbenchTab::Main && self.v0.chapter_audio_loaded {
                    self.audio_player.clear_source();
                    self.v0.chapter_audio_loaded = false;
                    self.async_ui.audio_player_dirty = true;
                    if self.playing {
                        self.ensure_and_play_active_review_audio();
                    }
                }
                if self.active_tab == WorkbenchTab::Main {
                    self.on_select_main_tab();
                    if self.playing && self.wants_continuous_chapter_audio() && !self.v0.chapter_audio_loaded {
                        self.ensure_and_play_active_review_audio();
                    }
                } else if self.active_tab == WorkbenchTab::Characters {
                    self.refresh_selected_sheet_views();
                } else if self.active_tab == WorkbenchTab::Blocking {
                    self.refresh_blocking_eval();
                    self.ensure_blender_probed();
                } else if self.active_tab == WorkbenchTab::Video {
                    self.candidate_files = scan_candidate_videos(&self.workspace_dir);
                    self.request_proxy_frame_async(self.playhead_frame);
                    self.request_selected_shot_first_frames_async();
                    self.refresh_review_fallback_first_frame();
                    self.refresh_v0_blocking_fallback();
                } else if matches!(self.active_tab, WorkbenchTab::Chapter | WorkbenchTab::Sound | WorkbenchTab::Export) {
                    self.refresh_change_impact_async();
                    if matches!(self.active_tab, WorkbenchTab::Sound | WorkbenchTab::Export) { self.ensure_audio_caches_loaded(); }
                }
                let tab_lbl = self.i18n.t(self.active_tab.label_key()).to_string();
                self.status_line = self.i18n.tf("status.tab_switched", &[("tab", &tab_lbl)]);
            }
            Action::ToggleDiagnostics => {
                self.show_diagnostics = !self.show_diagnostics;
                if self.show_diagnostics && !self.is_demo {
                    self.jobs = load_real_jobs(&self.workspace_dir);
                }
                self.status_line = if self.show_diagnostics {
                    self.i18n.t("diag.title").to_string()
                } else {
                    self.i18n.t("status.ready").to_string()
                };
            }
            Action::SelectShot(idx) | Action::SelectSegment(idx) => {
                if idx < self.project.chapter.shot_ids.len() {
                    self.selected_shot = idx;
                    self.clear_stale_review_range_for_shot(idx);
                    self.sync_shot_context(Some(0));
                    self.persist_history_async();
                    if let Some(shot) = self.current_shot() {
                        self.status_line = format!("{} ({}f)", shot.id, shot.duration_frames);
                    }
                }
            }
            Action::SelectLine(idx) => {
                if idx < self.project.lines.len() {
                    if self.selected_line != idx {
                        self.text_edit_session_gen = None;
                    }
                    self.selected_line = idx;
                    let line = &self.project.lines[idx];
                    self.status_line = format!("Selected line: [{}] {}", line.speaker, line.id);
                }
            }
            Action::SelectSheet(idx) | Action::SelectCharacter(idx) => {
                if idx < self.project.sheets.len() {
                    self.selected_sheet = idx;
                    self.refresh_selected_sheet_views();
                    let s = &self.project.sheets[idx];
                    let title = vcue_model::sheet_title_display(&self.project, s, self.i18n.active_code());
                    self.status_line = self
                        .i18n
                        .tf("status.sheet_selected_fmt", &[("title", &title), ("outfit", &s.outfit)]);
                }
            }
            Action::SelectViewAngle(idx) => {
                self.selected_view_angle = idx % 5;
                let keys = [
                    "characters.view.face",
                    "characters.view.front",
                    "characters.view.left",
                    "characters.view.right",
                    "characters.view.back",
                ];
                let lbl = self.i18n.t(keys[self.selected_view_angle]).to_string();
                self.status_line = format!("View angle: {lbl}");
            }
            Action::ToggleSheetLock => self.action_toggle_sheet_lock(),
            Action::EditSheetFork => self.action_edit_sheet_fork(),
            Action::EditLineTextDemo | Action::TouchLineAudio => self.action_edit_line_impact(),
            Action::ToggleLineShotAssignment(idx) => self.action_toggle_line_shot_assignment(idx),
            Action::NudgeShotLineOffset(idx, delta) => {
                self.action_nudge_shot_line_offset(idx, delta)
            }
            Action::TogglePlay => self.action_toggle_play(),
            Action::StepFrame(delta) => self.action_step_review_frame(delta),
            Action::ScrubFrame(frame) => {
                self.playing = false;
                self.audio_player.pause();
                self.reset_seam_loop_progress();
                self.audio_loop_rev_baseline = self.audio_player.loop_revolutions();
                self.review.review_frame_accum = 0.0;
                let max_f = self.current_shot_frames().saturating_sub(1);
                let clamped = frame.min(max_f);
                self.playhead_frame = clamped;
                self.history.playhead_frame = clamped;
                self.seek_sync_clock_for_local_frame(clamped);
                let audio_target = if self.v0.chapter_audio_loaded {
                    self.current_global_frame()
                } else {
                    clamped
                };
                self.audio_player.seek_frame(audio_target);
                self.request_proxy_frame_async(clamped);
                self.record_review_position();
                self.status_line = format!("Scrub frame: #{clamped}");
            }
            Action::MarkHere => self.action_mark_here(),
            Action::NudgeDefectStart(delta) => self.action_nudge_defect(delta, 0),
            Action::NudgeDefectEnd(delta) => self.action_nudge_defect(0, delta),
            Action::DragDefectStart(frame) => self.action_drag_defect_start(frame),
            Action::DragDefectEnd(frame) => self.action_drag_defect_end(frame),
            Action::LoadAnchorCandidates => self.action_load_anchor_candidates(),
            Action::ToggleAnchorOverlay => {
                self.show_anchor_picker = !self.show_anchor_picker;
            }
            Action::PickBeforeAnchor(frame) => self.action_pick_before_anchor(frame),
            Action::PickAfterAnchor(frame) => self.action_pick_after_anchor(frame),
            Action::SetRepairBranch(keep_after) => self.action_set_repair_branch(keep_after),
            Action::ImportCandidateFromFile(idx) => self.action_import_candidate(idx),
            Action::SelectCompareTake(idx) => self.action_select_compare_take(idx),
            Action::ScrollCandidates(delta) => {
                let max_sc = self.candidate_files.len().saturating_sub(1);
                self.candidate_scroll =
                    (self.candidate_scroll as isize + delta as isize).clamp(0, max_sc as isize)
                        as usize;
            }
            Action::LoopSeamBefore => self.action_loop_seam(true),
            Action::LoopSeamAfter => self.action_loop_seam(false),
            Action::StopLoop => {
                self.playing = false;
                self.audio_player.pause();
                self.clear_seam_loop();
                self.trim_active_proxy_after_seam_loop();
                self.status_line = self.i18n.t("video.repair.stop_loop").to_string();
            }
            Action::AcknowledgeSeamWarning => self.action_acknowledge_seam_warning(),
            Action::AdoptCandidate => self.action_adopt_candidate(),
            Action::ApproveSelectedTake => self.action_approve_selected_take(),
            Action::ExportChapter => self.action_export_chapter(),
            Action::ExportDraftPreview => self.action_export_draft_preview(),
            Action::QueueComfyUiDryRun => self.action_queue_comfyui_dry_run(),
            Action::SetShotTier(idx, code) => self.action_set_shot_tier(idx, code),
            Action::CycleShotTier(idx) => self.action_cycle_shot_tier(idx),
            Action::RunBatchPhase(phase) => self.action_run_batch_phase(phase),
            Action::GenerateSheetMock(idx) => self.action_generate_sheet_mock(idx),
            Action::GenerateVoiceMock(idx) => self.action_generate_voice_mock(idx),
            Action::GenerateBgmMock => self.action_generate_bgm_mock(),
            Action::RunAudioPrefilter => self.action_run_audio_prefilter(),
            Action::ToggleAudioOutput => self.action_toggle_audio_output(),
            Action::GenerateKeyframeMock => self.action_generate_keyframe_mock(),
            Action::SelectFirstFrame(idx) => self.action_select_first_frame(idx),
            Action::ApproveFirstFrame(idx) => self.action_approve_first_frame(idx),
            Action::ToggleNoFirstFrame => self.action_toggle_no_first_frame(),
            Action::GenerateShotVideoMock => self.action_generate_shot_video_mock(),
            Action::PromoteShotVideo => self.action_promote_shot_video(),
            Action::GenerateRepairCandidateMock => self.action_generate_repair_candidate_mock(),
            Action::OpenFilePicker(kind) => self.action_open_file_picker(kind),
            Action::CloseFilePicker => {
                self.file_picker = None;
                self.async_ui.startup_workers.ext_picker.cancel();
                self.status_line = self.i18n.t("status.picker_closed").to_string();
            }
            Action::PickBrowserFile(idx) => self.action_pick_browser_file(idx),
            Action::LaunchExternalFilePicker => self.action_launch_external_file_picker(),
            Action::BrowsePickerDir(idx) => self.action_browse_picker_dir(idx),
            Action::BrowsePickerParent => self.action_browse_picker_parent(),
            Action::BrowsePickerHome => self.action_browse_picker_home(),
            Action::BrowsePickerWorkspace => self.action_browse_picker_workspace(),
            Action::ConfirmPickerFolder => self.action_confirm_picker_folder(),
            Action::ScrollPicker(delta) => self.action_scroll_picker(delta),
            Action::FocusTextInput(target) => self.action_focus_text_input(target),
            Action::BlurTextInput => self.action_blur_text_input(),
            Action::CommitText(txt) => self.action_commit_text(txt),
            Action::SetImePreedit(pre) => {
                if pre.as_deref().is_some_and(|s| !s.is_empty()) {
                    self.text_cursor.clear_suppressed_ime_commit();
                }
                self.ime_preedit = if self.focused_text_input.is_some() { pre } else { None };
            }
            Action::BackspaceText => self.action_backspace_text(),
            Action::Undo => self.action_undo(),
            Action::Redo => self.action_redo(),
            Action::SaveTimeline => self.action_save_explicit(),
            Action::CancelActive => self.action_cancel_active(),
            Action::RefreshCluster => {
                if !self.is_demo {
                    self.jobs = load_real_jobs(&self.workspace_dir);
                    self.candidate_files = scan_candidate_videos(&self.workspace_dir);
                    self.refresh_change_impact_async();
                }
                self.status_line = format!("Refreshed jobs ({})", self.jobs.len());
            }
            Action::CancelJob(idx) => self.action_cancel_job(idx),
            Action::RetryJob(idx) => self.action_retry_job(idx),
            Action::ToggleTheme => {
                self.theme_choice = self.theme_choice.next();
                self.prefs.theme = self.theme_choice.word().to_ascii_lowercase();
                self.save_prefs_best_effort();
                let w = self.theme_choice.word();
                self.status_line = self.i18n.tf("status.theme_changed", &[("theme", w)]);
            }
            Action::CycleLanguage => self.action_cycle_language(),
            Action::NewBlankProject => self.action_new_blank_project(),
            Action::OpenProjectFolder => self.action_open_file_picker(FilePickerKind::ProjectFolder),
            Action::ImportMarkdownPlan => self.action_open_file_picker(FilePickerKind::PlanMarkdown),
            Action::ImportEpisodeFolder => {
                self.action_open_file_picker(FilePickerKind::EpisodeFolder)
            }
            Action::OpenRecentProject(idx) => self.action_open_recent_project(idx),
            Action::AddShot => self.action_add_shot(),
            Action::DeleteShot(idx) => self.action_delete_shot(idx),
            Action::MoveShotUp(idx) => self.action_move_shot(idx, -1),
            Action::MoveShotDown(idx) => self.action_move_shot(idx, 1),
            Action::AdjustShotDuration(delta) => self.action_adjust_shot_duration(delta),
            Action::AddLine => self.action_add_line(),
            Action::DeleteLine(idx) => self.action_delete_line(idx),
            Action::AddCharacter => self.action_add_character(),
            Action::ScrollShotList(delta) => self.action_scroll_shot_list(delta),
            Action::ScrollLineList(delta) => self.action_scroll_line_list(delta),
            Action::NextWorkflowStep => self.action_next_workflow_step(),
            Action::OpenDemoMode => self.action_open_demo_mode(),
            Action::Quit => return self.action_quit(false),
            Action::ForceQuit => return self.action_quit(true),
            Action::QueueRepair(_) | Action::CancelRepair(_, _) | Action::AcceptCue(_) => {}
            other => {
                if !self.apply_text_cursor_action(other.clone())
                    && !self.apply_v0_action(other.clone())
                    && !self.apply_review_action(other.clone())
                    && !self.apply_bgm_action(other.clone())
                    && !self.apply_remarks_action(other.clone())
                {
                    let _ = self.apply_blocking_action(other);
                }
            }
        }
        false
    }

    fn action_toggle_play(&mut self) {
        if !self.project_loaded {
            self.status_line = "No loaded project to play".to_string();
            return;
        }
        self.playing = !self.playing;
        self.review.review_frame_accum = 0.0;
        self.seek_sync_clock_for_local_frame(self.playhead_frame);
        if self.playing {
            self.v0.last_audio_error = None;
            match self.seam_loop {
                SeamLoopMode::Before { start, end } | SeamLoopMode::After { start, end } => {
                    if (self.async_ui.audio_player_dirty
                        || !self.audio_player.has_loaded_audio()
                        || self.v0.chapter_audio_loaded)
                        && !self.is_demo
                    {
                        self.refresh_shot_audio_player();
                    }
                    let _ = self
                        .audio_player
                        .play_loop_frames(start, end.saturating_add(1));
                }
                SeamLoopMode::None => {
                    let tl = self.chapter_timeline();
                    let cur_g = tl.global_of(self.selected_shot, self.playhead_frame);
                    let (lo, hi) = self.review.review_loop_mode.bounds(&tl, self.selected_shot);
                    let at_chapter_end =
                        matches!(self.review.review_loop_mode, ReviewLoopMode::Chapter)
                            && cur_g >= hi
                            && hi > lo;
                    if cur_g < lo || cur_g > hi || at_chapter_end {
                        self.seek_review_global(lo, false);
                    }
                    let start_g = self.current_global_frame();
                    self.sync_clock.seek_frame(start_g as u64);
                    self.ensure_and_play_active_review_audio();
                    self.maybe_request_review_prefetch(&tl, start_g);
                }
            }
            self.maybe_request_proxy_prefetch(self.playhead_frame);
            if self.wants_continuous_chapter_audio() && self.async_ui.chapter_mix_worker.is_busy() {
                self.status_line = self.i18n.t("audio.chapter_mixing_status").to_string();
            } else {
                let fps_s = self.project.chapter.fps.max(1).to_string();
                let spk = self.audio_output_status().to_string();
                self.status_line = self.i18n.tf(
                    "status.playing_fmt",
                    &[("fps", &fps_s), ("speed", self.review.review_speed.label()), ("speaker", &spk)],
                );
            }
        } else {
            self.audio_player.pause();
            let f_s = self.playhead_frame.to_string();
            self.status_line = self.i18n.tf("status.paused_at_fmt", &[("frame", &f_s)]);
        }
    }

    fn action_cancel_active(&mut self) {
        self.pending_quit_confirm = false;
        if self.focused_text_input.is_some() {
            self.action_blur_text_input();
            return;
        }
        if self.handle_expanded_video_escape() {
            return;
        }
        if self.cancel_active_bg_job() {
            self.status_line = self.i18n.t("status.bg_cancel_req").to_string();
            return;
        }
        self.playing = false;
        self.bgm_preview_playing = false;
        self.audio_player.pause();
        self.clear_seam_loop();
        self.trim_active_proxy_after_seam_loop();
        if self.v0.sheet_lightbox.is_some() {
            self.v0.sheet_lightbox = None;
            self.v0.lightbox_frame = None;
            self.status_line = self.i18n.t("status.ready").to_string();
        } else if self.remarks.show_drawer {
            self.remarks.show_drawer = false;
            self.status_line = self.i18n.t("status.ready").to_string();
        } else if self.file_picker.is_some() {
            self.file_picker = None;
            self.async_ui.startup_workers.ext_picker.cancel();
            self.status_line = self.i18n.t("status.picker_closed").to_string();
        } else if self.show_anchor_picker {
            self.show_anchor_picker = false;
            self.status_line = "Anchor picker closed".to_string();
        } else if self.show_diagnostics {
            self.show_diagnostics = false;
            self.status_line = "Diagnostics closed (press Q to quit)".to_string();
        } else {
            self.status_line = "Cancelled active playback/task (press Q to quit)".to_string();
        }
    }

    fn action_quit(&mut self, force: bool) -> bool {
        if self.focused_text_input.is_some() {
            self.action_blur_text_input();
        }
        if let Err(e) = self.flush_all_saves_before_quit() {
            let short_err: String = if crate::disk_watch::is_lock_busy_err(&e) {
                self.i18n.t("status.quit_lock_busy").to_string()
            } else {
                e.lines().next().unwrap_or(&e).chars().take(60).collect()
            };
            self.status_line = self
                .i18n
                .tf("status.quit_save_failed", &[("err", &short_err)]);
            if !self.pending_quit_confirm {
                self.pending_quit_confirm = true;
                return false;
            }
            self.cancel_active_bg_job();
            return true;
        }
        if force || (!self.has_active_bg_job() && !self.dirty) {
            self.cancel_active_bg_job();
            return true;
        }
        if !self.pending_quit_confirm {
            self.pending_quit_confirm = true;
            self.status_line = self.i18n.t("status.quit_confirm").to_string();
            return false;
        }
        self.cancel_active_bg_job();
        true
    }

    fn action_toggle_sheet_lock(&mut self) {
        let Some(sheet) = self.project.sheets.get(self.selected_sheet).cloned() else {
            return;
        };
        self.history
            .push_undo(format!("Toggle sheet lock: {}", sheet.id), self.project.clone());
        let mut new_locked = false;
        if let Some(s) = self.project.sheets.get_mut(self.selected_sheet) {
            s.locked = !s.locked;
            new_locked = s.locked;
        }
        let state_lbl = if new_locked {
            self.i18n.t("characters.locked").to_string()
        } else {
            self.i18n.t("characters.unlocked").to_string()
        };
        self.status_line = format!("Sheet '{}' lock state: {state_lbl}", sheet.id);
        self.note_non_text_mutation();
        self.dirty = true;
        let _ = self.persist_workspace();
        self.refresh_change_impact_async();
    }

    fn action_edit_sheet_fork(&mut self) {
        if !self.is_demo {
            self.status_line =
                "Simulated sheet fork is only allowed in --demo mode (real project hashes protected)"
                    .to_string();
            return;
        }
        let Some(sheet) = self.project.sheets.get(self.selected_sheet).cloned() else {
            self.status_line = "No character sheet selected".to_string();
            return;
        };
        self.history
            .push_undo(format!("Fork sheet: {}", sheet.id), self.project.clone());

        let mut updated_views = sheet.views.clone();
        let rev_tag = format!("rev:{}:{}", sheet.id, self.project.sheets.len() + 1);
        let new_sha = sha256_bytes(rev_tag.as_bytes());
        if let Some(ref mut front) = updated_views.front {
            front.sha256 = new_sha;
        } else {
            updated_views.front = Some(FileRef {
                path: format!("sheets/{}_front.png", sheet.id),
                sha256: new_sha,
            });
        }
        let mut updated_forbid = sheet.forbid.clone();
        if !updated_forbid.iter().any(|f| f == "modern clothing") {
            updated_forbid.push("modern clothing".to_string());
        }

        match self.project.update_sheet_preserving_locked(
            &sheet.id,
            updated_views,
            updated_forbid,
            None,
        ) {
            Ok(new_id) => {
                if let Some(pos) = self.project.sheets.iter().position(|s| s.id == new_id) {
                    self.selected_sheet = pos;
                }
                self.note_non_text_mutation();
                self.dirty = true;
                self.refresh_selected_sheet_views();
                self.refresh_change_impact_async();
                let imp_s = self.localized_impact_summary();
                if new_id != sheet.id {
                    self.status_line = format!(
                        "[Demo] Preserved locked sheet '{}' -> forked '{}' ({imp_s})",
                        sheet.id, new_id
                    );
                } else {
                    self.status_line = format!("[Demo] Updated sheet '{}' ({imp_s})", new_id);
                }
            }
            Err(e) => self.status_line = format!("Sheet update failed: {e}"),
        }
    }

    fn action_edit_line_impact(&mut self) {
        if !self.is_demo {
            self.status_line =
                "Simulated line audio touch is only allowed in --demo mode (use Import Voice WAV)"
                    .to_string();
            return;
        }
        let line_id = self
            .current_shot()
            .and_then(|s| s.lines.first())
            .map(|r| r.line_id.clone())
            .or_else(|| self.project.lines.get(self.selected_line).map(|l| l.id.clone()));
        let Some(lid) = line_id else {
            self.status_line = "No dialogue line to edit".to_string();
            return;
        };
        self.history
            .push_undo(format!("Edit line: {lid}"), self.project.clone());
        if let Some(line) = self.project.line_mut(&lid) {
            let next_text = if !line.text.ends_with(" (edited)") {
                format!("{} (edited)", line.text)
            } else {
                line.text.trim_end_matches(" (edited)").to_string()
            };
            update_line_text_safely(line, next_text);
            let new_sha = sha256_bytes(format!("audio_rev:{}:{}", line.id, line.text).as_bytes());
            if let Some(ref mut audio) = line.audio {
                audio.sha256 = new_sha;
            } else {
                line.audio = Some(FileRef {
                    path: format!("audio/{}.wav", line.id),
                    sha256: new_sha,
                });
            }
        }
        self.note_non_text_mutation();
        self.dirty = true;
        self.refresh_change_impact_async();
        let imp_s = self.localized_impact_summary();
        self.status_line = format!("[Demo] Line change applied: {imp_s} (approved takes preserved)");
    }

    fn action_save_explicit(&mut self) {
        if self.is_demo {
            self.status_line = self.i18n.t("status.demo_save_disabled").to_string();
            return;
        }
        if !self.dirty && self.v0.disk_save_error.is_some() {
            self.v0.project_disk_stamp = None;
            if self.poll_external_disk_changes() && self.v0.disk_save_error.is_none() {
                return;
            }
        }
        match self.persist_workspace() {
            Ok(()) => self.status_line = self.i18n.tf("status.saved_pair", &[("proj", PROJECT_V4_FILENAME), ("hist", HISTORY_V4_FILENAME)]),
            Err(e) if self.v0.disk_save_error.is_none() => self.status_line = e,
            Err(_) => {}
        }
    }
}
