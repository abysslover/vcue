//! V0 Unified Main Screen (`0. Watch / 보기`) state management, 4-tier visual fallback
//! (Video Take -> First-Frame PNG -> V5b Blocking Layout PNG -> Dark Slate), lightweight
//! waveform caching, Bible script auto-scroll (yielding 4s to manual wheel), and A/V sync.

use crate::state::{WorkbenchState, WorkbenchTab};
use crate::workspace::{
    build_line_audio_cache, collect_missing_media_paths_fast, estimate_workspace_media_bytes,
    load_bounded_image_thumbnail, load_sheet_view_thumbnail, resolve_workspace_path,
    run_line_prefilter_cache, LARGE_WORKSPACE_MEDIA_THRESHOLD_BYTES,
};
use std::time::{Duration, Instant};
use vcue_core::{
    compute_chapter_waveform_summary, effective_chapter_script, is_god_speaker,
    validate_chapter_line_timings, ReviewLoopMode,
};
use vcue_gui_primitives::controls::Action;
use vcue_model::ScriptEntry;
use vcue_splice::{RgbFrame, HD_PREVIEW_MAX_WIDTH};

const MANUAL_SCROLL_YIELD: Duration = Duration::from_secs(4);
const V0_WAVEFORM_BUCKETS: usize = 640;

impl WorkbenchState {
    /// Returns `true` when on-disk workspace media exceeds the fast-startup threshold (`16 MiB`).
    pub(crate) fn is_large_media_workspace(&self) -> bool {
        if !self.project_loaded || self.is_demo {
            return false;
        }
        if self.v0.async_io_enabled {
            if let Some(cached) = self.v0.cached_large_ws {
                return cached;
            }
        }
        estimate_workspace_media_bytes(&self.workspace_dir, &self.project)
            > LARGE_WORKSPACE_MEDIA_THRESHOLD_BYTES
    }

    /// Lazily populate voice waveform envelopes, voice DSP prefilter reports, and BGM prefilter
    /// reports when entering Sound/Export tabs on large workspaces whose startup deferred them.
    pub fn ensure_audio_caches_loaded(&mut self) {
        if !self.project_loaded || self.is_demo {
            return;
        }
        let has_voiced_lines = self.project.lines.iter().any(|l| !l.subtitle_only);
        if has_voiced_lines && self.line_audio_cache.is_empty() {
            self.line_audio_cache = build_line_audio_cache(&self.workspace_dir, &self.project);
        }
        let has_audio_files = self
            .project
            .lines
            .iter()
            .any(|l| !l.subtitle_only && l.audio.is_some());
        if has_audio_files && self.prefilter_cache.is_empty() {
            self.prefilter_cache = run_line_prefilter_cache(&self.workspace_dir, &self.project);
        }
        self.ensure_bgm_prefilter_loaded();
    }

    /// Fast startup change-impact pass for large workspaces (`> 16 MiB`): computes structural
    /// impact + fast file-existence checks without SHA-256 hashing 220+ MiB before frame 0.
    pub(crate) fn refresh_change_impact_fast(&mut self) {
        let mut impact = self.project.compute_change_impact();
        if !self.is_demo && self.project_loaded {
            let missing = collect_missing_media_paths_fast(&self.workspace_dir, &self.project);
            for path in missing {
                if !impact.missing_files.contains(&path) {
                    impact.missing_files.push(path);
                }
            }
        }
        self.change_impact = impact;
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
    }

    /// Ensure `self.v0.waveform` is up to date for the current project mutation generation.
    /// Runs in `< 10 ms` and `< 4 KiB` RAM via stride-sampled WAV peak reads.
    pub fn ensure_v0_waveform_cached(&mut self) {
        if !self.project_loaded {
            return;
        }
        if self.v0.waveform_cache_gen == Some(self.project_mutation_gen)
            && !self.v0.waveform.peaks.is_empty()
        {
            return;
        }
        self.v0.waveform =
            compute_chapter_waveform_summary(&self.workspace_dir, &self.project, V0_WAVEFORM_BUCKETS);
        self.v0.waveform_cache_gen = Some(self.project_mutation_gen);
    }

    /// Lazy-load ONLY the currently displayed shot's V5b blocking viewport PNG/JPG when
    /// the shot has neither a playable video take nor a first-frame PNG, and keep V13-4
    /// canonical character faces cached when the Shot Characters strip is open.
    pub(crate) fn refresh_v0_blocking_fallback(&mut self) {
        if self.v0.show_shot_chars {
            self.ensure_v0_shot_char_faces_loaded();
        }
        let Some(shot) = self.current_shot().cloned() else {
            self.v0.fallback_blocking_shot_id = None;
            self.v0.fallback_blocking_frame = None;
            return;
        };
        let has_playable_video = self.active_preview_take().is_some_and(|t| {
            !self.is_demo && resolve_workspace_path(&self.workspace_dir, &t.video.path).is_file()
        });
        if has_playable_video || self.current_review_fallback_first_frame().is_some() {
            self.v0.fallback_blocking_shot_id = None;
            self.v0.fallback_blocking_frame = None;
            return;
        }
        if self.v0.fallback_blocking_shot_id.as_deref() == Some(shot.id.as_str())
            && self.v0.fallback_blocking_frame.is_some()
        {
            return;
        }
        let vp_ref = shot
            .blocking
            .as_ref()
            .and_then(|b| b.passes.viewport_png.as_ref())
            .cloned();
        let Some(vp_ref) = vp_ref else {
            self.v0.fallback_blocking_shot_id = Some(shot.id);
            self.v0.fallback_blocking_frame = None;
            return;
        };
        let loaded = if !self.is_demo {
            load_bounded_image_thumbnail(&self.workspace_dir, &vp_ref, HD_PREVIEW_MAX_WIDTH)
        } else {
            None
        };
        self.v0.fallback_blocking_shot_id = Some(shot.id);
        self.v0.fallback_blocking_frame = loaded;
    }

    /// Returns the cached V5b blocking viewport image for the currently displayed shot, if any.
    pub fn current_v0_fallback_blocking_frame(&self) -> Option<&RgbFrame> {
        let shot = self.current_shot()?;
        if self.v0.fallback_blocking_shot_id.as_deref() == Some(shot.id.as_str()) {
            return self.v0.fallback_blocking_frame.as_ref();
        }
        None
    }

    /// Returns the live subtitle overlay string for the currently displayed shot,
    /// selecting the active `offset_frames` (`at_frame`) caption group at `self.playhead_frame`.
    pub fn current_shot_subtitle_text(&self) -> String {
        let Some(shot) = self.current_shot() else {
            return String::new();
        };
        if !shot.lines.is_empty() {
            let mut timed: Vec<(u32, usize, &str)> = shot
                .lines
                .iter()
                .enumerate()
                .filter_map(|(idx, lr)| {
                    let text = self.project.line(&lr.line_id)?.text.trim();
                    (!text.is_empty()).then_some((lr.offset_frames, idx, text))
                })
                .collect();
            if !timed.is_empty() {
                timed.sort_by_key(|&(off, idx, _)| (off, idx));
                let active_off = timed
                    .iter()
                    .rev()
                    .find(|&&(off, _, _)| off <= self.playhead_frame)
                    .map(|&(off, _, _)| off)
                    .unwrap_or(timed[0].0);
                let active_texts: Vec<&str> = timed
                    .into_iter()
                    .filter(|&(off, _, _)| off == active_off)
                    .map(|(_, _, text)| text)
                    .collect();
                return active_texts.join(" ");
            }
        }
        let script = effective_chapter_script(&self.project);
        let from_script: Vec<&str> = script
            .iter()
            .filter(|e| e.shot_id.as_deref() == Some(shot.id.as_str()))
            .map(|e| e.text.trim())
            .filter(|t| !t.is_empty())
            .collect();
        from_script.join(" ")
    }

    /// Find the index of the active shot's script entry in `script` (falling back to the
    /// closest preceding shot's script entry for silent reaction shots).
    pub fn active_script_entry_index(&self, script: &[ScriptEntry]) -> Option<usize> {
        if script.is_empty() {
            return None;
        }
        let cur_shot = self.current_shot()?;
        if let Some(pos) = script
            .iter()
            .position(|e| e.shot_id.as_deref() == Some(cur_shot.id.as_str()))
        {
            return Some(pos);
        }
        // Fallback: walk backwards through chapter.shot_ids from selected_shot to find latest verse
        for idx in (0..self.selected_shot).rev() {
            if let Some(prev_id) = self.project.chapter.shot_ids.get(idx) {
                if let Some(pos) = script
                    .iter()
                    .rposition(|e| e.shot_id.as_deref() == Some(prev_id.as_str()))
                {
                    return Some(pos);
                }
            }
        }
        Some(0)
    }

    /// Auto-scroll the V0 Bible script panel smoothly when playback advances to a new shot,
    /// yielding for 4 seconds after any manual wheel/button scroll.
    pub(crate) fn sync_v0_script_autoscroll(&mut self) {
        let Some(shot_id) = self.current_shot().map(|s| s.id.clone()) else {
            return;
        };
        if self.v0.last_auto_shot_id.as_deref() == Some(shot_id.as_str()) {
            return;
        }
        self.v0.last_auto_shot_id = Some(shot_id);
        if let Some(ts) = self.v0.last_manual_scroll {
            if ts.elapsed() < MANUAL_SCROLL_YIELD {
                return;
            }
        }
        let script = effective_chapter_script(&self.project);
        if let Some(active_idx) = self.active_script_entry_index(&script) {
            self.v0.script_scroll = active_idx.saturating_sub(2);
        }
    }

    /// Compute active BGM `(candidate_id, label, bgm_pos_sec)` at `current_global_frame()`,
    /// returning `(None, None, None)` during God-speech silence windows.
    pub fn active_v0_bgm_context(&self) -> (Option<String>, Option<String>, Option<f64>) {
        let tl = self.chapter_timeline();
        if tl.is_empty() {
            return (None, None, None);
        }
        let cur_g = self.current_global_frame();
        let fps_f = self.project.chapter.fps.max(1) as f64;
        let total_f = tl.total_frames().max(1) as f32;
        let frac = (cur_g as f32 / total_f).clamp(0.0, 1.0);

        if self.v0.waveform.god_duck_db.is_none()
            && self
                .v0
                .waveform
                .god_windows
                .iter()
                .any(|&(gs, ge)| frac >= gs && frac < ge)
        {
            return (None, None, None);
        }

        // Also guard against God lines directly if waveform wasn't computed yet (hard-mute mode)
        if self.v0.waveform.god_duck_db.is_none() {
            if let Some(shot) = self.current_shot() {
                if shot.lines.iter().any(|lr| {
                    self.project
                        .line(&lr.line_id)
                        .is_some_and(|l| !l.subtitle_only && is_god_speaker(&l.speaker))
                }) {
                    return (None, None, None);
                }
            }
        }

        for region in &self.project.chapter.bgm_regions {
            if let Some((sf, ef)) = self.project.resolve_bgm_region_frames(region) {
                if cur_g >= sf && cur_g < ef {
                    let pos_sec = (region.source_in_ms as f64) / 1000.0
                        + ((cur_g.saturating_sub(sf) as f64) / fps_f);
                    let rounded = (pos_sec * 100.0).round() / 100.0;
                    let cid = region
                        .candidate_id
                        .clone()
                        .unwrap_or_else(|| region.id.clone());
                    let label = region
                        .candidate_id
                        .as_deref()
                        .and_then(|id| self.project.chapter.bgm_candidate(id))
                        .map(|c| c.label.clone())
                        .unwrap_or_else(|| region.id.clone());
                    return (Some(cid), Some(label), Some(rounded));
                }
            }
        }

        if let Some(sel) = self.project.chapter.selected_bgm_candidate() {
            let pos_sec = (cur_g as f64) / fps_f;
            let rounded = (pos_sec * 100.0).round() / 100.0;
            return (Some(sel.id.clone()), Some(sel.label.clone()), Some(rounded));
        }

        (None, None, None)
    }

    /// Refresh V0 Main Screen state when switching onto `WorkbenchTab::Main`.
    pub(crate) fn on_select_main_tab(&mut self) {
        if self.v0.async_io_enabled || self.is_large_media_workspace() {
            self.request_v0_waveform_async();
            self.request_proxy_frame_async(self.playhead_frame);
        } else {
            self.ensure_v0_waveform_cached();
            self.ensure_proxy_frame_sync(self.playhead_frame);
        }
        self.refresh_review_fallback_first_frame();
        self.refresh_v0_blocking_fallback();
        self.sync_v0_script_autoscroll();
    }

    /// Advance 1x chapter playback using `AudioSyncClock` anchored to global chapter time so
    /// picture, highlighted Bible verse, and `AudioSyncClock` stay within `<= 1 frame` across
    /// full 8-minute (483.7s) chapters without cumulative rounding drift.
    pub(crate) fn step_v0_realtime_sync_inner(
        &mut self,
        delta_ms: f64,
        bounds: (u32, u32),
        wrap_at_end: bool,
    ) -> (u32, bool) {
        let (lo, hi) = if bounds.0 <= bounds.1 {
            bounds
        } else {
            (bounds.1, bounds.0)
        };
        self.sync_clock.advance_ms(delta_ms);
        let candidate = self.sync_clock.video_frame as u32;
        if candidate > hi {
            if wrap_at_end {
                self.sync_clock.seek_frame(lo as u64);
                (lo, false)
            } else {
                self.sync_clock.seek_frame(hi as u64);
                (hi, true)
            }
        } else if candidate < lo {
            self.sync_clock.seek_frame(lo as u64);
            (lo, false)
        } else {
            (candidate, false)
        }
    }

    /// Ensure canonical face (and front fallback) thumbnails for every sheet linked to the
    /// currently displayed shot are loaded in `self.sheet_view_cache` (V13-4).
    pub(crate) fn ensure_v0_shot_char_faces_loaded(&mut self) {
        if self.is_demo || !self.project_loaded {
            return;
        }
        let Some(shot) = self.current_shot().cloned() else {
            return;
        };
        for sheet_id in &shot.sheet_ids {
            let Some(sheet) = self.project.sheets.iter().find(|s| &s.id == sheet_id).cloned()
            else {
                continue;
            };
            for (angle_idx, fref_opt) in [
                (0usize, sheet.views.face.as_ref()),
                (1usize, sheet.views.front.as_ref()),
            ] {
                let key = (sheet.id.clone(), angle_idx);
                if self.sheet_view_cache.contains_key(&key) {
                    continue;
                }
                if let Some(fref) = fref_opt {
                    if let Some(frame) = load_sheet_view_thumbnail(&self.workspace_dir, fref) {
                        self.sheet_view_cache.insert(key, frame);
                    }
                }
            }
        }
    }

    /// Load a high-resolution bounded frame (`<= 960px`) for the V13-3 sheet lightbox modal.
    fn load_lightbox_frame(&mut self, sheet_idx: usize, angle_idx: usize) {
        if self.is_demo || !self.project_loaded {
            self.v0.lightbox_frame = None;
            return;
        }
        let Some(sheet) = self.project.sheets.get(sheet_idx).cloned() else {
            self.v0.lightbox_frame = None;
            return;
        };
        let fref_opt = match angle_idx % 5 {
            0 => sheet.views.face.as_ref(),
            1 => sheet.views.front.as_ref(),
            2 => sheet.views.left.as_ref(),
            3 => sheet.views.right.as_ref(),
            _ => sheet.views.back.as_ref(),
        };
        self.v0.lightbox_frame = fref_opt
            .and_then(|fref| load_bounded_image_thumbnail(&self.workspace_dir, fref, 960))
            .map(|frame| ((sheet_idx, angle_idx % 5), frame));
    }

    /// Visual-only fallback for the same verified active take: hold the nearest decoded
    /// proxy frame in `proxy_window.ring` (both playing and paused during same-take scrub/fetch)
    /// so the viewport never flashes loading/black/first-frame. Cleared immediately on take
    /// switch, tamper, or missing MP4.
    pub fn playback_hold_proxy_frame(&self) -> Option<&vcue_splice::RgbFrame> {
        let take = self.active_preview_take()?;
        if self.proxy_take_id.as_deref() != Some(take.id.as_str())
            || self.proxy_in_frame != take.in_frame
        {
            return None;
        }
        let win = self.proxy_window.as_ref()?;
        if win.video_path != resolve_workspace_path(&self.workspace_dir, &take.video.path) {
            return None;
        }
        win.ring
            .nearest_prior_clean(self.playhead_frame, 0)
            .or_else(|| {
                win.ring
                    .frame_indices()
                    .into_iter()
                    .min_by_key(|&idx| (idx.abs_diff(self.playhead_frame), idx))
                    .and_then(|idx| win.ring.get(idx).map(|f| (idx, f)))
            })
            .map(|(_, f)| f)
    }

    /// Clear any active dragged review range if `global_frame` falls outside `[rs, re]` (V17b A).
    pub(crate) fn clear_stale_review_range_for_global(&mut self, global_frame: u32) {
        let Some((rs, re)) = self.active_review_range() else {
            return;
        };
        if global_frame < rs || global_frame > re {
            self.review.review_range_start = None;
            self.review.review_range_end = None;
            if matches!(self.review.review_loop_mode, ReviewLoopMode::Range { .. }) {
                self.review.review_loop_mode = self.default_loop_mode_for_active_tab();
                if self.active_tab == WorkbenchTab::Main {
                    self.review.watch_loop_mode = self.review.review_loop_mode;
                }
            }
        }
    }

    /// Clear any active dragged review range if `shot_idx` does not overlap that range (V17 #3).
    pub(crate) fn clear_stale_review_range_for_shot(&mut self, shot_idx: usize) {
        let Some((rs, re)) = self.active_review_range() else {
            return;
        };
        let tl = self.chapter_timeline();
        let overlaps = tl
            .span(shot_idx)
            .map(|sp| rs < sp.global_end_excl && re >= sp.global_start)
            .unwrap_or(false);
        if !overlaps {
            self.review.review_range_start = None;
            self.review.review_range_end = None;
            if matches!(self.review.review_loop_mode, ReviewLoopMode::Range { .. }) {
                self.review.review_loop_mode = self.default_loop_mode_for_active_tab();
                if self.active_tab == WorkbenchTab::Main {
                    self.review.watch_loop_mode = self.review.review_loop_mode;
                }
            }
        }
    }

    /// Dispatch V0 Main Screen & V13 Character Sheet actions. Returns `true` if handled.
    pub(crate) fn apply_v0_action(&mut self, action: Action) -> bool {
        match action {
            Action::ScrollSheetList(delta) => {
                if self.v0.sheet_list_reveal_selected.replace(false)
                    && self.v0.sheet_list_visible_slots.get() > 0
                {
                    self.v0.sheet_list_scroll = self.v0.sheet_list_effective_scroll.get();
                }
                let cap = self.v0.sheet_list_max_scroll.get();
                let max_sc = if cap > 0 || self.project.sheets.len() <= 1 {
                    cap
                } else {
                    self.project.sheets.len().saturating_sub(1)
                };
                self.v0.sheet_list_scroll = (self.v0.sheet_list_scroll as isize + delta as isize)
                    .clamp(0, max_sc as isize) as usize;
                self.v0.sheet_list_effective_scroll.set(self.v0.sheet_list_scroll);
                true
            }
            Action::StepSheet(delta) => {
                self.navigate_sheet_by(delta as isize);
                true
            }
            Action::PageSheet(pages) => {
                let measured = self.v0.sheet_list_visible_slots.get();
                let page_step = if measured > 0 {
                    measured
                } else {
                    crate::tab_sync::DEFAULT_SHEET_VISIBLE_SLOTS
                };
                self.navigate_sheet_by((pages as isize).saturating_mul(page_step as isize));
                true
            }
            Action::OpenSheetLightbox(sheet_idx, angle_idx) => {
                if sheet_idx < self.project.sheets.len() {
                    let ang = angle_idx % 5;
                    self.v0.sheet_lightbox = Some((sheet_idx, ang));
                    self.load_lightbox_frame(sheet_idx, ang);
                }
                true
            }
            Action::CloseSheetLightbox => {
                self.v0.sheet_lightbox = None;
                self.v0.lightbox_frame = None;
                true
            }
            Action::ToggleV0ShotChars => {
                self.v0.show_shot_chars = !self.v0.show_shot_chars;
                if self.v0.show_shot_chars {
                    self.ensure_v0_shot_char_faces_loaded();
                }
                true
            }
            Action::JumpToScriptShot(shot_idx) => {
                self.v0.last_manual_scroll = Some(Instant::now());
                self.clear_stale_review_range_for_shot(shot_idx);
                let tl = self.chapter_timeline();
                if let Some(span) = tl.span(shot_idx) {
                    let target_g = span.global_start;
                    let shot_id = span.shot_id.clone();
                    let was_playing = self.playing;
                    self.clear_seam_loop();
                    self.review.review_frame_accum = 0.0;
                    self.seek_review_global(target_g, true);
                    self.v0.last_auto_shot_id = Some(shot_id.clone());
                    if was_playing && self.review.review_speed.is_realtime() && !self.audio_muted {
                        self.ensure_and_play_active_review_audio();
                    }
                    let loc = format!("{shot_id} (g{target_g})");
                    self.status_line = self.i18n.tf("video.review.jumped", &[("ref", &loc)]);
                }
                true
            }
            Action::ScrollV0Script(delta) => {
                let script_len = effective_chapter_script(&self.project).len();
                let max_sc = script_len.saturating_sub(1);
                self.v0.script_scroll = (self.v0.script_scroll as isize + delta as isize)
                    .clamp(0, max_sc as isize) as usize;
                self.v0.last_manual_scroll = Some(Instant::now());
                true
            }
            Action::SetReviewGlobalRange(a, b) => {
                let tl = self.chapter_timeline();
                if !tl.is_empty() {
                    let lo = tl.clamp_global(a.min(b));
                    let hi = tl.clamp_global(a.max(b));
                    self.playing = false;
                    self.audio_player.pause();
                    self.clear_seam_loop();
                    self.review.review_frame_accum = 0.0;
                    self.review.review_range_start = Some(lo);
                    self.review.review_range_end = Some(hi);
                    self.review.review_loop_mode = ReviewLoopMode::Range {
                        start_global: lo,
                        end_global: hi,
                    };
                    self.note_explicit_loop_mode_change();
                    self.seek_review_global(lo, false);
                    let ss = lo.to_string();
                    let es = hi.to_string();
                    self.status_line = self
                        .i18n
                        .tf("video.review.range_out_set", &[("s", &ss), ("e", &es)]);
                }
                true
            }
            Action::ToggleVoiceTrackMute => {
                self.v0.voice_muted = !self.v0.voice_muted;
                self.rebuild_live_audio_after_track_change();
                let trk = self.i18n.t("v0.track.voice");
                let st = if self.v0.voice_muted {
                    self.i18n.t("v0.track.muted")
                } else {
                    self.i18n.t("v0.track.on")
                };
                self.status_line = format!("{trk}: {st}");
                true
            }
            Action::ToggleMusicTrackMute => {
                self.v0.music_muted = !self.v0.music_muted;
                self.rebuild_live_audio_after_track_change();
                let trk = self.i18n.t("v0.track.music");
                let st = if self.v0.music_muted {
                    self.i18n.t("v0.track.muted")
                } else {
                    self.i18n.t("v0.track.on")
                };
                self.status_line = format!("{trk}: {st}");
                true
            }
            Action::AdjustVoiceTrackGainDb(delta) => {
                self.v0.voice_gain_db = self.v0.voice_gain_db.saturating_add(delta).clamp(-24, 12);
                self.rebuild_live_audio_after_track_change();
                let trk = self.i18n.t("v0.track.voice");
                let g = self.v0.voice_gain_db;
                self.status_line = if g > 0 {
                    format!("{trk}: +{g} dB")
                } else {
                    format!("{trk}: {g} dB")
                };
                true
            }
            Action::AdjustMusicTrackGainDb(delta) => {
                self.v0.music_gain_db = self.v0.music_gain_db.saturating_add(delta).clamp(-24, 12);
                self.rebuild_live_audio_after_track_change();
                let trk = self.i18n.t("v0.track.music");
                let g = self.v0.music_gain_db;
                self.status_line = if g > 0 {
                    format!("{trk}: +{g} dB")
                } else {
                    format!("{trk}: {g} dB")
                };
                true
            }
            Action::ToggleVideoExpand => {
                if self.supports_video_expand() {
                    let next = !self.v0.video_expanded;
                    self.v0.video_expanded = next;
                    if next {
                        // P3-1: Close hidden character lightbox so first Esc restores layout.
                        self.v0.sheet_lightbox = None;
                        self.v0.lightbox_frame = None;
                        // P2-2: Never leave an unpainted text input focused in expanded mode.
                        if let Some(target) = self.focused_text_input {
                            if !matches!(
                                target,
                                vcue_gui_primitives::controls::TextInputTarget::RemarkInput
                                    | vcue_gui_primitives::controls::TextInputTarget::LicoSessionInput
                            ) {
                                self.action_blur_text_input();
                            }
                        }
                    }
                    if !self.should_preserve_status_line() {
                        self.status_line = self
                            .i18n
                            .t(if next {
                                "status.video_expanded"
                            } else {
                                "status.video_restored"
                            })
                            .to_string();
                    }
                } else {
                    self.v0.video_expanded = false;
                }
                true
            }
            _ => false,
        }
    }

    /// True when the active tab has a video viewport that supports in-window `F` expansion.
    pub fn supports_video_expand(&self) -> bool {
        self.project_loaded
            && !self.missing_project
            && matches!(self.active_tab, WorkbenchTab::Main | WorkbenchTab::Video)
    }

    /// True when the video pane is currently expanded inside the existing window.
    pub fn is_video_expanded(&self) -> bool {
        self.v0.video_expanded && self.supports_video_expand()
    }

    /// Most recently painted video viewport rect `[x0, y0, x1, y1]` (aspect-preserving).
    pub fn last_video_viewport_rect(&self) -> Option<vcue_gui_primitives::controls::Rect> {
        self.v0.last_video_viewport_rect.get()
    }

    /// True when an error or quit confirmation in `status_line` must not be overwritten by
    /// routine expand/restore status messages.
    pub(crate) fn should_preserve_status_line(&self) -> bool {
        self.pending_quit_confirm
            || (self.disk_save_error().is_some() && !self.is_demo)
            || self.v0.last_audio_error.is_some()
            || self.status_line.starts_with("Audio error:")
    }

    /// Urgent alert text to render inside expanded video mode (only when an error or quit
    /// confirmation is active; returns `None` during normal healthy playback).
    pub fn expanded_urgent_notice(&self) -> Option<(&str, bool)> {
        if self.pending_quit_confirm {
            return Some((self.status_line.as_str(), true));
        }
        if let Some(ref err) = self.v0.last_audio_error {
            return Some((err.as_str(), true));
        }
        if self.status_line.starts_with("Audio error:") {
            return Some((self.status_line.as_str(), true));
        }
        None
    }

    /// Handle `Esc` while the video pane is expanded: closes only overlays actually visible
    /// in expanded mode first, then restores the normal layout WITHOUT stopping playback,
    /// moving the playhead, changing the selected shot, stopping BGM, or overwriting active
    /// error / quit-confirmation notices.
    pub(crate) fn handle_expanded_video_escape(&mut self) -> bool {
        if !self.is_video_expanded() {
            return false;
        }
        if self.remarks.show_lico_picker {
            self.remarks.show_lico_picker = false;
            if !self.should_preserve_status_line() {
                self.status_line = self.i18n.t("status.ready").to_string();
            }
        } else if self.remarks.show_drawer {
            self.remarks.show_drawer = false;
            if !self.should_preserve_status_line() {
                self.status_line = self.i18n.t("status.ready").to_string();
            }
        } else if self.file_picker.is_some() {
            self.file_picker = None;
            self.async_ui.startup_workers.ext_picker.cancel();
            if !self.should_preserve_status_line() {
                self.status_line = self.i18n.t("status.picker_closed").to_string();
            }
        } else if self.show_diagnostics {
            self.show_diagnostics = false;
            if !self.should_preserve_status_line() {
                self.status_line = "Diagnostics closed (press Q to quit)".to_string();
            }
        } else {
            self.v0.video_expanded = false;
            if !self.should_preserve_status_line() {
                self.status_line = self.i18n.t("status.video_restored").to_string();
            }
        }
        true
    }
}
