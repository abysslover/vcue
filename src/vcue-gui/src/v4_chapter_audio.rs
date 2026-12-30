//! Watch-tab continuous chapter audio playback (`ReviewLoopMode::Chapter` / `Range`)
//! reusing the content-addressed atomic full-chapter mix WAV (`chapter_bgm_preview_mix_<key12>.wav`)
//! off the UI thread for heavy chapters, with instant current-shot fallback while mixing,
//! disk-cache reuse across restarts, live edit re-sync during playback, and dead-PID temp cleanup.

use crate::async_media::{write_chapter_mix_atomic, ChapterMixRequest};
use crate::state::{SeamLoopMode, WorkbenchState, WorkbenchTab};
use crate::v4_shot_audio_mix::{
    current_shot_audio_mix_input_key, is_shot_audio_mix_on_disk_fresh,
    prepare_shot_audio_preview_wav_cached, purge_stale_shot_mix_files,
};
use std::fmt::Write as _;
use std::fs;
use std::path::Path;
#[cfg(target_os = "linux")]
use std::path::PathBuf;
use std::sync::atomic::AtomicBool;
use std::sync::Arc;
use vcue_audio::sync::{BgmMixSpan, VoiceMixSpan};
use vcue_audio::wav::read_wav_header;
use vcue_audio::AudioSinkBackend;
use vcue_core::ReviewLoopMode;

/// Content-addressed key covering duration, track gains, voice spans, BGM spans (including
/// source offsets, fades, gains, ducking, and God-speech/dip mute windows), and on-disk file
/// `(mtime, len)` signatures. Shared by chapter mix and per-shot `shot_*_mix.wav` caches.
pub(crate) fn compute_audio_mix_input_key(
    total_sec: f64,
    voice_spans: &[VoiceMixSpan],
    bgm_spans: &[BgmMixSpan],
    voice_gain: f32,
    bgm_gain: f32,
) -> String {
    let mut s = String::with_capacity(512);
    let _ = write!(
        s,
        "t={};vg={};bg={};",
        total_sec.to_bits(),
        voice_gain.to_bits(),
        bgm_gain.to_bits()
    );
    for v in voice_spans {
        let sig = crate::async_media_ops::file_mtime_and_len(&v.audio_path).unwrap_or((0, 0));
        let _ = write!(
            s,
            "V:{}:{}:{}:{};",
            v.audio_path.display(),
            v.start_sec.to_bits(),
            sig.0,
            sig.1
        );
    }
    for b in bgm_spans {
        let sig = crate::async_media_ops::file_mtime_and_len(&b.audio_path).unwrap_or((0, 0));
        let _ = write!(
            s,
            "B:{}:{}:{}:{}:{:?}:{}:{}:{}:{}:{}:{}:{};",
            b.audio_path.display(),
            b.start_sec.to_bits(),
            b.end_sec.to_bits(),
            b.source_in_ms,
            b.source_out_ms,
            b.gain_db.to_bits(),
            b.duck_db.to_bits(),
            b.fade_in_ms,
            b.fade_out_ms,
            b.loop_audio as u8,
            sig.0,
            sig.1
        );
        for m in &b.mute_windows {
            let _ = write!(s, "M:{m:?};");
        }
    }
    vcue_model::sha256_bytes(s.as_bytes())
}

/// Validate that an existing on-disk keyed chapter mix WAV is a real 48 kHz WAV matching
/// `total_sec` (allowing instant reuse across app restarts while rejecting corrupt/sentinel files).
pub(crate) fn is_valid_cached_chapter_mix_wav(path: &Path, total_sec: f64) -> bool {
    if !path.is_file() {
        return false;
    }
    let expected_frames = ((total_sec.max(0.2) * 48_000.0).round() as u64).max(1);
    read_wav_header(path)
        .is_ok_and(|h| h.sample_rate == 48_000 && h.total_frames.abs_diff(expected_frames) <= 2)
}

/// Remove orphaned `.chapter_bgm_preview_mix_*.wav.tmp.<pid>.<seq>` temp files left behind by
/// dead/killed processes without ever touching temp files belonging to live processes.
pub(crate) fn cleanup_dead_pid_chapter_mix_temps(dir: &Path) {
    let Ok(entries) = fs::read_dir(dir) else {
        return;
    };
    let my_pid = std::process::id();
    for entry in entries.flatten() {
        let path = entry.path();
        let Some(name) = path.file_name().and_then(|s| s.to_str()) else {
            continue;
        };
        if !name.starts_with(".chapter_bgm_preview_mix") {
            continue;
        }
        let Some((_, suffix)) = name.split_once(".wav.tmp.") else {
            continue;
        };
        let mut parts = suffix.split('.');
        let Some(pid_s) = parts.next() else { continue };
        let Some(seq_s) = parts.next() else { continue };
        if parts.next().is_some() {
            continue;
        }
        let (Ok(pid), Ok(_seq)) = (pid_s.parse::<u32>(), seq_s.parse::<u64>()) else {
            continue;
        };
        if pid == 0 || pid == my_pid {
            continue;
        }
        if !is_process_alive(pid) {
            let _ = fs::remove_file(&path);
        }
    }
}

pub(crate) fn is_process_alive(pid: u32) -> bool {
    #[cfg(target_os = "linux")]
    {
        let proc_dir = PathBuf::from(format!("/proc/{pid}"));
        if !proc_dir.exists() {
            return false;
        }
        if let Ok(stat) = fs::read_to_string(proc_dir.join("stat")) {
            if let Some(after_comm) = stat.rsplit_once(')').map(|(_, rest)| rest.trim_start()) {
                if after_comm.starts_with('Z') {
                    return false;
                }
            }
        }
        true
    }
    #[cfg(not(target_os = "linux"))]
    {
        let _ = pid;
        true
    }
}

impl WorkbenchState {
    /// Returns `true` while `ChapterMixWorker` is building a full-chapter audio mix off-thread.
    pub fn is_chapter_mix_busy(&self) -> bool {
        self.async_ui.chapter_mix_worker.is_busy()
    }

    /// Hold or release `ChapterMixWorker` right before building (deterministic async-off-UI tests).
    pub fn set_chapter_mix_test_hold(&self, hold: bool) {
        self.async_ui.chapter_mix_worker.set_test_hold(hold);
    }

    /// Thread ID of the background `ChapterMixWorker` if it has started at least one chapter mix.
    pub fn chapter_mix_worker_thread_id(&self) -> Option<std::thread::ThreadId> {
        self.async_ui.chapter_mix_worker.last_build_thread_id()
    }

    /// Wait up to `timeout` for `ChapterMixWorker` to pick up a job and return its worker `ThreadId`.
    pub fn wait_for_chapter_mix_worker_start(
        &self,
        timeout: std::time::Duration,
    ) -> Option<std::thread::ThreadId> {
        self.async_ui
            .chapter_mix_worker
            .wait_for_build_thread_id(timeout)
    }

    /// Returns `true` when Watch (`0. Watch`) is playing across the continuous chapter/range
    /// timeline and should stream the full chapter mix WAV instead of per-shot slices.
    pub(crate) fn wants_continuous_chapter_audio(&self) -> bool {
        self.active_tab == WorkbenchTab::Main
            && self.seam_loop == SeamLoopMode::None
            && matches!(
                self.review.review_loop_mode,
                ReviewLoopMode::Chapter | ReviewLoopMode::Range { .. }
            )
    }

    /// O(1) mutation check called on every Watch tick and shot boundary: if ANY edit
    /// (duration, shot order, deletion, voice line, BGM region, Undo, external save) altered
    /// `current_chapter_mix_input_key()` while playing, immediately switch to instant shot
    /// audio and rebuild the chapter mix off the UI thread.
    pub(crate) fn sync_watch_chapter_audio_if_mutated(&mut self) {
        if !self.playing
            || self.is_demo
            || !self.project_loaded
            || !self.wants_continuous_chapter_audio()
            || !self.review.review_speed.is_realtime()
            || self.audio_muted
        {
            return;
        }
        if self.v0.chapter_audio_checked_gen == self.project_mutation_gen {
            return;
        }
        self.v0.chapter_audio_checked_gen = self.project_mutation_gen;
        let live_key = self.current_chapter_mix_input_key();
        let active_key = self.bgm_ui.chapter_mix_input_key.as_deref();
        let need_restart = live_key.as_deref() != active_key
            || (!self.v0.chapter_audio_loaded
                && (self.async_ui.chapter_mix_worker.is_busy()
                    || !self.audio_player.state().is_playing));
        if need_restart {
            self.start_watch_chapter_audio(self.current_global_frame());
        }
    }

    /// Returns `true` when `audio_player` currently holds `shot_<current_shot>_mix.wav`.
    pub(crate) fn is_loaded_audio_matching_current_shot(&self) -> bool {
        let Some(expected_fname) = self.current_shot().map(|s| format!("shot_{}_mix.wav", s.id))
        else {
            return false;
        };
        self.audio_player
            .loaded_wav_path()
            .and_then(|p| p.file_name())
            .and_then(|n| n.to_str())
            == Some(expected_fname.as_str())
    }

    /// Guarantee `audio_player` holds an up-to-date `shot_<id>_mix.wav` for the active shot
    /// (verifying both in-memory and on-disk content-key freshness).
    pub(crate) fn ensure_current_shot_audio_loaded(&mut self) {
        let need_reload = self.v0.chapter_audio_loaded
            || self.async_ui.audio_player_dirty
            || !self.audio_player.has_loaded_audio()
            || !self.is_loaded_audio_matching_current_shot()
            || self.is_current_shot_audio_cache_stale();
        if need_reload {
            self.refresh_shot_audio_player();
        }
    }

    /// Invalidate in-memory and on-disk per-shot / chapter audio caches after an external or
    /// merged audio/timeline change (`shots[].lines`, offsets, WAVs, duration, BGM, speakers).
    pub(crate) fn invalidate_audio_caches_after_external_change(&mut self) {
        self.review.audio_wav_cache_key.clear();
        self.v0.waveform_cache_gen = None;
        self.bgm_ui.chapter_mix_input_key = None;
        self.v0.chapter_audio_loaded = false;
        self.async_ui.audio_player_dirty = true;
        if !self.is_demo {
            let preview_dir = self.workspace_dir.join("work").join("preview_audio");
            purge_stale_shot_mix_files(&preview_dir, None);
        }
    }

    /// Returns `true` if a 3-way external disk merge changed any audio mix input compared to
    /// `merge_base` (catching external `shots[].lines`, offsets, speakers, WAVs, or BGM edits).
    pub(crate) fn did_merged_project_change_audio(
        &self,
        merge_base: Option<&vcue_model::ProjectV4>,
    ) -> bool {
        let (vg, bg) = self.v0_track_linear_gains();
        let base_key = merge_base.and_then(|b| {
            crate::v4_shot_audio_mix::compute_project_chapter_mix_input_key(
                &self.workspace_dir,
                b,
                vg,
                bg,
            )
            .map(|(k, _)| k)
        });
        base_key != self.current_chapter_mix_input_key()
    }

    /// Play the currently loaded per-shot WAV (`shot_<id>_mix.wav`) respecting `review_loop_mode`:
    /// in `CurrentShot` mode, always loops `[0, dur)` natively (seeking immediately to `start_local`
    /// when starting mid-shot) so playback wraps seamlessly with zero EOF drain stall or sink respawn.
    pub(crate) fn play_loaded_shot_audio_for_loop_mode(&mut self, start_local: u32) {
        if !self.audio_player.has_loaded_audio() {
            return;
        }
        self.audio_player.set_muted(self.audio_muted);
        if matches!(self.review.review_loop_mode, ReviewLoopMode::CurrentShot) {
            let dur = self.current_shot_frames().max(1);
            if self.audio_player.play_loop_frames(0, dur).is_ok() {
                if start_local > 0 {
                    self.audio_player.seek_frame(start_local);
                }
                return;
            }
        }
        let _ = self.audio_player.play_from_frame(start_local);
    }

    /// Ensure the active review audio (full chapter mix in Watch continuous mode, or per-shot
    /// mix in single-shot/Video mode) is loaded and playing from the current frame whenever
    /// playback is active, real-time, and unmuted.
    pub(crate) fn ensure_and_play_active_review_audio(&mut self) {
        if !self.playing
            || self.is_demo
            || !self.project_loaded
            || !self.review.review_speed.is_realtime()
            || self.audio_muted
        {
            self.audio_player.pause();
            return;
        }
        if self.wants_continuous_chapter_audio() {
            let start_g = self.current_global_frame();
            self.start_watch_chapter_audio(start_g);
            return;
        }
        self.bgm_preview_playing = false;
        self.bgm_ui.is_chapter_mix = false;
        self.async_ui.chapter_mix_worker.cancel();
        self.ensure_current_shot_audio_loaded();
        self.play_loaded_shot_audio_for_loop_mode(self.playhead_frame);
    }

    /// Start or resume full-chapter continuous audio for Watch mode at `start_global`:
    /// - Reuses valid keyed chapter mix WAV on disk immediately across restarts (`0.0s`).
    /// - For heavy uncached chapters (`> 30s` or `> 8` spans), immediately plays the current
    ///   shot's `shot_<id>_mix.wav` while `ChapterMixWorker` mixes off the UI thread, then hands
    ///   over seamlessly to the full chapter mix at `current_global_frame()` when ready.
    pub(crate) fn start_watch_chapter_audio(&mut self, start_global: u32) {
        if self.is_demo || !self.project_loaded {
            return;
        }
        self.bgm_preview_playing = false;
        self.bgm_ui.is_chapter_mix = false;
        self.v0.chapter_audio_checked_gen = self.project_mutation_gen;

        let Some((mix_total_sec, voice_spans, bgm_spans, voice_gain, bgm_gain)) =
            self.collect_chapter_audio_mix_inputs()
        else {
            self.async_ui.chapter_mix_worker.cancel();
            self.audio_player.clear_source();
            self.v0.chapter_audio_loaded = false;
            self.async_ui.audio_player_dirty = false;
            return;
        };

        let track_key = self.v0_track_mix_key();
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

        if in_mem_hit || on_disk_hit {
            self.async_ui.chapter_mix_worker.cancel();
            if on_disk_hit {
                self.bgm_ui.chapter_mix_input_key = Some(input_key.clone());
                self.bgm_ui.chapter_mix_track_key = Some(track_key);
                self.bgm_ui.chapter_mix_path = Some(mix_path.clone());
            }
            let already_loaded = self.v0.chapter_audio_loaded
                && self
                    .audio_player
                    .loaded_wav_path()
                    .is_some_and(|p| p == mix_path);
            if !already_loaded {
                if self.audio_player.load_wav(&mix_path).is_ok() {
                    self.v0.chapter_audio_loaded = true;
                    self.async_ui.audio_player_dirty = false;
                    self.audio_player.set_muted(self.audio_muted);
                    let _ = self.audio_player.play_from_frame(start_global);
                }
            } else {
                self.async_ui.audio_player_dirty = false;
                self.audio_player.set_muted(self.audio_muted);
                let _ = self.audio_player.play_from_frame(start_global);
            }
            Self::cleanup_stale_chapter_mix_files(&mix_path, Some(&input_key));
            return;
        }

        let heavy_mix = mix_total_sec > 30.0 || (voice_spans.len() + bgm_spans.len()) > 8;
        if heavy_mix {
            self.async_ui.chapter_mix_worker.request(ChapterMixRequest {
                req_id: 0,
                input_key,
                track_key,
                target_frame: start_global,
                total_sec: mix_total_sec,
                voice_spans,
                bgm_spans,
                voice_gain,
                bgm_gain,
                mix_path,
                cancel: Arc::new(AtomicBool::new(false)),
            });
            // Play the current shot immediately while the full chapter mix builds off-thread so
            // the user never experiences 5–8 seconds of silence on first Play.
            self.refresh_shot_audio_player();
            if self.audio_player.has_loaded_audio() {
                self.audio_player.set_muted(self.audio_muted);
                let _ = self.audio_player.play_from_frame(self.playhead_frame);
            }
            self.status_line = self.i18n.t("audio.chapter_mixing_status").to_string();
            return;
        }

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
                self.v0.chapter_audio_loaded = true;
                self.async_ui.audio_player_dirty = false;
                self.audio_player.set_muted(self.audio_muted);
                let _ = self.audio_player.play_from_frame(start_global);
            }
            Self::cleanup_stale_chapter_mix_files(&mix_path, Some(&input_key));
        }
    }

    /// Lightweight shot-transition audio handoff during continuous review playback.
    /// In Watch continuous mode (`ReviewLoopMode::Chapter`/`Range`), keeps a fresh full chapter
    /// mix streaming without stopping or restarting across forward shot boundaries; if the
    /// full mix is still building off-thread, plays the entered shot's preview WAV seamlessly.
    pub(crate) fn sync_review_audio_for_shot_transition_v33(
        &mut self,
        shot_id: &str,
        start_local: u32,
        wrapped_backward: bool,
    ) {
        if !self.review.review_speed.is_realtime()
            || self.audio_muted
            || self.is_demo
            || !self.project_loaded
            || self.audio_player.state().backend == AudioSinkBackend::NullHeadless
        {
            self.audio_player.clear_source();
            self.v0.chapter_audio_loaded = false;
            self.async_ui.audio_player_dirty = true;
            return;
        }
        if self.wants_continuous_chapter_audio() {
            self.sync_watch_chapter_audio_if_mutated();
            let cur_g = self.current_global_frame();
            if self.v0.chapter_audio_loaded && self.audio_player.has_loaded_audio() {
                if wrapped_backward {
                    self.audio_player.seek_frame(cur_g);
                }
                return;
            }
            if !self.async_ui.chapter_mix_worker.is_busy() {
                self.start_watch_chapter_audio(cur_g);
                return;
            }
            // Full chapter mix is still building off-thread: fall through to instant per-shot WAV.
        }

        let (vg, bg) = self.v0_track_linear_gains();
        let wav_path = prepare_shot_audio_preview_wav_cached(
            &self.workspace_dir,
            &self.project,
            shot_id,
            vg,
            bg,
            &mut self.review.audio_wav_cache_key,
        );
        self.audio_player.clear_source();
        self.v0.chapter_audio_loaded = false;
        self.async_ui.audio_player_dirty = false;
        if let Some(p) = wav_path {
            if self.audio_player.load_wav(&p).is_ok() {
                self.audio_player.set_muted(self.audio_muted);
                let _ = self.audio_player.play_from_frame(start_local);
            }
        }
    }

    /// Returns `true` when the currently selected shot's cached `shot_<id>_mix.wav` key or
    /// on-disk sidecar/WAV no longer matches live project audio/BGM/God-speech/track inputs.
    pub(crate) fn is_current_shot_audio_cache_stale(&self) -> bool {
        let Some(shot_id) = self.current_shot().map(|s| s.id.as_str()) else {
            return false;
        };
        let (vg, bg) = self.v0_track_linear_gains();
        let live_key = current_shot_audio_mix_input_key(
            &self.workspace_dir,
            &self.project,
            shot_id,
            vg,
            bg,
        );
        if self.review.audio_wav_cache_key.get(shot_id).map(String::as_str) != live_key.as_deref() {
            return true;
        }
        !is_shot_audio_mix_on_disk_fresh(
            &self.workspace_dir,
            &self.project,
            shot_id,
            live_key.as_deref(),
        )
    }
}
