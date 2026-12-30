//! V7 Continuous Chapter Review Player ("이어 보기 화면") state, actions, exact integer
//! frame stepping, cross-shot lookahead prefetching, first-frame fallback cache,
//! clipboard reference copy/jump, and position persistence for `WorkbenchState`.

use crate::bg_worker::PREFETCH_CHUNK_FRAMES;
use crate::state::{SeamLoopMode, WorkbenchState};
use crate::workspace::{load_bounded_png_thumbnail, resolve_workspace_path};
use std::collections::BTreeMap;
use std::io::Write;
use std::process::{Command, Stdio};
use vcue_audio::AudioSinkBackend;
use vcue_core::{
    format_review_ref, parse_review_ref, ChapterTimeline, PlaybackSpeed, ReviewClock,
    ReviewLoopMode,
};
use vcue_gui_primitives::controls::Action;
use vcue_splice::{RgbFrame, PROXY_WIDTH};

/// Dedicated review-player state owned by [`WorkbenchState`].
#[derive(Clone, Debug, Default)]
pub struct ReviewPlayerState {
    pub review_loop_mode: ReviewLoopMode,
    pub review_speed: PlaybackSpeed,
    pub review_range_start: Option<u32>,
    pub review_range_end: Option<u32>,
    pub review_frame_accum: f64,
    pub review_jump_input: String,
    pub last_copied_ref: String,
    pub review_saved_positions: BTreeMap<String, u32>,
    pub strip_scroll: usize,
    pub version_scroll: usize,
    pub(crate) fallback_first_frame_shot_id: Option<String>,
    pub(crate) fallback_first_frame: Option<RgbFrame>,
    pub(crate) audio_wav_cache_key: BTreeMap<String, String>,
}

impl ReviewPlayerState {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn reset_for_workspace(&mut self) {
        self.review_loop_mode = ReviewLoopMode::Chapter;
        self.review_speed = PlaybackSpeed::X1;
        self.review_range_start = None;
        self.review_range_end = None;
        self.review_frame_accum = 0.0;
        self.review_jump_input.clear();
        self.last_copied_ref.clear();
        self.review_saved_positions.clear();
        self.strip_scroll = 0;
        self.version_scroll = 0;
        self.fallback_first_frame_shot_id = None;
        self.fallback_first_frame = None;
        self.audio_wav_cache_key.clear();
    }
}

/// Best-effort non-blocking clipboard copy on Linux desktop sessions (`wl-copy` / `xclip` / `xsel`).
/// Skips spawning external clipboard tools in headless/test sessions to guarantee zero hangs.
fn try_copy_to_system_clipboard(text: &str) -> bool {
    if cfg!(test) {
        return false;
    }
    let has_wayland = std::env::var_os("WAYLAND_DISPLAY").is_some_and(|v| !v.is_empty());
    let has_x11 = std::env::var_os("DISPLAY").is_some_and(|v| !v.is_empty());
    if !has_wayland && !has_x11 {
        return false;
    }

    let candidates: Vec<(&str, &[&str])> = if has_wayland {
        vec![
            ("wl-copy", &[]),
            ("xclip", &["-selection", "clipboard"]),
            ("xsel", &["--clipboard", "--input"]),
        ]
    } else {
        vec![
            ("xclip", &["-selection", "clipboard"]),
            ("xsel", &["--clipboard", "--input"]),
            ("wl-copy", &[]),
        ]
    };

    for (bin, args) in candidates {
        let Ok(mut child) = Command::new(bin)
            .args(args)
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
        else {
            continue;
        };
        if let Some(mut stdin) = child.stdin.take() {
            let _ = stdin.write_all(text.as_bytes());
        }
        // Do not block on xclip daemon; detach cleanly.
        return true;
    }
    false
}

impl WorkbenchState {
    /// Build the unified 0-based chapter timeline for the loaded project in O(N).
    pub fn chapter_timeline(&self) -> ChapterTimeline {
        ChapterTimeline::from_project(&self.project)
    }

    /// Current 0-based global frame index across the entire chapter.
    pub fn current_global_frame(&self) -> u32 {
        self.chapter_timeline()
            .global_of(self.selected_shot, self.playhead_frame)
    }

    /// Seek `sync_clock` using the coordinate system expected by `tick_playback`:
    /// shot-local frames during seam loops, or global chapter frames in continuous review mode.
    pub(crate) fn seek_sync_clock_for_local_frame(&mut self, local_frame: u32) {
        if self.seam_loop == SeamLoopMode::None {
            let g = self
                .chapter_timeline()
                .global_of(self.selected_shot, local_frame);
            self.sync_clock.seek_frame(g as u64);
        } else {
            self.sync_clock.seek_frame(local_frame as u64);
        }
    }

    /// Active inclusive 0-based global range `(lo, hi)` when range bounds are set.
    pub fn active_review_range(&self) -> Option<(u32, u32)> {
        match self.review.review_loop_mode {
            ReviewLoopMode::Range {
                start_global,
                end_global,
            } => Some((start_global.min(end_global), start_global.max(end_global))),
            _ => match (
                self.review.review_range_start,
                self.review.review_range_end,
            ) {
                (Some(s), Some(e)) => Some((s.min(e), s.max(e))),
                _ => None,
            },
        }
    }

    /// Current first-frame PNG fallback image when the active shot has no playable video take.
    pub fn current_review_fallback_first_frame(&self) -> Option<&RgbFrame> {
        let shot = self.current_shot()?;
        if self.review.fallback_first_frame_shot_id.as_deref() == Some(shot.id.as_str()) {
            if let Some(ref frame) = self.review.fallback_first_frame {
                return Some(frame);
            }
        }
        let cand = shot
            .approved_first_frame()
            .or_else(|| shot.selected_first_frame())
            .or_else(|| shot.first_frames.first())?;
        self.first_frame_cache.get(&cand.id)
    }

    /// Ensure the active review frame is decoded into `proxy_window` if the active shot has a
    /// valid take MP4 on disk (polls completed prefetch first, then sync-decodes on cache miss).
    pub fn ensure_review_frame_decoded(&mut self) -> Option<&RgbFrame> {
        self.poll_background_tasks();
        if self.current_proxy_frame().is_some() {
            return self.current_proxy_frame();
        }
        self.ensure_proxy_frame_sync(self.playhead_frame);
        self.current_proxy_frame()
    }

    pub(crate) fn record_review_position(&mut self) {
        if let Some(sid) = self.current_shot().map(|s| s.id.clone()) {
            self.review
                .review_saved_positions
                .insert(sid, self.playhead_frame);
        }
    }

    pub(crate) fn refresh_review_fallback_first_frame(&mut self) {
        let Some(shot) = self.current_shot().cloned() else {
            self.review.fallback_first_frame_shot_id = None;
            self.review.fallback_first_frame = None;
            return;
        };
        let has_playable_video = self.active_preview_take().is_some_and(|t| {
            !self.is_demo && resolve_workspace_path(&self.workspace_dir, &t.video.path).is_file()
        });
        if has_playable_video {
            self.review.fallback_first_frame_shot_id = None;
            self.review.fallback_first_frame = None;
            return;
        }
        if self.review.fallback_first_frame_shot_id.as_deref() == Some(shot.id.as_str())
            && self.review.fallback_first_frame.is_some()
        {
            return;
        }
        let cand = shot
            .approved_first_frame()
            .or_else(|| shot.selected_first_frame())
            .or_else(|| shot.first_frames.first())
            .cloned();
        let Some(cand) = cand else {
            self.review.fallback_first_frame_shot_id = Some(shot.id);
            self.review.fallback_first_frame = None;
            return;
        };
        let loaded = if !self.is_demo {
            load_bounded_png_thumbnail(&self.workspace_dir, &cand.image, PROXY_WIDTH)
        } else {
            None
        };
        self.review.fallback_first_frame_shot_id = Some(shot.id);
        self.review.fallback_first_frame = loaded;
    }

    /// Dispatch V7 review player actions. Returns `true` if handled.
    pub(crate) fn apply_review_action(&mut self, action: Action) -> bool {
        match action {
            Action::ScrubGlobalFrame(global_frame) => {
                self.playing = false;
                self.audio_player.pause();
                self.clear_seam_loop();
                self.clear_stale_review_range_for_global(global_frame);
                self.review.review_frame_accum = 0.0;
                self.seek_review_global(global_frame, false);
                let g = self.current_global_frame().to_string();
                self.status_line = self.i18n.tf("status.scrub_global_fmt", &[("frame", &g)]);
                true
            }
            Action::SetReviewLoopMode(code) => {
                self.action_set_review_loop_mode(code);
                true
            }
            Action::SetReviewSpeed(code) => {
                self.action_set_review_speed(code);
                true
            }
            Action::SetReviewRangeIn => {
                self.action_set_review_range_in();
                true
            }
            Action::SetReviewRangeOut => {
                self.action_set_review_range_out();
                true
            }
            Action::ClearReviewRange => {
                self.action_clear_review_range();
                true
            }
            Action::ApplyReviewJump => {
                self.action_apply_review_jump();
                true
            }
            Action::CopyReviewRef => {
                self.action_copy_review_ref();
                true
            }
            Action::ScrollReviewStrip(delta) => {
                let max_sc = self.project.chapter.shot_ids.len().saturating_sub(1);
                self.review.strip_scroll = (self.review.strip_scroll as isize + delta as isize)
                    .clamp(0, max_sc as isize) as usize;
                true
            }
            Action::SelectTake(take_id) => {
                self.action_select_shot_version(&take_id);
                true
            }
            Action::PreviewShotTake(take_id) => {
                self.action_preview_shot_take(&take_id);
                true
            }
            Action::ScrollShotVersions(delta) => {
                self.action_scroll_shot_versions(delta);
                true
            }
            _ => false,
        }
    }

    pub(crate) fn action_step_review_frame(&mut self, delta: i32) {
        self.playing = false;
        self.audio_player.pause();
        self.reset_seam_loop_progress();
        self.audio_loop_rev_baseline = self.audio_player.loop_revolutions();
        self.review.review_frame_accum = 0.0;

        if self.seam_loop != SeamLoopMode::None {
            let max_f = self.current_shot_frames().saturating_sub(1);
            let next = (self.playhead_frame as i64 + delta as i64).clamp(0, max_f as i64) as u32;
            self.playhead_frame = next;
            self.history.playhead_frame = next;
            self.sync_clock.seek_frame(next as u64);
            self.audio_player.seek_frame(next);
            self.ensure_proxy_frame_sync(next);
            self.record_review_position();
            self.persist_watch_position_async();
            self.status_line = format!("Step frame: #{next}");
            return;
        }

        let tl = self.chapter_timeline();
        if tl.is_empty() {
            return;
        }
        let cur_g = tl.global_of(self.selected_shot, self.playhead_frame);
        let (lo, hi) = self.review.review_loop_mode.bounds(&tl, self.selected_shot);
        let next_g = (cur_g as i64 + delta as i64).clamp(lo as i64, hi as i64) as u32;
        self.seek_review_global(next_g, true);
        if let Some((_, local, span)) = tl.locate_global(next_g) {
            self.status_line = format!(
                "Step: {} {}f/{} (global {})",
                span.shot_id, local, span.duration_frames, next_g
            );
        }
    }

    /// Seek to a 0-based global frame across the chapter.
    /// Switches shots cleanly when crossing shot boundaries and preserves review loop state.
    pub fn seek_review_global(&mut self, global_frame: u32, sync_decode: bool) {
        let tl = self.chapter_timeline();
        let Some((shot_idx, local_frame, _)) = tl.locate_global_clamped(global_frame) else {
            return;
        };
        if shot_idx != self.selected_shot {
            self.switch_review_shot_inner(shot_idx, local_frame, sync_decode, true, false);
        } else {
            let clamped_g = tl.clamp_global(global_frame);
            self.playhead_frame = local_frame;
            self.history.playhead_frame = local_frame;
            self.sync_clock.seek_frame(clamped_g as u64);
            let audio_target = if self.v0.chapter_audio_loaded {
                clamped_g
            } else {
                local_frame
            };
            self.audio_player.seek_frame(audio_target);
            if sync_decode {
                self.ensure_proxy_frame_sync(local_frame);
            } else {
                self.request_proxy_frame_async(local_frame);
            }
            self.refresh_review_fallback_first_frame();
            self.refresh_v0_blocking_fallback();
        }
        self.record_review_position();
        self.persist_watch_position_async();
    }

    fn switch_review_shot_inner(
        &mut self,
        next_shot_idx: usize,
        local_frame: u32,
        sync_decode: bool,
        refresh_audio_and_ui: bool,
        wrapped_backward: bool,
    ) {
        self.proxy_cache.clear();
        self.save_current_proxy_to_cache();
        self.selected_shot = next_shot_idx;
        let Some(shot) = self.current_shot().cloned() else {
            self.compare_take_id = None;
            self.playhead_frame = 0;
            return;
        };
        let dur = shot.duration_frames.max(1);
        let clamped_local = local_frame.min(dur.saturating_sub(1));
        self.playhead_frame = clamped_local;
        self.history.selected_shot_id = Some(shot.id.clone());
        self.history.playhead_frame = clamped_local;
        let g = self.chapter_timeline().global_of(next_shot_idx, clamped_local);
        self.sync_clock.seek_frame(g as u64);

        self.compare_take_id = shot.selected_take_id.clone().or_else(|| {
            self.project
                .takes
                .iter()
                .find(|t| t.shot_id == shot.id)
                .map(|t| t.id.clone())
        });

        let restored = self.try_restore_cached_proxy_for_active(clamped_local);
        let has_exact = restored
            && self
                .proxy_window
                .as_ref()
                .is_some_and(|w| w.ring.get(clamped_local).is_some());
        if !has_exact {
            if sync_decode {
                self.ensure_proxy_frame_sync(clamped_local);
            } else {
                self.request_proxy_frame_async(clamped_local);
            }
        }

        self.refresh_review_fallback_first_frame();
        self.refresh_v0_blocking_fallback();
        self.sync_v0_script_autoscroll();

        if refresh_audio_and_ui {
            self.sync_repair_bounds_for_current_shot();
            self.refresh_selected_shot_first_frames();
            if self.wants_continuous_chapter_audio() {
                let chapter_fresh = self.v0.chapter_audio_loaded
                    && self.audio_player.has_loaded_audio()
                    && self.bgm_ui.chapter_mix_input_key.as_deref()
                        == self.current_chapter_mix_input_key().as_deref();
                if chapter_fresh {
                    self.audio_player.seek_frame(g);
                } else {
                    self.audio_player.clear_source();
                    self.v0.chapter_audio_loaded = false;
                    self.async_ui.audio_player_dirty = true;
                }
            } else {
                self.refresh_shot_audio_player();
            }
        } else {
            self.sync_review_audio_for_shot_transition_v33(
                &shot.id,
                clamped_local,
                wrapped_backward,
            );
        }
    }

    fn sync_repair_bounds_for_current_shot(&mut self) {
        let Some(shot) = self.current_shot().cloned() else {
            return;
        };
        let dur = shot.duration_frames.max(1);
        if let Some(rep) = self.active_repair_for_shot().cloned() {
            self.history.active_repair_id = Some(rep.id.clone());
            self.defect_start = rep.defect[0].min(dur.saturating_sub(1));
            self.defect_end = rep.defect[1].clamp(self.defect_start + 1, dur);
            self.before_anchor_frame = rep.before_frame.min(self.defect_start);
            self.before_anchor_picked = true;
            self.repair_instruction = rep.instruction.clone();
            match rep.after {
                vcue_model::RepairAfter::KeepAfter { frame: af } => {
                    self.keep_after = true;
                    self.after_anchor_frame = af.clamp(self.defect_end, dur);
                    self.after_anchor_picked = true;
                }
                vcue_model::RepairAfter::RegenerateToCut { ref keyframe } => {
                    self.keep_after = false;
                    self.after_anchor_frame = dur;
                    self.after_anchor_picked = false;
                    self.selected_keyframe_path = Some(self.workspace_dir.join(&keyframe.path));
                }
            }
        } else {
            let d0 = (dur / 3).min(dur.saturating_sub(2));
            let d1 = ((dur * 2) / 3).max(d0 + 1).min(dur);
            self.defect_start = d0;
            self.defect_end = d1;
            self.before_anchor_frame = d0.saturating_sub(6);
            self.after_anchor_frame = (d1 + 6).min(dur);
            self.before_anchor_picked = false;
            self.after_anchor_picked = false;
            self.keep_after = true;
        }
    }

    /// Non-blocking continuous chapter review playback tick (called from `tick_playback`
    /// whenever `self.seam_loop == SeamLoopMode::None`).
    pub(crate) fn tick_continuous_review(&mut self, delta_ms: f64, bg_changed: bool) -> bool {
        let tl = self.chapter_timeline();
        if tl.is_empty() {
            return bg_changed;
        }
        self.sync_watch_chapter_audio_if_mutated();

        let cur_global = tl.global_of(self.selected_shot, self.playhead_frame);
        let bounds = self.review.review_loop_mode.bounds(&tl, self.selected_shot);
        let fps = self.project.chapter.fps.max(1);

        if !self.review.review_speed.is_realtime() && self.audio_player.state().is_playing {
            self.audio_player.pause();
        }

        let audio_master = self.review.review_speed.is_realtime()
            && self.audio_player.has_loaded_audio()
            && !self.audio_muted
            && self.audio_player.state().is_playing
            && self.audio_player.state().backend != AudioSinkBackend::NullHeadless;

        let stop_at_chapter_end = matches!(self.review.review_loop_mode, ReviewLoopMode::Chapter);
        let (next_global, reached_chapter_end) = if audio_master {
            if let Some(af) = self.audio_player.audio_clock_frame() {
                let candidate = if self.v0.chapter_audio_loaded {
                    af
                } else {
                    let shot_start = tl.span(self.selected_shot).map(|s| s.global_start).unwrap_or(0);
                    shot_start.saturating_add(af)
                };
                if candidate > bounds.1 {
                    if stop_at_chapter_end {
                        self.sync_clock.seek_frame(bounds.1 as u64);
                        (bounds.1, true)
                    } else {
                        self.sync_clock.seek_frame(bounds.0 as u64);
                        (bounds.0, false)
                    }
                } else {
                    let clamped = candidate.max(bounds.0);
                    self.sync_clock.seek_frame(clamped as u64);
                    (clamped, false)
                }
            } else {
                self.step_v0_realtime_sync_inner(delta_ms, bounds, !stop_at_chapter_end)
            }
        } else if self.review.review_speed.is_realtime() {
            self.step_v0_realtime_sync_inner(delta_ms, bounds, !stop_at_chapter_end)
        } else {
            let mut clk = ReviewClock {
                speed: self.review.review_speed,
                accum_sec: self.review.review_frame_accum,
            };
            let n = clk.step_dt(delta_ms / 1000.0, fps, cur_global, bounds);
            self.review.review_frame_accum = clk.accum_sec;
            if stop_at_chapter_end && cur_global >= bounds.1 && n < cur_global {
                self.sync_clock.seek_frame(bounds.1 as u64);
                (bounds.1, true)
            } else {
                self.sync_clock.seek_frame(n as u64);
                (n, false)
            }
        };

        let frame_changed = next_global != cur_global;
        if frame_changed {
            let wrapped_backward = next_global < cur_global;
            if let Some((next_shot_idx, next_local, _)) = tl.locate_global_clamped(next_global) {
                if next_shot_idx != self.selected_shot {
                    let saved_sync = self.sync_clock;
                    self.switch_review_shot_inner(
                        next_shot_idx,
                        next_local,
                        false,
                        false,
                        wrapped_backward,
                    );
                    if self.review.review_speed.is_realtime() && !audio_master {
                        self.sync_clock = saved_sync;
                    }
                } else {
                    let prev_local = self.playhead_frame;
                    self.playhead_frame = next_local;
                    self.history.playhead_frame = next_local;
                    if next_local < prev_local
                        && self.review.review_speed.is_realtime()
                        && !self.audio_muted
                        && self.audio_player.has_loaded_audio()
                    {
                        let target = if self.v0.chapter_audio_loaded {
                            next_global
                        } else {
                            next_local
                        };
                        self.audio_player.seek_frame(target);
                    }
                }
                self.record_review_position();
            }
        }

        if reached_chapter_end {
            self.playing = false;
            self.audio_player.pause();
            self.review.review_frame_accum = 0.0;
            self.persist_watch_position_async();
            self.status_line = self.i18n.t("status.paused").to_string();
            return true;
        }

        self.maybe_request_review_prefetch(&tl, next_global);
        frame_changed || bg_changed
    }

    /// Prefetch current shot's next chunk, and when nearing a shot boundary in continuous
    /// chapter/range mode, enqueue lookahead prefetch for the next shot's first chunk!
    pub(crate) fn maybe_request_review_prefetch(&mut self, tl: &ChapterTimeline, cur_global: u32) {
        self.maybe_request_proxy_prefetch(self.playhead_frame);
        if self.proxy_prefetcher.is_busy() {
            return;
        }
        let Some((_, local, span)) = tl.locate_global_clamped(cur_global) else {
            return;
        };
        let remaining_in_shot = span.duration_frames.saturating_sub(local);
        if remaining_in_shot > PREFETCH_CHUNK_FRAMES {
            return;
        }
        let (lo, hi) = self.review.review_loop_mode.bounds(tl, self.selected_shot);
        let next_boundary_global = if span.global_end_excl <= hi {
            span.global_end_excl
        } else {
            lo
        };
        let Some((next_shot_idx, next_local, next_span)) =
            tl.locate_global_clamped(next_boundary_global)
        else {
            return;
        };
        if next_shot_idx == self.selected_shot {
            return;
        }
        let Some(ref next_tid) = next_span.selected_take_id else {
            return;
        };
        let Some(next_take) = self.project.take(next_tid).cloned() else {
            return;
        };
        let video_path = resolve_workspace_path(&self.workspace_dir, &next_take.video.path);
        if !video_path.is_file() {
            return;
        }
        let already_cached = self.proxy_cache.iter().any(|(id, inf, win)| {
            id == &next_take.id
                && *inf == next_take.in_frame
                && win.video_path == video_path
                && win.ring.get(next_local).is_some()
        });
        if already_cached {
            return;
        }
        let total = next_take
            .frame_count
            .max(next_span.duration_frames)
            .max(1);
        let chunk_start = (next_local / PREFETCH_CHUNK_FRAMES) * PREFETCH_CHUNK_FRAMES;
        let count = total
            .saturating_sub(chunk_start)
            .min(PREFETCH_CHUNK_FRAMES)
            .max(1);
        let verify_req = self.lookup_take_hash_cache(&next_take, &video_path).and_then(|(m, l, c)| {
            (c.is_none() && !self.is_demo).then(|| (m, l, next_take.video.sha256.clone()))
        });
        self.proxy_prefetcher.request(&next_take.id, &video_path, verify_req, total, next_take.in_frame, chunk_start, count);
    }

    fn action_set_review_loop_mode(&mut self, code: u8) {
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

    fn action_set_review_speed(&mut self, code: u8) {
        let speed = PlaybackSpeed::from_code(code);
        self.review.review_speed = speed;
        self.review.review_frame_accum = 0.0;
        if !speed.is_realtime() {
            self.audio_player.pause();
        } else if self.playing && !self.audio_muted {
            self.ensure_and_play_active_review_audio();
        }
        self.status_line = self
            .i18n
            .tf("video.review.speed_set", &[("speed", speed.label())]);
    }

    fn action_set_review_range_in(&mut self) {
        let g = self.current_global_frame();
        self.review.review_range_start = Some(g);
        if let Some(end) = self.review.review_range_end {
            let (lo, hi) = (g.min(end), g.max(end));
            self.review.review_range_start = Some(lo);
            self.review.review_range_end = Some(hi);
            self.review.review_loop_mode = ReviewLoopMode::Range {
                start_global: lo,
                end_global: hi,
            };
        }
        let gs = g.to_string();
        self.status_line = self
            .i18n
            .tf("video.review.range_in_set", &[("g", &gs)]);
    }

    fn action_set_review_range_out(&mut self) {
        let g = self.current_global_frame();
        let start = self.review.review_range_start.unwrap_or(0);
        let (lo, hi) = (start.min(g), start.max(g));
        self.review.review_range_start = Some(lo);
        self.review.review_range_end = Some(hi);
        self.review.review_loop_mode = ReviewLoopMode::Range {
            start_global: lo,
            end_global: hi,
        };
        self.clear_seam_loop();
        let ss = lo.to_string();
        let es = hi.to_string();
        self.status_line = self
            .i18n
            .tf("video.review.range_out_set", &[("s", &ss), ("e", &es)]);
    }

    fn action_clear_review_range(&mut self) {
        self.review.review_range_start = None;
        self.review.review_range_end = None;
        if matches!(self.review.review_loop_mode, ReviewLoopMode::Range { .. }) {
            self.review.review_loop_mode = ReviewLoopMode::Chapter;
        }
        self.status_line = self.i18n.t("video.review.range_cleared").to_string();
    }

    pub(crate) fn action_apply_review_jump(&mut self) {
        let raw = self.review.review_jump_input.trim().to_string();
        if raw.is_empty() {
            return;
        }
        let tl = self.chapter_timeline();
        let Some(parsed) = parse_review_ref(&raw, &tl) else {
            self.status_line = self
                .i18n
                .tf("video.review.jump_invalid", &[("input", &raw)]);
            return;
        };
        self.playing = false;
        self.audio_player.pause();
        self.clear_seam_loop();
        self.review.review_frame_accum = 0.0;
        if let Some((s, e)) = parsed.range {
            self.review.review_range_start = Some(s);
            self.review.review_range_end = Some(e);
            self.review.review_loop_mode = ReviewLoopMode::Range {
                start_global: s,
                end_global: e,
            };
        }
        self.seek_review_global(parsed.global_frame, true);
        let formatted = format_review_ref(&tl, parsed.global_frame, parsed.range);
        self.status_line = self
            .i18n
            .tf("video.review.jumped", &[("ref", &formatted)]);
    }

    fn action_copy_review_ref(&mut self) {
        let tl = self.chapter_timeline();
        let cur_g = self.current_global_frame();
        let range = self.active_review_range();
        let formatted = format_review_ref(&tl, cur_g, range);
        self.review.last_copied_ref = formatted.clone();
        let _ = try_copy_to_system_clipboard(&formatted);
        self.status_line = self
            .i18n
            .tf("video.review.copied", &[("ref", &formatted)]);
    }
}
