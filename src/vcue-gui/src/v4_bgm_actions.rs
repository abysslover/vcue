//! V-BGM3 Native GUI actions: interactive BGM candidate player (`SelectMainBgmCandidate`,
//! `TogglePlayBgmCandidate`, `SeekBgmCandidate`) and colored `bgm_regions` chapter strip
//! click-to-play (`PlayChapterAudioAt`) mixing voices + BGM regions + God-speech mute windows.

use crate::async_media::{write_chapter_mix_atomic, ChapterMixRequest};
use crate::state::WorkbenchState;
use crate::v4_chapter_audio::{
    cleanup_dead_pid_chapter_mix_temps, compute_audio_mix_input_key,
    is_valid_cached_chapter_mix_wav,
};
use crate::v4_shot_audio_mix::{
    prepare_shot_audio_preview_wav_cached, purge_stale_shot_mix_files,
};
use crate::workspace::resolve_workspace_path;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::AtomicBool;
use std::sync::Arc;
use vcue_audio::sync::{BgmMixSpan, VoiceMixSpan};
use vcue_audio::wav::read_wav_header;
use vcue_audio::ChapterAudioPlayer;
use vcue_core::{
    compute_bgm_duck_and_dip_windows, resolve_bgm_regions_to_mix_spans,
    select_chapter_bgm_candidate, DEFAULT_CHAPTER_BGM_DUCK_DB, DEFAULT_CHAPTER_BGM_GAIN_DB,
};
use vcue_gui_primitives::controls::Action;

/// Format seconds cleanly as `mm:ss`.
pub fn format_mm_ss(sec: f64) -> String {
    let clamped = if sec.is_finite() && sec > 0.0 {
        sec.floor() as u64
    } else {
        0
    };
    let mins = clamped / 60;
    let rem = clamped % 60;
    format!("{mins:02}:{rem:02}")
}

impl WorkbenchState {
    pub fn use_null_audio_backend(&mut self) {
        self.audio_player.stop();
        self.audio_player = ChapterAudioPlayer::new_null(self.project.chapter.fps.max(1));
        self.audio_player.set_muted(self.audio_muted);
        self.bgm_preview_playing = false;
        self.refresh_shot_audio_player();
    }

    pub(crate) fn v0_track_linear_gains(&self) -> (f32, f32) {
        let voice_gain = if self.v0.voice_muted {
            0.0
        } else {
            10_f32.powf(self.v0.voice_gain_db as f32 / 20.0)
        };
        let bgm_gain = if self.v0.music_muted {
            0.0
        } else {
            10_f32.powf(self.v0.music_gain_db as f32 / 20.0)
        };
        (voice_gain, bgm_gain)
    }

    pub(crate) fn v0_track_mix_key(&self) -> (bool, i32, bool, i32) {
        (
            self.v0.voice_muted,
            self.v0.voice_gain_db,
            self.v0.music_muted,
            self.v0.music_gain_db,
        )
    }

    pub(crate) fn refresh_shot_audio_player(&mut self) {
        self.audio_player.clear_source();
        self.bgm_preview_playing = false;
        self.v0.chapter_audio_loaded = false;
        self.async_ui.audio_player_dirty = false;
        if self.is_demo || !self.project_loaded {
            return;
        }
        let Some(shot_id) = self.current_shot().map(|s| s.id.clone()) else {
            return;
        };
        let (vg, bg) = self.v0_track_linear_gains();
        if let Some(wav_path) = prepare_shot_audio_preview_wav_cached(
            &self.workspace_dir,
            &self.project,
            &shot_id,
            vg,
            bg,
            &mut self.review.audio_wav_cache_key,
        ) {
            let _ = self.audio_player.load_wav(&wav_path);
            self.audio_player.set_muted(self.audio_muted);
            self.audio_player.seek_frame(self.playhead_frame);
        }
    }

    pub(crate) fn reset_bgm_and_remarks_for_workspace(&mut self) {
        self.bgm_preview_candidate_id = None;
        self.bgm_preview_pos_sec = 0.0;
        self.bgm_preview_dur_sec = 0.0;
        self.bgm_preview_playing = false;
        self.bgm_ui = Default::default();
        self.remarks.reset_for_workspace();
        self.init_remarks_on_open();
    }

    /// Dispatch V-BGM3 actions. Returns `true` if handled.
    pub(crate) fn apply_bgm_action(&mut self, action: Action) -> bool {
        match action {
            Action::SelectMainBgmCandidate(idx) => {
                self.action_select_main_bgm_candidate(idx);
                true
            }
            Action::TogglePlayBgmCandidate(idx) => {
                self.action_toggle_play_bgm_candidate(idx);
                true
            }
            Action::SeekBgmCandidate(idx, ratio) => {
                self.action_seek_bgm_candidate(idx, ratio);
                true
            }
            Action::PlayChapterAudioAt(ratio) => {
                self.action_play_chapter_audio_at(ratio);
                true
            }
            Action::ScrollBgmCandidates(delta) => {
                let max_sc = self.project.chapter.bgm_candidates.len().saturating_sub(1);
                self.bgm_ui.candidate_scroll =
                    (self.bgm_ui.candidate_scroll as isize + delta as isize)
                        .clamp(0, max_sc as isize) as usize;
                true
            }
            _ => false,
        }
    }

    /// Advance BGM preview playhead smoothly without blocking.
    pub(crate) fn tick_bgm_preview(&mut self, delta_ms: f64) -> bool {
        if !self.bgm_preview_playing {
            return false;
        }
        if self.bgm_ui.is_chapter_mix && self.async_ui.chapter_mix_worker.is_busy() {
            return false;
        }
        let st = self.audio_player.state();
        if self.audio_player.has_loaded_audio() && st.is_playing {
            if let Some(ms) = self.audio_player.audio_clock_ms() {
                let next_sec = (ms / 1000.0).clamp(0.0, self.bgm_preview_dur_sec.max(0.1));
                let changed = (next_sec - self.bgm_preview_pos_sec).abs() > 0.01;
                self.bgm_preview_pos_sec = next_sec;
                if self.bgm_preview_dur_sec > 0.0 && next_sec >= self.bgm_preview_dur_sec - 0.02 {
                    self.bgm_preview_playing = false;
                }
                return changed || !self.bgm_preview_playing;
            }
        }
        if delta_ms > 0.0 {
            let next = self.bgm_preview_pos_sec + delta_ms / 1000.0;
            if self.bgm_preview_dur_sec > 0.0 && next >= self.bgm_preview_dur_sec {
                self.bgm_preview_pos_sec = self.bgm_preview_dur_sec;
                self.bgm_preview_playing = false;
            } else {
                self.bgm_preview_pos_sec = next;
            }
            return true;
        }
        false
    }

    fn probe_candidate_duration_sec(&self, idx: usize) -> f64 {
        let Some(cand) = self.project.chapter.bgm_candidates.get(idx) else {
            return 1.0;
        };
        if !self.is_demo {
            let abs = resolve_workspace_path(&self.workspace_dir, &cand.audio.path);
            if let Ok(hdr) = read_wav_header(&abs) {
                let d = hdr.duration_sec();
                if d.is_finite() && d > 0.05 {
                    return d;
                }
            }
        }
        (cand.duration_sec.max(1)) as f64
    }

    fn action_select_main_bgm_candidate(&mut self, idx: usize) {
        let Some(cand) = self.project.chapter.bgm_candidates.get(idx).cloned() else {
            return;
        };
        let res = {
            let WorkbenchState {
                ref mut project,
                ref mut history,
                ..
            } = *self;
            select_chapter_bgm_candidate(project, history, &cand.id)
        };
        match res {
            Ok(()) => {
                self.note_non_text_mutation();
                self.bgm_ui.chapter_mix_input_key = None;
                self.dirty = true;
                let _ = self.persist_workspace();
                self.refresh_change_impact_async();
                self.status_line = self
                    .i18n
                    .tf("audio.bgm_main_selected", &[("label", &cand.label)]);
            }
            Err(e) => self.status_line = format!("Failed to select BGM candidate: {e}"),
        }
    }

    fn action_toggle_play_bgm_candidate(&mut self, idx: usize) {
        let Some(cand) = self.project.chapter.bgm_candidates.get(idx).cloned() else {
            return;
        };
        let same_active = self.bgm_preview_playing
            && !self.bgm_ui.is_chapter_mix
            && self.bgm_preview_candidate_id.as_deref() == Some(cand.id.as_str());

        if same_active {
            if let Some(ms) = self.audio_player.audio_clock_ms() {
                self.bgm_preview_pos_sec = (ms / 1000.0).clamp(0.0, self.bgm_preview_dur_sec);
            }
            self.audio_player.pause();
            self.bgm_preview_playing = false;
            let pos = format_mm_ss(self.bgm_preview_pos_sec);
            self.status_line = self
                .i18n
                .tf("audio.bgm_paused_cand", &[("label", &cand.label), ("pos", &pos)]);
            return;
        }

        self.playing = false;
        self.clear_seam_loop();
        self.async_ui.chapter_mix_worker.cancel();

        let dur_sec = self.probe_candidate_duration_sec(idx);
        let resume_same = !self.bgm_ui.is_chapter_mix
            && self.bgm_preview_candidate_id.as_deref() == Some(cand.id.as_str())
            && self.bgm_preview_pos_sec > 0.0
            && self.bgm_preview_pos_sec < (dur_sec - 0.15).max(0.0);
        let start_sec = if resume_same {
            self.bgm_preview_pos_sec
        } else {
            0.0
        };

        let fps = self.project.chapter.fps.max(1) as f64;
        let start_frame = (start_sec * fps).round().max(0.0) as u32;

        if !self.is_demo {
            let abs = resolve_workspace_path(&self.workspace_dir, &cand.audio.path);
            if abs.is_file() {
                if self.audio_player.load_wav(&abs).is_ok() {
                    self.async_ui.audio_player_dirty = true;
                    self.v0.chapter_audio_loaded = false;
                    self.audio_player.set_muted(self.audio_muted);
                    let _ = self.audio_player.play_from_frame(start_frame);
                }
            }
        }

        self.bgm_preview_candidate_id = Some(cand.id.clone());
        self.bgm_preview_dur_sec = dur_sec;
        self.bgm_preview_pos_sec = start_sec.clamp(0.0, dur_sec);
        self.bgm_preview_playing = true;
        self.bgm_ui.is_chapter_mix = false;
        self.bgm_ui.preview_label = cand.label.clone();

        let pos = format_mm_ss(self.bgm_preview_pos_sec);
        let dur = format_mm_ss(dur_sec);
        self.status_line = self.i18n.tf(
            "audio.bgm_playing_cand",
            &[("label", &cand.label), ("pos", &pos), ("dur", &dur)],
        );
    }

    fn action_seek_bgm_candidate(&mut self, idx: usize, ratio: f32) {
        let Some(cand) = self.project.chapter.bgm_candidates.get(idx).cloned() else {
            return;
        };
        let frac = if ratio.is_finite() {
            ratio.clamp(0.0, 1.0)
        } else {
            0.0
        };
        let dur_sec = self.probe_candidate_duration_sec(idx);
        let target_sec = (frac as f64) * dur_sec;
        let fps = self.project.chapter.fps.max(1) as f64;
        let target_frame = (target_sec * fps).round().max(0.0) as u32;

        let was_same = !self.bgm_ui.is_chapter_mix
            && self.bgm_preview_candidate_id.as_deref() == Some(cand.id.as_str());
        let should_play = self.bgm_preview_playing && was_same;

        self.playing = false;
        self.clear_seam_loop();
        self.async_ui.chapter_mix_worker.cancel();

        if !self.is_demo {
            let abs = resolve_workspace_path(&self.workspace_dir, &cand.audio.path);
            if abs.is_file() {
                if !was_same || !self.audio_player.has_loaded_audio() {
                    if self.audio_player.load_wav(&abs).is_ok() {
                        self.async_ui.audio_player_dirty = true;
                        self.v0.chapter_audio_loaded = false;
                        self.audio_player.set_muted(self.audio_muted);
                    }
                }
                if should_play {
                    if self.audio_player.state().is_playing {
                        self.audio_player.seek_frame(target_frame);
                    } else {
                        let _ = self.audio_player.play_from_frame(target_frame);
                    }
                } else {
                    self.audio_player.pause();
                    self.audio_player.seek_frame(target_frame);
                }
            }
        }

        self.bgm_preview_candidate_id = Some(cand.id.clone());
        self.bgm_preview_dur_sec = dur_sec;
        self.bgm_preview_pos_sec = target_sec.clamp(0.0, dur_sec);
        self.bgm_preview_playing = should_play;
        self.bgm_ui.is_chapter_mix = false;
        self.bgm_ui.preview_label = cand.label.clone();

        let pos = format_mm_ss(self.bgm_preview_pos_sec);
        let dur = format_mm_ss(dur_sec);
        self.status_line = format!("Seek BGM {}: {pos} / {dur}", cand.label);
    }

    pub(crate) fn chapter_mix_wav_path_for_key(&self, input_key: &str) -> PathBuf {
        let prefix = &input_key[..input_key.len().min(12)];
        self.workspace_dir
            .join("work")
            .join("preview_audio")
            .join(format!("chapter_bgm_preview_mix_{prefix}.wav"))
    }

    pub(crate) fn cleanup_stale_chapter_mix_files(keep_path: &Path, valid_chap_key: Option<&str>) {
        let Some(parent) = keep_path.parent() else {
            return;
        };
        let Ok(entries) = fs::read_dir(parent) else {
            return;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            if path == keep_path {
                continue;
            }
            let Some(name) = path.file_name().and_then(|s| s.to_str()) else {
                continue;
            };
            if name.starts_with("chapter_bgm_preview_mix") && name.ends_with(".wav") {
                let _ = fs::remove_file(&path);
            }
        }
        cleanup_dead_pid_chapter_mix_temps(parent);
        purge_stale_shot_mix_files(parent, valid_chap_key);
    }

    pub(crate) fn collect_chapter_audio_mix_inputs(
        &self,
    ) -> Option<(f64, Vec<VoiceMixSpan>, Vec<BgmMixSpan>, f32, f32)> {
        if self.is_demo || !self.project_loaded {
            return None;
        }
        let spans = self.project.computed_shot_spans();
        if spans.is_empty() {
            return None;
        }
        let fps = self.project.chapter.fps.max(1);
        let fps_f = fps as f64;
        let total_frames = self.project.total_frames().max(1);
        let total_sec = (total_frames as f64) / fps_f;

        let exported_spans: Vec<(String, u32, u32)> = spans
            .iter()
            .map(|s| (s.shot_id.clone(), s.start_frame, s.end_frame))
            .collect();

        let mut voice_spans = Vec::new();
        for span in &spans {
            if let Some(shot) = self.project.shot(&span.shot_id) {
                for lref in &shot.lines {
                    if let Some(line) = self.project.line(&lref.line_id).filter(|l| !l.subtitle_only)
                    {
                        if let Some(ref audio) = line.audio {
                            let abs = resolve_workspace_path(&self.workspace_dir, &audio.path);
                            if abs.is_file() {
                                let abs_frame = span.start_frame.saturating_add(lref.offset_frames);
                                voice_spans.push(VoiceMixSpan {
                                    audio_path: abs,
                                    start_sec: (abs_frame as f64) / fps_f,
                                });
                            }
                        }
                    }
                }
            }
        }

        let god_mutes = compute_bgm_duck_and_dip_windows(
            Some(&self.workspace_dir),
            &self.project,
            &exported_spans,
            fps,
        );
        let mut bgm_spans: Vec<BgmMixSpan> = if !self.project.chapter.bgm_regions.is_empty() {
            resolve_bgm_regions_to_mix_spans(
                &self.workspace_dir,
                &self.project,
                &exported_spans,
                fps,
                &god_mutes,
            )
            .unwrap_or_default()
            .into_iter()
            .filter(|s| s.audio_path.is_file())
            .collect()
        } else {
            Vec::new()
        };

        if bgm_spans.is_empty() {
            if let Some(cand) = self.project.chapter.selected_bgm_candidate() {
                let abs = resolve_workspace_path(&self.workspace_dir, &cand.audio.path);
                if abs.is_file() {
                    let selected_duck_db = self
                        .project
                        .chapter
                        .bgm_mix
                        .as_ref()
                        .map(|c| c.under_talk_db)
                        .unwrap_or(DEFAULT_CHAPTER_BGM_DUCK_DB);
                    bgm_spans.push(BgmMixSpan {
                        audio_path: abs,
                        start_sec: 0.0,
                        end_sec: total_sec,
                        source_in_ms: 0,
                        source_out_ms: None,
                        gain_db: DEFAULT_CHAPTER_BGM_GAIN_DB,
                        duck_db: selected_duck_db,
                        fade_in_ms: 250,
                        fade_out_ms: 500,
                        loop_audio: true,
                        mute_windows: god_mutes,
                    });
                }
            }
        }

        if voice_spans.is_empty() && bgm_spans.is_empty() {
            return None;
        }
        let (voice_gain, bgm_gain) = self.v0_track_linear_gains();
        Some((total_sec, voice_spans, bgm_spans, voice_gain, bgm_gain))
    }

    pub(crate) fn compute_chapter_mix_input_key(
        total_sec: f64,
        voice_spans: &[VoiceMixSpan],
        bgm_spans: &[BgmMixSpan],
        voice_gain: f32,
        bgm_gain: f32,
    ) -> String {
        compute_audio_mix_input_key(total_sec, voice_spans, bgm_spans, voice_gain, bgm_gain)
    }

    pub(crate) fn current_chapter_mix_input_key(&self) -> Option<String> {
        let (total_sec, voice_spans, bgm_spans, voice_gain, bgm_gain) =
            self.collect_chapter_audio_mix_inputs()?;
        Some(Self::compute_chapter_mix_input_key(
            total_sec,
            &voice_spans,
            &bgm_spans,
            voice_gain,
            bgm_gain,
        ))
    }

    pub(crate) fn handle_chapter_mix_done(&mut self, done: crate::async_media::ChapterMixDone) -> bool {
        let Some(mix_path) = done.mix_path else {
            return false;
        };
        if self.current_chapter_mix_input_key().as_deref() == Some(done.input_key.as_str()) {
            let done_key = done.input_key.clone();
            self.bgm_ui.chapter_mix_input_key = Some(done.input_key);
            self.bgm_ui.chapter_mix_track_key = Some(done.track_key);
            self.bgm_ui.chapter_mix_path = Some(mix_path.clone());
            if self.bgm_preview_playing && self.bgm_ui.is_chapter_mix {
                self.async_ui.audio_player_dirty = true;
                self.v0.chapter_audio_loaded = false;
                if self.audio_player.load_wav(&mix_path).is_ok() {
                    self.audio_player.set_muted(self.audio_muted);
                    let _ = self.audio_player.play_from_frame(done.target_frame);
                    let pos = format_mm_ss(self.bgm_preview_pos_sec);
                    self.status_line = self.i18n.tf(
                        "audio.bgm_playing_chapter",
                        &[("piece", &self.bgm_ui.preview_label), ("pos", &pos)],
                    );
                }
                Self::cleanup_stale_chapter_mix_files(&mix_path, Some(&done_key));
                return true;
            }
            if self.playing
                && self.wants_continuous_chapter_audio()
                && self.review.review_speed.is_realtime()
                && !self.audio_muted
            {
                if self.audio_player.load_wav(&mix_path).is_ok() {
                    self.v0.chapter_audio_loaded = true;
                    self.v0.chapter_audio_checked_gen = self.project_mutation_gen;
                    self.async_ui.audio_player_dirty = false;
                    self.audio_player.set_muted(self.audio_muted);
                    let _ = self.audio_player.play_from_frame(self.current_global_frame());
                    let fps_s = self.project.chapter.fps.max(1).to_string();
                    let spk = self.audio_output_status().to_string();
                    self.status_line = self.i18n.tf(
                        "status.playing_fmt",
                        &[
                            ("fps", &fps_s),
                            ("speed", self.review.review_speed.label()),
                            ("speaker", &spk),
                        ],
                    );
                }
                Self::cleanup_stale_chapter_mix_files(&mix_path, Some(&done_key));
                return true;
            }
            Self::cleanup_stale_chapter_mix_files(&mix_path, Some(&done_key));
            return false;
        }
        if self.bgm_ui.chapter_mix_path.as_deref() != Some(mix_path.as_path()) {
            let _ = fs::remove_file(&mix_path);
        }
        if self.bgm_preview_playing && self.bgm_ui.is_chapter_mix {
            let ratio = if self.bgm_preview_dur_sec > 0.0 {
                (self.bgm_preview_pos_sec / self.bgm_preview_dur_sec).clamp(0.0, 1.0) as f32
            } else {
                0.0
            };
            self.action_play_chapter_audio_at(ratio);
            return true;
        }
        if self.playing
            && self.wants_continuous_chapter_audio()
            && self.review.review_speed.is_realtime()
            && !self.audio_muted
        {
            self.start_watch_chapter_audio(self.current_global_frame());
            return true;
        }
        false
    }

    pub(crate) fn rebuild_live_audio_after_track_change(&mut self) {
        self.bgm_ui.chapter_mix_input_key = None;
        self.bgm_ui.chapter_mix_track_key = None;
        self.v0.chapter_audio_loaded = false;
        self.review.audio_wav_cache_key.clear();
        if !self.is_demo {
            let preview_dir = self.workspace_dir.join("work").join("preview_audio");
            purge_stale_shot_mix_files(&preview_dir, None);
        }
        if self.bgm_preview_playing && self.bgm_ui.is_chapter_mix {
            let ratio = if self.bgm_preview_dur_sec > 0.0 {
                (self.bgm_preview_pos_sec / self.bgm_preview_dur_sec).clamp(0.0, 1.0) as f32
            } else {
                0.0
            };
            self.action_play_chapter_audio_at(ratio);
        } else if self.playing && !self.is_demo {
            self.ensure_and_play_active_review_audio();
        }
    }

    pub(crate) fn action_play_chapter_audio_at(&mut self, ratio: f32) {
        let frac = if ratio.is_finite() {
            ratio.clamp(0.0, 1.0)
        } else {
            0.0
        };
        let fps = self.project.chapter.fps.max(1);
        let fps_f = fps as f64;
        let total_frames = self.project.total_frames().max(1);
        let total_sec = (total_frames as f64) / fps_f;
        let target_frame = ((frac * (total_frames.saturating_sub(1) as f32)).round() as u32)
            .min(total_frames.saturating_sub(1));
        let target_sec = (target_frame as f64) / fps_f;

        let mut active_id: Option<String> = None;
        let mut active_label = "Chapter Mix".to_string();
        for region in &self.project.chapter.bgm_regions {
            if let Some((sf, ef)) = self.project.resolve_bgm_region_frames(region) {
                if target_frame >= sf && target_frame <= ef {
                    let id_str = region
                        .candidate_id
                        .clone()
                        .unwrap_or_else(|| region.id.clone());
                    active_label = region
                        .candidate_id
                        .as_deref()
                        .and_then(|cid| self.project.chapter.bgm_candidate(cid))
                        .map(|c| format!("{} ({})", region.id, c.label))
                        .unwrap_or_else(|| region.id.clone());
                    active_id = Some(id_str);
                    break;
                }
            }
        }
        if active_id.is_none() {
            if let Some(sel) = self.project.chapter.selected_bgm_candidate() {
                active_id = Some(sel.id.clone());
                active_label = sel.label.clone();
            } else {
                active_id = Some("chapter_mix".to_string());
            }
        }

        self.playing = false;
        self.clear_seam_loop();

        let track_key = self.v0_track_mix_key();
        let mut mixing_async = false;
        if let Some((mix_total_sec, voice_spans, bgm_spans, voice_gain, bgm_gain)) =
            self.collect_chapter_audio_mix_inputs()
        {
            let input_key = Self::compute_chapter_mix_input_key(
                mix_total_sec,
                &voice_spans,
                &bgm_spans,
                voice_gain,
                bgm_gain,
            );
            let mix_path = self.chapter_mix_wav_path_for_key(&input_key);
            let in_mem_hit = self.bgm_ui.chapter_mix_input_key.as_deref() == Some(input_key.as_str())
                && self
                    .bgm_ui
                    .chapter_mix_path
                    .as_ref()
                    .is_some_and(|p| *p == mix_path && p.is_file());
            let on_disk_hit = !in_mem_hit && is_valid_cached_chapter_mix_wav(&mix_path, mix_total_sec);
            let cache_hit = in_mem_hit || on_disk_hit;
            self.async_ui.audio_player_dirty = true;
            self.v0.chapter_audio_loaded = false;
            if cache_hit {
                self.async_ui.chapter_mix_worker.cancel();
                if on_disk_hit {
                    self.bgm_ui.chapter_mix_input_key = Some(input_key.clone());
                    self.bgm_ui.chapter_mix_track_key = Some(track_key);
                    self.bgm_ui.chapter_mix_path = Some(mix_path.clone());
                }
                let already_loaded_mix = self.bgm_ui.is_chapter_mix
                    && self
                        .audio_player
                        .loaded_wav_path()
                        .is_some_and(|p| p == mix_path);
                if !already_loaded_mix {
                    if self.audio_player.load_wav(&mix_path).is_ok() {
                        self.audio_player.set_muted(self.audio_muted);
                        let _ = self.audio_player.play_from_frame(target_frame);
                    }
                } else if self.audio_player.state().is_playing {
                    self.audio_player.seek_frame(target_frame);
                } else {
                    let _ = self.audio_player.play_from_frame(target_frame);
                }
                Self::cleanup_stale_chapter_mix_files(&mix_path, Some(&input_key));
            } else {
                let heavy_mix = mix_total_sec > 30.0 || (voice_spans.len() + bgm_spans.len()) > 8;
                if heavy_mix {
                    self.audio_player.pause();
                    self.async_ui.chapter_mix_worker.request(ChapterMixRequest {
                        req_id: 0,
                        input_key,
                        track_key,
                        target_frame,
                        total_sec: mix_total_sec,
                        voice_spans,
                        bgm_spans,
                        voice_gain,
                        bgm_gain,
                        mix_path,
                        cancel: Arc::new(AtomicBool::new(false)),
                    });
                    mixing_async = true;
                } else {
                    self.async_ui.chapter_mix_worker.cancel();
                    if write_chapter_mix_atomic(
                        mix_total_sec,
                        &voice_spans,
                        &bgm_spans,
                        voice_gain,
                        bgm_gain,
                        &mix_path,
                        None,
                    )
                    .unwrap_or(false)
                    {
                        self.bgm_ui.chapter_mix_input_key = Some(input_key.clone());
                        self.bgm_ui.chapter_mix_track_key = Some(track_key);
                        self.bgm_ui.chapter_mix_path = Some(mix_path.clone());
                        if self.audio_player.load_wav(&mix_path).is_ok() {
                            self.audio_player.set_muted(self.audio_muted);
                            let _ = self.audio_player.play_from_frame(target_frame);
                        }
                        Self::cleanup_stale_chapter_mix_files(&mix_path, Some(&input_key));
                    }
                }
            }
        }

        self.bgm_preview_candidate_id = active_id;
        self.bgm_preview_pos_sec = target_sec.clamp(0.0, total_sec.max(0.1));
        self.bgm_preview_dur_sec = total_sec.max(0.1);
        self.bgm_preview_playing = true;
        self.bgm_ui.is_chapter_mix = true;
        self.bgm_ui.preview_label = active_label.clone();

        let pos = format_mm_ss(self.bgm_preview_pos_sec);
        self.status_line = if mixing_async {
            format!(
                "{} ({})",
                self.i18n
                    .tf("audio.bgm_playing_chapter", &[("piece", &active_label), ("pos", &pos)]),
                self.i18n.t("video.loading_preview")
            )
        } else {
            self.i18n.tf(
                "audio.bgm_playing_chapter",
                &[("piece", &active_label), ("pos", &pos)],
            )
        };
    }
}
