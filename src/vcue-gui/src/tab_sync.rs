//! Tab-switch synchronization between `0. Watch` (`WorkbenchTab::Main`), `5. Video`,
//! and `1. Plan` (`WorkbenchTab::Chapter`).
//!
//! When playback in Watch is stopped (or stopped automatically by switching to `1. Plan`),
//! resolves the exact shot at the current Watch playhead via `chapter_timeline()`, selects it,
//! and positions `shot_scroll` so the current shot card is cleanly visible in `1. Plan`.

use crate::state::{SeamLoopMode, WorkbenchState, WorkbenchTab};
use crate::workspace::scan_candidate_videos;
use vcue_audio::AudioSinkBackend;
use vcue_core::ReviewLoopMode;

/// Fallback visible shot-card count used before `paint_chapter_tab` measures the viewport.
pub(crate) const DEFAULT_PLAN_VISIBLE_SLOTS: usize = 6;

/// Compute the 0-based `shot_scroll` offset that frames `selected_shot` cleanly inside a
/// viewport showing `visible_slots` shot cards out of `total_shots`, clamped to valid bounds.
pub(crate) fn compute_plan_shot_scroll(
    selected_shot: usize,
    total_shots: usize,
    visible_slots: usize,
) -> usize {
    if total_shots == 0 {
        return 0;
    }
    let sel = selected_shot.min(total_shots - 1);
    let slots = visible_slots.max(1);
    if total_shots <= slots {
        return 0;
    }
    let max_scroll = total_shots.saturating_sub(slots);
    let lead = slots.saturating_sub(1) / 2;
    sel.saturating_sub(lead).min(max_scroll)
}

impl WorkbenchState {
    /// Default review loop mode for the currently active tab: `CurrentShot` on `5. Video`,
    /// `Chapter` on `0. Watch` and all other tabs.
    pub(crate) fn default_loop_mode_for_active_tab(&self) -> ReviewLoopMode {
        if self.active_tab == WorkbenchTab::Video {
            ReviewLoopMode::CurrentShot
        } else {
            ReviewLoopMode::Chapter
        }
    }

    /// Record an explicit loop-mode mutation on the active tab so `0. Watch` persists its
    /// preferred loop mode (`watch_loop_mode`) and `5. Video` respects explicit user overrides.
    pub(crate) fn note_explicit_loop_mode_change(&mut self) {
        if self.active_tab == WorkbenchTab::Main {
            self.review.watch_loop_mode = self.review.review_loop_mode;
        } else if self.active_tab == WorkbenchTab::Video {
            self.review.explicit_loop_mode_in_video = true;
        }
    }

    /// Configure the initial workbench tab at launch (`--tab <idx>`), activating `CurrentShot`
    /// loop by default for `5. Video` across both synchronous and async workspace loads.
    pub fn set_initial_tab(&mut self, tab: WorkbenchTab) {
        self.active_tab = tab;
        self.v0.initial_launch_tab = self.v0.startup_loading.then_some(tab);
        self.apply_initial_tab_defaults(tab);
    }

    /// Apply per-tab default loop mode and media fallbacks when landing directly on `tab`
    /// (initial launch or completion of async workspace load).
    pub(crate) fn apply_initial_tab_defaults(&mut self, tab: WorkbenchTab) {
        if tab == WorkbenchTab::Video {
            self.review.review_loop_mode = ReviewLoopMode::CurrentShot;
            self.review.review_range_start = None;
            self.review.review_range_end = None;
            self.review.explicit_loop_mode_in_video = false;
            self.review.review_frame_accum = 0.0;
            if self.project_loaded {
                self.seek_sync_clock_for_local_frame(self.playhead_frame);
                self.refresh_review_fallback_first_frame();
                self.refresh_v0_blocking_fallback();
            }
        } else if tab == WorkbenchTab::Main {
            self.review.explicit_loop_mode_in_video = false;
        }
    }

    /// Restore `0. Watch`'s saved loop mode (`watch_loop_mode`, defaulting to `Chapter`, or
    /// its clamped `Range`) when returning to `WorkbenchTab::Main`.
    pub(crate) fn restore_watch_loop_mode(&mut self, prev_tab: WorkbenchTab) {
        let tl = self.chapter_timeline();
        match self.review.watch_loop_mode {
            ReviewLoopMode::Range {
                start_global,
                end_global,
            } if !tl.is_empty() => {
                let lo = tl.clamp_global(start_global.min(end_global));
                let hi = tl.clamp_global(start_global.max(end_global));
                self.review.review_range_start = Some(lo);
                self.review.review_range_end = Some(hi);
                self.review.review_loop_mode = ReviewLoopMode::Range {
                    start_global: lo,
                    end_global: hi,
                };
            }
            ReviewLoopMode::Range { .. } => {
                self.review.review_range_start = None;
                self.review.review_range_end = None;
                self.review.review_loop_mode = ReviewLoopMode::Chapter;
                self.review.watch_loop_mode = ReviewLoopMode::Chapter;
            }
            other => {
                if prev_tab == WorkbenchTab::Video
                    || matches!(self.review.review_loop_mode, ReviewLoopMode::Range { .. })
                {
                    self.review.review_range_start = None;
                    self.review.review_range_end = None;
                }
                self.review.review_loop_mode = other;
            }
        }
        self.review.explicit_loop_mode_in_video = false;
        self.review.review_frame_accum = 0.0;
    }

    /// Explicit user loop-mode override (`0` = Chapter, `1` = CurrentShot, `2` = Range).
    pub(crate) fn action_set_review_loop_mode(&mut self, code: u8) {
        let tl = self.chapter_timeline();
        let mode = match code {
            0 => ReviewLoopMode::Chapter,
            1 => ReviewLoopMode::CurrentShot,
            _ => {
                let (s, e) = match (
                    self.review.review_range_start,
                    self.review.review_range_end,
                ) {
                    (Some(a), Some(b)) => (tl.clamp_global(a.min(b)), tl.clamp_global(a.max(b))),
                    (Some(a), None) => {
                        let g = self.current_global_frame();
                        (tl.clamp_global(a.min(g)), tl.clamp_global(a.max(g)))
                    }
                    _ => {
                        let g = self.current_global_frame();
                        let fps = self.project.chapter.fps.max(1);
                        let end = tl.clamp_global(g.saturating_add(fps));
                        (g, end)
                    }
                };
                self.review.review_range_start = Some(s);
                self.review.review_range_end = Some(e);
                ReviewLoopMode::Range {
                    start_global: s,
                    end_global: e,
                }
            }
        };
        self.clear_seam_loop();
        self.review.review_loop_mode = mode;
        self.note_explicit_loop_mode_change();
        self.review.review_frame_accum = 0.0;
        if self.playing {
            self.ensure_and_play_active_review_audio();
        } else if !self.wants_continuous_chapter_audio() && self.v0.chapter_audio_loaded {
            self.audio_player.clear_source();
            self.v0.chapter_audio_loaded = false;
            self.async_ui.audio_player_dirty = true;
        }
        let mode_lbl = match mode {
            ReviewLoopMode::Chapter => self.i18n.t("video.review.full_chapter").to_string(),
            ReviewLoopMode::CurrentShot => self.i18n.t("video.review.loop_shot").to_string(),
            ReviewLoopMode::Range {
                start_global,
                end_global,
            } => format!(
                "{} ({start_global}~{end_global})",
                self.i18n.t("video.review.loop_range")
            ),
        };
        self.status_line = self.i18n.tf("video.review.loop_set", &[("mode", &mode_lbl)]);
    }

    /// Switch active workbench tab, syncing Watch -> Plan shot position and scroll cleanly.
    pub(crate) fn action_select_tab(&mut self, idx: usize) {
        let prev_tab = self.active_tab;
        let next_tab = WorkbenchTab::from_index(idx);

        let mut should_persist_watch_pos = false;
        if next_tab == WorkbenchTab::Chapter {
            if matches!(prev_tab, WorkbenchTab::Main | WorkbenchTab::Video) || self.playing {
                self.stop_watch_playback_and_resolve_shot();
                should_persist_watch_pos = true;
            } else {
                self.clamp_selected_shot_to_timeline();
            }
        } else if matches!(prev_tab, WorkbenchTab::Main | WorkbenchTab::Video) {
            self.record_review_position();
            if prev_tab != next_tab {
                should_persist_watch_pos = true;
            }
        }
        if should_persist_watch_pos {
            self.persist_watch_position_async();
        }

        if prev_tab != next_tab {
            if prev_tab == WorkbenchTab::Main {
                self.review.watch_loop_mode = self.review.review_loop_mode;
            }
            if next_tab == WorkbenchTab::Video {
                self.review.review_loop_mode = ReviewLoopMode::CurrentShot;
                self.review.review_range_start = None;
                self.review.review_range_end = None;
                self.review.explicit_loop_mode_in_video = false;
                self.review.review_frame_accum = 0.0;
            } else if next_tab == WorkbenchTab::Main {
                self.restore_watch_loop_mode(prev_tab);
            }
        }

        self.active_tab = next_tab;
        if self.active_tab != WorkbenchTab::Objects {
            self.action_close_object_lightbox();
        }
        if self.active_tab != WorkbenchTab::Blocking {
            self.action_close_blocking_set_ref_lightbox();
        }
        if !self.supports_video_expand() {
            self.v0.video_expanded = false;
        }
        if self.active_tab != WorkbenchTab::Main && !self.bgm_preview_playing {
            self.async_ui.chapter_mix_worker.cancel();
        }
        let mut refreshed_review_audio = false;
        if self.active_tab != WorkbenchTab::Main && self.v0.chapter_audio_loaded {
            self.audio_player.clear_source();
            self.v0.chapter_audio_loaded = false;
            self.async_ui.audio_player_dirty = true;
            if self.playing {
                self.ensure_and_play_active_review_audio();
                refreshed_review_audio = true;
            }
        }

        if self.active_tab == WorkbenchTab::Main {
            self.on_select_main_tab();
            if self.playing
                && self.wants_continuous_chapter_audio()
                && !self.v0.chapter_audio_loaded
            {
                self.ensure_and_play_active_review_audio();
            }
        } else if self.active_tab == WorkbenchTab::Characters {
            self.refresh_selected_sheet_views();
        } else if self.active_tab == WorkbenchTab::Objects {
            self.objects_ui.sync_from_project(&self.project);
            self.ensure_active_object_ref_thumb_loaded();
        } else if self.active_tab == WorkbenchTab::Blocking {
            self.refresh_blocking_eval();
            self.ensure_blender_probed();
        } else if self.active_tab == WorkbenchTab::Video {
            self.candidate_files = scan_candidate_videos(&self.workspace_dir);
            self.seek_sync_clock_for_local_frame(self.playhead_frame);
            if self.playing && !refreshed_review_audio {
                self.ensure_and_play_active_review_audio();
            }
            self.request_proxy_frame_async(self.playhead_frame);
            self.request_selected_shot_first_frames_async();
            self.refresh_review_fallback_first_frame();
            self.refresh_v0_blocking_fallback();
        } else if matches!(
            self.active_tab,
            WorkbenchTab::Chapter | WorkbenchTab::Sound | WorkbenchTab::Export
        ) {
            if self.active_tab == WorkbenchTab::Chapter {
                self.sync_plan_scroll_to_selected();
            }
            self.refresh_change_impact_async();
            if matches!(self.active_tab, WorkbenchTab::Sound | WorkbenchTab::Export) {
                self.ensure_audio_caches_loaded();
            }
        }

        let tab_lbl = self.i18n.t(self.active_tab.label_key()).to_string();
        self.status_line = self.i18n.tf("status.tab_switched", &[("tab", &tab_lbl)]);
    }

    /// Stop active Watch/Review playback cleanly at the exact current shot/frame and resolve
    /// `(selected_shot, playhead_frame)` through `chapter_timeline()`.
    pub(crate) fn stop_watch_playback_and_resolve_shot(&mut self) {
        let was_playing = self.playing;
        let tl = self.chapter_timeline();

        if tl.is_empty() {
            if was_playing {
                self.playing = false;
                self.audio_player.pause();
                self.review.review_frame_accum = 0.0;
                self.clear_seam_loop();
            }
            self.selected_shot = 0;
            self.playhead_frame = 0;
            self.shot_scroll = 0;
            self.v0.plan_effective_scroll.set(0);
            self.v0.plan_reveal_selected.set(false);
            return;
        }

        let mut target_global = if self.selected_shot < self.project.chapter.shot_ids.len() {
            tl.global_of(self.selected_shot, self.playhead_frame)
        } else {
            tl.clamp_global(self.sync_clock.video_frame as u32)
        };

        if was_playing && self.seam_loop == SeamLoopMode::None {
            let audio_master = self.review.review_speed.is_realtime()
                && self.audio_player.has_loaded_audio()
                && !self.audio_muted
                && self.audio_player.state().is_playing
                && self.audio_player.state().backend != AudioSinkBackend::NullHeadless;
            if audio_master {
                if let Some(af) = self.audio_player.audio_clock_frame() {
                    let candidate = if self.v0.chapter_audio_loaded {
                        af
                    } else {
                        let shot_start = tl
                            .span(self.selected_shot)
                            .map(|s| s.global_start)
                            .unwrap_or(0);
                        shot_start.saturating_add(af)
                    };
                    let (lo, hi) = self.review.review_loop_mode.bounds(&tl, self.selected_shot);
                    target_global = candidate.clamp(lo, hi);
                }
            }
        }

        if was_playing {
            self.playing = false;
            self.audio_player.pause();
            self.review.review_frame_accum = 0.0;
            self.clear_seam_loop();
            self.trim_active_proxy_after_seam_loop();
        }

        if let Some((shot_idx, local_frame, span)) = tl.locate_global_clamped(target_global) {
            let shot_changed = shot_idx != self.selected_shot;
            self.selected_shot = shot_idx;
            self.playhead_frame = local_frame;
            self.history.selected_shot_id = Some(span.shot_id.clone());
            self.history.playhead_frame = local_frame;
            self.sync_clock
                .seek_frame(tl.global_of(shot_idx, local_frame) as u64);
            if shot_changed {
                self.compare_take_id = self.current_shot().and_then(|shot| {
                    shot.selected_take_id.clone().or_else(|| {
                        self.project
                            .takes
                            .iter()
                            .find(|t| t.shot_id == shot.id)
                            .map(|t| t.id.clone())
                    })
                });
                self.sync_v0_script_autoscroll();
            }
        }
        self.record_review_position();
    }

    fn clamp_selected_shot_to_timeline(&mut self) {
        let len = self.project.chapter.shot_ids.len();
        if len == 0 {
            self.selected_shot = 0;
            self.playhead_frame = 0;
        } else if self.selected_shot >= len {
            self.selected_shot = len - 1;
            self.playhead_frame = self
                .playhead_frame
                .min(self.current_shot_frames().saturating_sub(1));
        }
    }

    /// Scroll `1. Plan` shot list so `self.selected_shot` is cleanly visible inside the viewport.
    pub(crate) fn sync_plan_scroll_to_selected(&mut self) {
        let total = self.project.computed_shot_spans().len();
        if total == 0 {
            self.selected_shot = 0;
            self.shot_scroll = 0;
            self.v0.plan_effective_scroll.set(0);
            self.v0.plan_reveal_selected.set(false);
            return;
        }
        self.selected_shot = self.selected_shot.min(total - 1);
        let measured = self.v0.plan_visible_slots.get();
        let slots = if measured > 0 {
            measured
        } else {
            DEFAULT_PLAN_VISIBLE_SLOTS
        };
        let target = compute_plan_shot_scroll(self.selected_shot, total, slots);
        self.shot_scroll = target;
        self.v0.plan_effective_scroll.set(target);
        self.v0.plan_reveal_selected.set(true);
    }

    /// Keep `1. Plan` scroll stable when clicking an already-visible shot card, and reveal
    /// the shot only if selected programmatically while scrolled out of view.
    pub(crate) fn sync_plan_scroll_on_select_shot(&mut self, idx: usize) {
        if self.active_tab != WorkbenchTab::Chapter {
            return;
        }
        let total = self.project.computed_shot_spans().len();
        if total == 0 {
            self.shot_scroll = 0;
            self.v0.plan_effective_scroll.set(0);
            self.v0.plan_reveal_selected.set(false);
            return;
        }
        if self.v0.plan_reveal_selected.replace(false) {
            self.shot_scroll = self.v0.plan_effective_scroll.get();
        }
        let measured = self.v0.plan_visible_slots.get();
        let slots = if measured > 0 {
            measured
        } else {
            DEFAULT_PLAN_VISIBLE_SLOTS
        };
        let cur_start = self.shot_scroll.min(total.saturating_sub(1));
        if idx < cur_start || idx >= cur_start.saturating_add(slots) {
            let target = compute_plan_shot_scroll(idx, total, slots);
            self.shot_scroll = target;
            self.v0.plan_effective_scroll.set(target);
        } else {
            self.shot_scroll = cur_start;
            self.v0.plan_effective_scroll.set(cur_start);
        }
    }

    fn can_keyboard_navigate_sheets(&self) -> bool {
        self.active_tab == WorkbenchTab::Characters
            && !self.is_video_expanded()
            && self.focused_text_input.is_none()
            && self.ime_preedit.is_none()
            && self.file_picker.is_none()
            && !self.remarks.show_drawer
            && !self.remarks.show_lico_picker
            && self.v0.sheet_lightbox.is_none()
            && !self.show_diagnostics
    }

    /// Keep `2. Characters` sheet list scrolled so `self.selected_sheet` is cleanly visible.
    pub(crate) fn ensure_selected_sheet_visible(&mut self) {
        let total = self.project.sheets.len();
        if total == 0 {
            self.v0.sheet_list_scroll = 0;
            self.v0.sheet_list_effective_scroll.set(0);
            self.v0.sheet_list_reveal_selected.set(false);
            return;
        }
        let measured = self.v0.sheet_list_visible_slots.get();
        let slots = if measured > 0 {
            measured
        } else {
            DEFAULT_SHEET_VISIBLE_SLOTS
        };
        let base = if measured > 0 && self.v0.sheet_list_reveal_selected.get() {
            self.v0.sheet_list_effective_scroll.get()
        } else {
            self.v0.sheet_list_scroll
        };
        let next = keep_sheet_in_view(base, self.selected_sheet, total, slots);
        self.v0.sheet_list_scroll = next;
        self.v0.sheet_list_effective_scroll.set(next);
        self.v0.sheet_list_reveal_selected.set(true);
    }

    /// Move `selected_sheet` by `delta` on `2. Characters`, clamping to valid bounds,
    /// auto-scrolling the character list, and refreshing the character reference views.
    pub(crate) fn navigate_sheet_by(&mut self, delta: isize) {
        if !self.can_keyboard_navigate_sheets() {
            return;
        }
        let total = self.project.sheets.len();
        if total == 0 {
            self.selected_sheet = 0;
            self.ensure_selected_sheet_visible();
            return;
        }
        let current = self.selected_sheet.min(total - 1);
        let target = (current as isize + delta).clamp(0, (total - 1) as isize) as usize;
        if target != self.selected_sheet {
            self.selected_sheet = target;
            self.ensure_selected_sheet_visible();
            self.refresh_selected_sheet_views();
            let s = &self.project.sheets[target];
            let title =
                vcue_model::sheet_title_display(&self.project, s, self.i18n.active_code());
            self.status_line = self
                .i18n
                .tf("status.sheet_selected_fmt", &[("title", &title), ("outfit", &s.outfit)]);
        } else {
            self.ensure_selected_sheet_visible();
        }
    }
}

/// Fallback visible character-card count before `paint_sheets_tab` measures the viewport.
pub(crate) const DEFAULT_SHEET_VISIBLE_SLOTS: usize = 6;

/// Adjust `scroll` minimally so `selected` is guaranteed inside `[scroll, scroll + visible_slots)`.
pub(crate) fn keep_sheet_in_view(
    scroll: usize,
    selected: usize,
    total_sheets: usize,
    visible_slots: usize,
) -> usize {
    if total_sheets == 0 {
        return 0;
    }
    let slots = visible_slots.max(1);
    let max_scroll = total_sheets.saturating_sub(slots);
    let sel = selected.min(total_sheets - 1);
    let mut next = scroll.min(max_scroll);
    if sel < next {
        next = sel;
    } else if sel >= next.saturating_add(slots) {
        next = sel.saturating_add(1).saturating_sub(slots);
    }
    next.min(max_scroll)
}
