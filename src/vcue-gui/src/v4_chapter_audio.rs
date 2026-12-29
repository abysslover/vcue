//! Watch-tab continuous chapter audio playback (`ReviewLoopMode::Chapter` / `Range`)
//! reusing the content-addressed atomic full-chapter mix WAV (`chapter_bgm_preview_mix_<key12>.wav`)
//! off the UI thread for heavy chapters, with seamless cross-shot continuity and clean handoff
//! to single-shot previews (`shot_<id>_mix.wav`) when switching modes or tabs.

use crate::async_media::{write_chapter_mix_atomic, ChapterMixRequest};
use crate::state::{SeamLoopMode, WorkbenchState, WorkbenchTab};
use crate::workspace::resolve_workspace_path;
use std::collections::BTreeMap;
use std::fmt::Write as _;
use std::path::{Path, PathBuf};
use std::sync::atomic::AtomicBool;
use std::sync::Arc;
use vcue_audio::sync::{BgmMixSpan, BgmMuteWindow, VoiceMixSpan};
use vcue_audio::AudioSinkBackend;
use vcue_core::{
    compute_bgm_duck_and_dip_windows, ReviewLoopMode, DEFAULT_CHAPTER_BGM_DUCK_DB,
    DEFAULT_CHAPTER_BGM_GAIN_DB,
};
use vcue_model::ProjectV4;

/// Shift chapter-timeline God-speech / dip `BgmMuteWindow`s into shot-local milliseconds
/// `[0, shot_dur_ms]`, preserving fade-out/fade-in ramps cleanly across shot boundaries.
pub(crate) fn shift_mute_windows_to_shot(
    windows: &[BgmMuteWindow],
    shot_start_ms: u64,
    shot_end_ms: u64,
) -> Vec<BgmMuteWindow> {
    let mut out = Vec::new();
    for w in windows {
        if w.end_ms <= shot_start_ms
            || w.start_ms.saturating_sub(w.fade_out_ms as u64) >= shot_end_ms
        {
            continue;
        }
        let (local_start_ms, fade_out_ms) = if w.start_ms < shot_start_ms {
            (0, 0)
        } else {
            (w.start_ms - shot_start_ms, w.fade_out_ms)
        };
        let local_end_ms = w.end_ms.saturating_sub(shot_start_ms);
        if local_end_ms <= local_start_ms {
            continue;
        }
        out.push(BgmMuteWindow {
            start_ms: local_start_ms,
            end_ms: local_end_ms,
            fade_out_ms,
            fade_in_ms: w.fade_in_ms,
            target_gain_db: w.target_gain_db,
            quiet_lift_max_db: w.quiet_lift_max_db,
        });
    }
    out
}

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

/// Remove orphaned `.chapter_bgm_preview_mix_*.wav.tmp.<pid>.<seq>` temp files left behind by
/// dead/killed processes without ever touching temp files belonging to live processes.
pub(crate) fn cleanup_dead_pid_chapter_mix_temps(dir: &std::path::Path) {
    let Ok(entries) = std::fs::read_dir(dir) else {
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
            let _ = std::fs::remove_file(&path);
        }
    }
}

fn is_process_alive(pid: u32) -> bool {
    #[cfg(target_os = "linux")]
    {
        let proc_dir = std::path::PathBuf::from(format!("/proc/{pid}"));
        if !proc_dir.exists() {
            return false;
        }
        if let Ok(stat) = std::fs::read_to_string(proc_dir.join("stat")) {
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

fn collect_shot_audio_mix_inputs(
    workspace_dir: &Path,
    project: &ProjectV4,
    shot_id: &str,
    voice_gain: f32,
    bgm_gain: f32,
) -> Option<(f64, Vec<VoiceMixSpan>, Vec<BgmMixSpan>, f32, f32)> {
    let shot = project.shot(shot_id)?;
    let fps_u32 = project.chapter.fps.max(1);
    let fps = fps_u32 as f64;
    let shot_dur_sec = (shot.duration_frames.max(1) as f64) / fps;

    let mut voice_spans = Vec::new();
    for lref in &shot.lines {
        if let Some(line) = project.line(&lref.line_id).filter(|l| !l.subtitle_only) {
            if let Some(ref audio) = line.audio {
                let p = resolve_workspace_path(workspace_dir, &audio.path);
                if p.is_file() {
                    voice_spans.push(VoiceMixSpan {
                        audio_path: p,
                        start_sec: (lref.offset_frames as f64) / fps,
                    });
                }
            }
        }
    }

    let mut bgm_spans = Vec::new();
    let all_spans = project.computed_shot_spans();
    if let Some(span) = all_spans.iter().find(|s| s.shot_id == shot_id) {
        let exported_spans: Vec<(String, u32, u32)> = all_spans
            .iter()
            .map(|s| (s.shot_id.clone(), s.start_frame, s.end_frame))
            .collect();
        let chapter_mutes = compute_bgm_duck_and_dip_windows(
            Some(workspace_dir),
            project,
            &exported_spans,
            fps_u32,
        );
        let shot_start_ms = ((span.start_frame as f64) * 1000.0 / fps).round() as u64;
        let shot_end_ms = ((span.end_frame as f64) * 1000.0 / fps).round() as u64;
        let shot_mutes = shift_mute_windows_to_shot(&chapter_mutes, shot_start_ms, shot_end_ms);

        if !project.chapter.bgm_regions.is_empty() {
            for region in &project.chapter.bgm_regions {
                let Some((rs, re)) = project.resolve_bgm_region_frames(region) else {
                    continue;
                };
                let ov_s = rs.max(span.start_frame);
                let ov_e = re.min(span.end_frame);
                if ov_e <= ov_s {
                    continue;
                }
                let trimmed_head_ms =
                    ((ov_s.saturating_sub(rs) as f64) * 1000.0 / fps).round() as u64;
                let source_in_ms = region.source_in_ms.saturating_add(trimmed_head_ms);
                if region
                    .source_out_ms
                    .is_some_and(|out_ms| out_ms <= source_in_ms)
                {
                    continue;
                }
                let p = resolve_workspace_path(workspace_dir, &region.audio.path);
                if p.is_file() {
                    bgm_spans.push(BgmMixSpan {
                        audio_path: p,
                        start_sec: ((ov_s - span.start_frame) as f64) / fps,
                        end_sec: ((ov_e - span.start_frame) as f64) / fps,
                        source_in_ms,
                        source_out_ms: region.source_out_ms,
                        gain_db: region.gain_db,
                        duck_db: region.duck_db,
                        fade_in_ms: if ov_s == rs { region.fade_in_ms } else { 0 },
                        fade_out_ms: if ov_e == re { region.fade_out_ms } else { 0 },
                        loop_audio: false,
                        mute_windows: shot_mutes.clone(),
                    });
                }
            }
        } else if let Some(cand) = project.chapter.selected_bgm_candidate() {
            let p = resolve_workspace_path(workspace_dir, &cand.audio.path);
            if p.is_file() {
                let selected_duck_db = project
                    .chapter
                    .bgm_mix
                    .as_ref()
                    .map(|c| c.under_talk_db)
                    .unwrap_or(DEFAULT_CHAPTER_BGM_DUCK_DB);
                let total_frames = project.total_frames();
                bgm_spans.push(BgmMixSpan {
                    audio_path: p,
                    start_sec: 0.0,
                    end_sec: shot_dur_sec,
                    source_in_ms: shot_start_ms,
                    source_out_ms: None,
                    gain_db: DEFAULT_CHAPTER_BGM_GAIN_DB,
                    duck_db: selected_duck_db,
                    fade_in_ms: if span.start_frame == 0 { 250 } else { 0 },
                    fade_out_ms: if span.end_frame >= total_frames { 500 } else { 0 },
                    loop_audio: true,
                    mute_windows: shot_mutes,
                });
            }
        }
    }

    if voice_spans.is_empty() && bgm_spans.is_empty() {
        return None;
    }
    Some((shot_dur_sec, voice_spans, bgm_spans, voice_gain, bgm_gain))
}

pub(crate) fn current_shot_audio_mix_input_key(
    workspace_dir: &Path,
    project: &ProjectV4,
    shot_id: &str,
    voice_gain: f32,
    bgm_gain: f32,
) -> Option<String> {
    let (dur, voices, bgms, vg, bg) =
        collect_shot_audio_mix_inputs(workspace_dir, project, shot_id, voice_gain, bgm_gain)?;
    Some(compute_audio_mix_input_key(dur, &voices, &bgms, vg, bg))
}

/// Build or reuse a content-keyed disk-streamable WAV for a single shot applying explicit
/// per-track gains, BGM `source_in_ms` head-trim offsets, shot-local God-speech ducking/dip
/// windows, and true region start/end fades only.
pub(crate) fn prepare_shot_audio_preview_wav_cached(
    workspace_dir: &Path,
    project: &ProjectV4,
    shot_id: &str,
    voice_gain: f32,
    bgm_gain: f32,
    cache_keys: &mut BTreeMap<String, String>,
) -> Option<PathBuf> {
    let (shot_dur_sec, voice_spans, bgm_spans, vg, bg) =
        collect_shot_audio_mix_inputs(workspace_dir, project, shot_id, voice_gain, bgm_gain)?;
    let key = compute_audio_mix_input_key(shot_dur_sec, &voice_spans, &bgm_spans, vg, bg);
    let mix_path = workspace_dir
        .join("work")
        .join("preview_audio")
        .join(format!("shot_{shot_id}_mix.wav"));
    if cache_keys.get(shot_id).map(String::as_str) == Some(key.as_str()) && mix_path.is_file() {
        return Some(mix_path);
    }
    let wrote = write_chapter_mix_atomic(
        shot_dur_sec.max(0.2),
        &voice_spans,
        &bgm_spans,
        vg,
        bg,
        &mix_path,
        None,
    )
    .ok()?;
    if wrote {
        cache_keys.insert(shot_id.to_string(), key);
        Some(mix_path)
    } else {
        None
    }
}

impl WorkbenchState {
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
        let expected_shot = self.current_shot().map(|s| format!("shot_{}_mix.wav", s.id));
        let loaded_matches_shot = expected_shot.as_deref().is_some_and(|fname| {
            self.audio_player
                .loaded_wav_path()
                .and_then(|p| p.file_name())
                .and_then(|n| n.to_str())
                == Some(fname)
        });
        let need_reload = self.v0.chapter_audio_loaded
            || self.async_ui.audio_player_dirty
            || !self.audio_player.has_loaded_audio()
            || !loaded_matches_shot
            || self.is_current_shot_audio_cache_stale();
        if need_reload {
            self.refresh_shot_audio_player();
        }
        if self.audio_player.has_loaded_audio() {
            self.audio_player.set_muted(self.audio_muted);
            let _ = self.audio_player.play_from_frame(self.playhead_frame);
        }
    }

    /// Start or resume full-chapter continuous audio for Watch mode at `start_global`, reusing
    /// the cached content-addressed chapter mix WAV immediately on hit and building heavy
    /// chapters (`> 30s` or `> 8` spans) asynchronously via `ChapterMixWorker` without stalling
    /// the UI thread.
    pub(crate) fn start_watch_chapter_audio(&mut self, start_global: u32) {
        if self.is_demo || !self.project_loaded {
            return;
        }
        self.bgm_preview_playing = false;
        self.bgm_ui.is_chapter_mix = false;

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
        let cache_hit = self.bgm_ui.chapter_mix_input_key.as_deref() == Some(input_key.as_str())
            && self
                .bgm_ui
                .chapter_mix_path
                .as_ref()
                .is_some_and(|p| *p == mix_path && p.is_file());

        if cache_hit {
            self.async_ui.chapter_mix_worker.cancel();
            Self::cleanup_stale_chapter_mix_files(&mix_path);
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
            return;
        }

        let heavy_mix = mix_total_sec > 30.0 || (voice_spans.len() + bgm_spans.len()) > 8;
        if heavy_mix {
            // Mix off the UI thread so visual playback continues immediately without freezing.
            self.audio_player.pause();
            self.v0.chapter_audio_loaded = false;
            self.async_ui.audio_player_dirty = true;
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
            self.bgm_ui.chapter_mix_input_key = Some(input_key);
            self.bgm_ui.chapter_mix_track_key = Some(track_key);
            self.bgm_ui.chapter_mix_path = Some(mix_path.clone());
            Self::cleanup_stale_chapter_mix_files(&mix_path);
            if self.audio_player.load_wav(&mix_path).is_ok() {
                self.v0.chapter_audio_loaded = true;
                self.async_ui.audio_player_dirty = false;
                self.audio_player.set_muted(self.audio_muted);
                let _ = self.audio_player.play_from_frame(start_global);
            }
        }
    }

    /// Lightweight shot-transition audio handoff during continuous review playback.
    /// In Watch continuous mode (`ReviewLoopMode::Chapter`/`Range`), keeps the full chapter mix
    /// streaming without stopping or restarting across forward shot boundaries.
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
            let cur_g = self.current_global_frame();
            if self.v0.chapter_audio_loaded && self.audio_player.has_loaded_audio() {
                if wrapped_backward {
                    self.audio_player.seek_frame(cur_g);
                }
                return;
            }
            if self.async_ui.chapter_mix_worker.is_busy() {
                return;
            }
            self.start_watch_chapter_audio(cur_g);
            return;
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

    /// Returns `true` when the currently selected shot's cached `shot_<id>_mix.wav` key no
    /// longer matches live project audio/BGM/God-speech/track inputs.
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
        self.review.audio_wav_cache_key.get(shot_id).map(String::as_str) != live_key.as_deref()
    }
}
