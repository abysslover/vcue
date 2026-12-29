//! Real-time streaming GUI audio playback engine for `vcue` (Layer 0, pure Rust `std`).
//!
//! Streams chapter mix WAV files from disk in bounded 4096-frame (~16 KiB) stereo 48 kHz
//! PCM16LE chunks so Core RSS stays tiny (<= 100 MiB) even for 10+ minute chapters.
//! Supports PipeWire (`pw-cat`), PulseAudio (`pacat`), ALSA (`aplay`), and zero-error
//! `NullHeadless` fallback with guaranteed thread join + child process reaping on `Drop`.

pub use crate::playback_stream::{
    audio_clock_position_from_samples, duration_to_samples, pipe_sink_clamped_samples,
    samples_to_duration,
};
use crate::playback_stream::{
    frame_to_sample, run_feeder_thread, PlaybackSource, SharedControl,
};
use crate::wav::read_wav_header;
use crate::{AudioError, AudioResult};
use serde::{Deserialize, Serialize};
use std::ffi::OsStr;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::Ordering;
use std::sync::Arc;
use std::thread::{self, JoinHandle};
use std::time::Instant;

/// Standard playback output sample rate (48 kHz).
pub const PLAYBACK_SAMPLE_RATE: u32 = 48_000;
/// Standard playback output channel count (stereo).
pub const PLAYBACK_CHANNELS: u16 = 2;
/// Streaming chunk size in stereo output frames (4096 frames * 4 bytes = 16 KiB RAM).
pub const STREAM_CHUNK_FRAMES: usize = 4096;

/// Audio output sink backend detected on the host.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AudioSinkBackend {
    NullHeadless,
    PwCat,
    Pacat,
    Aplay,
}

impl AudioSinkBackend {
    /// Human-readable Korean status badge label for GUI display.
    pub fn label_ko(self) -> &'static str {
        match self {
            AudioSinkBackend::PwCat => "스피커 연결 (pw-cat)",
            AudioSinkBackend::Pacat => "스피커 연결 (pacat)",
            AudioSinkBackend::Aplay => "스피커 연결 (aplay)",
            AudioSinkBackend::NullHeadless => "헤드리스 무음",
        }
    }

    /// Command executable and raw PCM16LE stereo 48 kHz playback arguments for this backend.
    pub fn command_spec(self, sample_rate: u32, channels: u16) -> Option<(&'static str, Vec<String>)> {
        match self {
            AudioSinkBackend::NullHeadless => None,
            AudioSinkBackend::PwCat => Some((
                "pw-cat",
                vec![
                    "--playback".to_string(),
                    "--rate".to_string(),
                    sample_rate.to_string(),
                    "--channels".to_string(),
                    channels.to_string(),
                    "--format".to_string(),
                    "s16".to_string(),
                    "-".to_string(),
                ],
            )),
            AudioSinkBackend::Pacat => Some((
                "pacat",
                vec![
                    "--playback".to_string(),
                    "--raw".to_string(),
                    format!("--rate={sample_rate}"),
                    format!("--channels={channels}"),
                    "--format=s16le".to_string(),
                    "--latency-msec=100".to_string(),
                ],
            )),
            AudioSinkBackend::Aplay => Some((
                "aplay",
                vec![
                    "-q".to_string(),
                    "-t".to_string(),
                    "raw".to_string(),
                    "-r".to_string(),
                    sample_rate.to_string(),
                    "-c".to_string(),
                    channels.to_string(),
                    "-f".to_string(),
                    "S16_LE".to_string(),
                ],
            )),
        }
    }
}

fn is_executable_file(path: &Path) -> bool {
    let Ok(meta) = fs::metadata(path) else {
        return false;
    };
    if !meta.is_file() {
        return false;
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        (meta.permissions().mode() & 0o111) != 0
    }
    #[cfg(not(unix))]
    {
        true
    }
}

fn binary_on_path(bin_name: &str, path_var: Option<&OsStr>) -> bool {
    let Some(paths) = path_var else {
        return false;
    };
    for dir in std::env::split_paths(paths) {
        if is_executable_file(&dir.join(bin_name)) {
            return true;
        }
    }
    false
}

fn is_headless_environment() -> bool {
    if let Ok(v) = std::env::var("VCUE_HEADLESS") {
        let lower = v.trim().to_ascii_lowercase();
        if matches!(lower.as_str(), "1" | "true" | "yes" | "on") {
            return true;
        }
    }
    let has_display = std::env::var_os("DISPLAY")
        .map(|v| !v.is_empty())
        .unwrap_or(false)
        || std::env::var_os("WAYLAND_DISPLAY")
            .map(|v| !v.is_empty())
            .unwrap_or(false);
    let has_audio_env = std::env::var_os("PULSE_SERVER")
        .map(|v| !v.is_empty())
        .unwrap_or(false)
        || std::env::var_os("PIPEWIRE_REMOTE")
            .map(|v| !v.is_empty())
            .unwrap_or(false);
    let has_runtime_socket = std::env::var_os("XDG_RUNTIME_DIR")
        .filter(|v| !v.is_empty())
        .map(|dir| {
            let p = PathBuf::from(dir);
            p.join("pipewire-0").exists() || p.join("pulse").join("native").exists()
        })
        .unwrap_or(false);

    !(has_display || has_audio_env || has_runtime_socket)
}

/// Deterministic backend detection helper given explicit env/PATH inputs (spawns zero processes).
pub fn detect_audio_backend_with_inputs(
    vcue_audio_override: Option<&str>,
    headless: bool,
    path_var: Option<&OsStr>,
) -> AudioSinkBackend {
    if let Some(raw) = vcue_audio_override {
        let lower = raw.trim().to_ascii_lowercase();
        match lower.as_str() {
            "null" | "none" | "off" | "headless" | "0" => return AudioSinkBackend::NullHeadless,
            "pw-cat" | "pw_cat" | "pwcat" => {
                return if binary_on_path("pw-cat", path_var) {
                    AudioSinkBackend::PwCat
                } else {
                    AudioSinkBackend::NullHeadless
                };
            }
            "pacat" | "pulse" => {
                return if binary_on_path("pacat", path_var) {
                    AudioSinkBackend::Pacat
                } else {
                    AudioSinkBackend::NullHeadless
                };
            }
            "aplay" | "alsa" => {
                return if binary_on_path("aplay", path_var) {
                    AudioSinkBackend::Aplay
                } else {
                    AudioSinkBackend::NullHeadless
                };
            }
            _ => {}
        }
    }

    if headless {
        return AudioSinkBackend::NullHeadless;
    }

    if binary_on_path("pw-cat", path_var) {
        AudioSinkBackend::PwCat
    } else if binary_on_path("pacat", path_var) {
        AudioSinkBackend::Pacat
    } else if binary_on_path("aplay", path_var) {
        AudioSinkBackend::Aplay
    } else {
        AudioSinkBackend::NullHeadless
    }
}

/// Detect the best available audio sink backend on the current host without spawning any process.
/// Checks `VCUE_AUDIO=null` first, then headless state, then `pw-cat` -> `pacat` -> `aplay` on `PATH`.
pub fn detect_available_audio_backend() -> AudioSinkBackend {
    let override_val = std::env::var("VCUE_AUDIO").ok();
    let path_var = std::env::var_os("PATH");
    detect_audio_backend_with_inputs(
        override_val.as_deref(),
        is_headless_environment(),
        path_var.as_deref(),
    )
}

/// Snapshot of the current audio playback state for GUI inspection and sync.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AudioPlaybackState {
    pub backend: AudioSinkBackend,
    pub is_playing: bool,
    pub muted: bool,
    pub sample_rate: u32,
    pub channels: u16,
    pub total_frames_video: u32,
    pub fps: u32,
    pub current_frame: u32,
    pub loop_range: Option<(u32, u32)>,
    pub loop_revolutions: u64,
    pub audio_clock_ms: f64,
    pub last_error: Option<String>,
}

/// Bounded-memory streaming chapter audio player with sample-accurate master clock,
/// loop support, and clean Drop reaping.
pub struct ChapterAudioPlayer {
    backend: AudioSinkBackend,
    fps: u32,
    total_frames_video: u32,
    stream_start_frame: u32,
    loop_range: Option<(u32, u32)>,
    source: Option<PlaybackSource>,
    shared: Arc<SharedControl>,
    worker: Option<JoinHandle<()>>,
    custom_command: Option<(String, Vec<String>)>,
}

impl ChapterAudioPlayer {
    /// Create a player forced to `AudioSinkBackend::NullHeadless`.
    pub fn new_null(fps: u32) -> Self {
        Self::with_backend(fps, AudioSinkBackend::NullHeadless)
    }

    /// Create a player using `detect_available_audio_backend()`.
    pub fn new_auto(fps: u32) -> Self {
        Self::with_backend(fps, detect_available_audio_backend())
    }

    /// Create a player with an explicitly chosen backend.
    pub fn with_backend(fps: u32, backend: AudioSinkBackend) -> Self {
        let clamped_fps = fps.max(1);
        Self {
            backend,
            fps: clamped_fps,
            total_frames_video: 0,
            stream_start_frame: 0,
            loop_range: None,
            source: None,
            shared: Arc::new(SharedControl::new(clamped_fps, backend)),
            worker: None,
            custom_command: None,
        }
    }

    /// Load a chapter WAV file by validating only its RIFF/WAVE header (zero full-file RAM load).
    pub fn load_wav(&mut self, wav_path: &Path) -> AudioResult<()> {
        self.stop();
        let header = read_wav_header(wav_path)?;
        let total_out_frames = if header.sample_rate == PLAYBACK_SAMPLE_RATE {
            header.total_frames
        } else {
            (((header.total_frames as f64) * (PLAYBACK_SAMPLE_RATE as f64))
                / (header.sample_rate as f64))
                .round()
                .max(0.0) as u64
        };
        let duration_sec = (total_out_frames as f64) / (PLAYBACK_SAMPLE_RATE as f64);
        self.total_frames_video = if total_out_frames == 0 {
            0
        } else {
            ((duration_sec * (self.fps as f64)).round().max(1.0)) as u32
        };
        self.source = Some(PlaybackSource::WavFile {
            path: wav_path.to_path_buf(),
            header,
            total_out_frames,
        });
        self.shared.current_frame.store(0, Ordering::SeqCst);
        self.shared.set_error(None);
        Ok(())
    }

    /// Load an interleaved stereo 48 kHz PCM16 slice directly (intended for short cues/tests).
    pub fn load_pcm_stereo_48k(&mut self, samples_i16: &[i16]) -> AudioResult<()> {
        self.stop();
        if samples_i16.len() % 2 != 0 {
            return Err(AudioError::InvalidConfig(
                "stereo PCM16 sample slice must have an even length".to_string(),
            ));
        }
        let total_out_frames = (samples_i16.len() / 2) as u64;
        let duration_sec = (total_out_frames as f64) / (PLAYBACK_SAMPLE_RATE as f64);
        self.total_frames_video = if total_out_frames == 0 {
            0
        } else {
            ((duration_sec * (self.fps as f64)).round().max(1.0)) as u32
        };
        self.source = Some(PlaybackSource::Stereo48kPcm16 {
            samples: Arc::new(samples_i16.to_vec()),
            total_out_frames,
        });
        self.shared.current_frame.store(0, Ordering::SeqCst);
        self.shared.set_error(None);
        Ok(())
    }

    /// Start linear playback from `frame` until end of audio.
    pub fn play_from_frame(&mut self, frame: u32) -> AudioResult<()> {
        self.start_playback(frame, None)
    }

    /// Start looping playback across `[start_frame, end_frame)` (e.g. `+-1s` seam review loops).
    pub fn play_loop_frames(&mut self, start_frame: u32, end_frame: u32) -> AudioResult<()> {
        if end_frame <= start_frame {
            return Err(AudioError::InvalidConfig(format!(
                "invalid loop frame range [{start_frame}, {end_frame}): end must be > start"
            )));
        }
        self.start_playback(start_frame, Some((start_frame, end_frame)))
    }

    fn start_playback(&mut self, start_frame: u32, loop_req: Option<(u32, u32)>) -> AudioResult<()> {
        self.stop_worker();
        let Some(source) = self.source.clone() else {
            let msg = "no audio source loaded".to_string();
            self.shared.set_error(Some(msg.clone()));
            return Err(AudioError::InvalidConfig(msg));
        };
        if source.total_out_frames() == 0 || self.total_frames_video == 0 {
            let msg = "loaded audio source is empty (0 frames)".to_string();
            self.shared.set_error(Some(msg.clone()));
            return Err(AudioError::InvalidConfig(msg));
        }

        let clamped_start = start_frame.min(self.total_frames_video.saturating_sub(1));
        let loop_range = match loop_req {
            Some((s, e)) => {
                if s >= self.total_frames_video {
                    return Err(AudioError::InvalidConfig(format!(
                        "loop start frame {s} exceeds total_frames_video {}",
                        self.total_frames_video
                    )));
                }
                let ce = e.min(self.total_frames_video).max(s + 1);
                Some((s, ce))
            }
            None => None,
        };

        self.loop_range = loop_range;
        self.stream_start_frame = clamped_start;
        self.shared.reset_for_play();
        self.shared.set_active_backend(self.backend);
        self.shared.set_error(None);
        self.shared
            .current_frame
            .store(clamped_start, Ordering::SeqCst);

        let start_sample = frame_to_sample(clamped_start, self.fps).min(source.total_out_frames());
        let loop_samples = loop_range.map(|(s, e)| {
            let ss = frame_to_sample(s, self.fps).min(source.total_out_frames());
            let ee = frame_to_sample(e, self.fps)
                .min(source.total_out_frames())
                .max(ss + 1);
            (ss, ee)
        });
        let pipe_sink_mode = self.custom_command.is_some()
            || self
                .backend
                .command_spec(PLAYBACK_SAMPLE_RATE, PLAYBACK_CHANNELS)
                .is_some();

        let (initial_generation, initial_anchor_instant) =
            if let Ok(mut clk) = self.shared.clock.lock() {
                clk.reset_anchor(
                    clamped_start,
                    start_sample,
                    pipe_sink_mode,
                    loop_range,
                    loop_samples,
                    source.total_out_frames(),
                    self.total_frames_video,
                    self.fps,
                )
            } else {
                (0, Instant::now())
            };

        self.shared.is_playing.store(true, Ordering::SeqCst);

        let shared = Arc::clone(&self.shared);
        let backend = self.backend;
        let fps = self.fps;
        let total_frames_video = self.total_frames_video;
        let custom_cmd = self.custom_command.clone();

        let handle = thread::Builder::new()
            .name("vcue-audio-feeder".to_string())
            .spawn(move || {
                run_feeder_thread(
                    backend,
                    custom_cmd,
                    source,
                    clamped_start,
                    start_sample,
                    loop_samples,
                    fps,
                    total_frames_video,
                    initial_generation,
                    initial_anchor_instant,
                    shared,
                );
            })
            .map_err(|e| AudioError::Playback(format!("failed to spawn audio feeder thread: {e}")))?;

        self.worker = Some(handle);
        Ok(())
    }

    /// Seek playback position to `frame`. If playing, jumps cleanly on the next chunk.
    pub fn seek_frame(&mut self, frame: u32) {
        let mut clamped = if self.total_frames_video == 0 {
            0
        } else {
            frame.min(self.total_frames_video.saturating_sub(1))
        };
        if let Some((ls, le)) = self.loop_range {
            if self.shared.is_playing.load(Ordering::SeqCst) && (clamped < ls || clamped >= le) {
                clamped = ls;
            }
        }
        let target_sample = frame_to_sample(clamped, self.fps);
        self.stream_start_frame = clamped;
        if let Ok(mut clk) = self.shared.clock.lock() {
            clk.reanchor_seek(clamped, target_sample);
        }
        self.shared.current_frame.store(clamped, Ordering::SeqCst);
        self.shared
            .seek_target_sample
            .store(target_sample, Ordering::SeqCst);
        self.shared.signal_seek_wake();
    }

    /// Pause playback, terminating any active audio subprocess while preserving `current_frame`.
    pub fn pause(&mut self) {
        if let Some(frame) = self.audio_clock_frame() {
            self.shared.current_frame.store(frame, Ordering::SeqCst);
        }
        self.stop_worker();
        self.shared.is_playing.store(false, Ordering::SeqCst);
    }

    /// Stop playback completely, reaping any child process and resetting frame, loop range,
    /// and master clock counters.
    pub fn stop(&mut self) {
        self.stop_worker();
        self.shared.is_playing.store(false, Ordering::SeqCst);
        self.shared.current_frame.store(0, Ordering::SeqCst);
        self.shared.samples_emitted.store(0, Ordering::SeqCst);
        self.shared.loop_revolutions.store(0, Ordering::SeqCst);
        self.stream_start_frame = 0;
        self.loop_range = None;
    }

    /// Stop playback and unload any previously loaded audio source so stale audio
    /// from another shot can never be played accidentally.
    pub fn clear_source(&mut self) {
        self.stop();
        self.source = None;
        self.total_frames_video = 0;
    }

    /// Return the path of the currently loaded WAV file, if any.
    pub fn loaded_wav_path(&self) -> Option<&Path> {
        match self.source.as_ref()? {
            PlaybackSource::WavFile { path, .. } => Some(path.as_path()),
            PlaybackSource::Stereo48kPcm16 { .. } => None,
        }
    }

    /// Mute or unmute audio output immediately (streams silence while keeping clock advancing).
    pub fn set_muted(&mut self, muted: bool) {
        self.shared.muted.store(muted, Ordering::SeqCst);
    }

    /// Returns `true` when a non-empty WAV or PCM audio source is loaded.
    pub fn has_loaded_audio(&self) -> bool {
        self.source
            .as_ref()
            .map(|s| s.total_out_frames() > 0)
            .unwrap_or(false)
    }

    /// Exact video frame driven by the audio master sample clock while playing with a loaded
    /// source, or `None` when stopped, paused, or no audio is loaded.
    pub fn audio_clock_frame(&self) -> Option<u32> {
        self.audio_clock_position().map(|(frame, _)| frame)
    }

    /// Current audio master clock position in milliseconds while playing with a loaded source,
    /// or `None` when stopped, paused, or no audio is loaded.
    pub fn audio_clock_ms(&self) -> Option<f64> {
        self.audio_clock_position()
            .map(|(_, sample)| ((sample as f64) * 1000.0) / (PLAYBACK_SAMPLE_RATE as f64))
    }

    /// Monotonic counter incremented each time `play_loop_frames(start, end)` completes a full
    /// pass from `start` through `end`.
    pub fn loop_revolutions(&self) -> u64 {
        self.shared.loop_revolutions.load(Ordering::SeqCst)
    }

    /// Total 48 kHz stereo frames written to the audio sink or paced since playback start.
    pub fn samples_emitted(&self) -> u64 {
        self.shared.samples_emitted.load(Ordering::SeqCst)
    }

    fn audio_clock_position(&self) -> Option<(u32, u64)> {
        if !self.has_loaded_audio() || !self.shared.is_playing.load(Ordering::SeqCst) {
            return None;
        }
        let clk = self.shared.clock.lock().ok()?;
        Some(clk.position_at(Instant::now()))
    }

    /// Snapshot current playback state.
    pub fn state(&self) -> AudioPlaybackState {
        let is_playing = self.shared.is_playing.load(Ordering::SeqCst);
        let (current_frame, audio_clock_ms) = match self.audio_clock_position() {
            Some((frame, sample)) => (
                frame,
                ((sample as f64) * 1000.0) / (PLAYBACK_SAMPLE_RATE as f64),
            ),
            None => {
                let f = self.shared.current_frame.load(Ordering::SeqCst);
                let ms = ((frame_to_sample(f, self.fps) as f64) * 1000.0)
                    / (PLAYBACK_SAMPLE_RATE as f64);
                (f, ms)
            }
        };
        AudioPlaybackState {
            backend: self.shared.active_backend(),
            is_playing,
            muted: self.shared.muted.load(Ordering::SeqCst),
            sample_rate: PLAYBACK_SAMPLE_RATE,
            channels: PLAYBACK_CHANNELS,
            total_frames_video: self.total_frames_video,
            fps: self.fps,
            current_frame,
            loop_range: self.loop_range,
            loop_revolutions: self.loop_revolutions(),
            audio_clock_ms,
            last_error: self.shared.get_error(),
        }
    }

    /// Consume and return the latest audio backend error, if any.
    pub fn take_last_error(&self) -> Option<String> {
        self.shared.take_error()
    }

    /// Human-readable Korean label describing the active audio sink backend.
    pub fn backend_label_ko(&self) -> &'static str {
        self.shared.active_backend().label_ko()
    }

    fn stop_worker(&mut self) {
        self.shared.signal_stop();
        if let Some(handle) = self.worker.take() {
            let _ = handle.join();
        }
    }
}

impl Drop for ChapterAudioPlayer {
    fn drop(&mut self) {
        self.stop();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::ffi::OsString;
    use std::time::Duration;

    #[test]
    fn detect_backend_respects_null_override_and_headless() {
        let path_var = std::env::var_os("PATH");
        assert_eq!(
            detect_audio_backend_with_inputs(Some("null"), false, path_var.as_deref()),
            AudioSinkBackend::NullHeadless
        );
        assert_eq!(
            detect_audio_backend_with_inputs(Some("NULL"), false, path_var.as_deref()),
            AudioSinkBackend::NullHeadless
        );
        assert_eq!(
            detect_audio_backend_with_inputs(None, true, path_var.as_deref()),
            AudioSinkBackend::NullHeadless
        );
        assert_eq!(
            detect_audio_backend_with_inputs(None, false, Some(&OsString::from("/nonexistent_dir"))),
            AudioSinkBackend::NullHeadless
        );
    }

    #[test]
    fn pw_cat_command_spec_omits_unsupported_raw_flag() {
        let (bin, args) = AudioSinkBackend::PwCat
            .command_spec(48_000, 2)
            .expect("pw-cat spec");
        assert_eq!(bin, "pw-cat");
        assert!(
            !args.iter().any(|a| a == "--raw"),
            "PipeWire pw-cat rejects --raw (stdin '-' is already raw PCM): {args:?}"
        );
        assert!(args.iter().any(|a| a == "--playback"));
        assert!(args.iter().any(|a| a == "-"));

        let (pa_bin, pa_args) = AudioSinkBackend::Pacat
            .command_spec(48_000, 2)
            .expect("pacat spec");
        assert_eq!(pa_bin, "pacat");
        assert!(pa_args.iter().any(|a| a == "--raw"));
        assert!(
            pa_args.iter().any(|a| a == "--latency-msec=100"),
            "pacat must bound server pre-buffer latency: {pa_args:?}"
        );
    }

    #[test]
    fn child_process_guard_reaps_process_cleanly_on_drop() {
        if !binary_on_path("cat", std::env::var_os("PATH").as_deref()) {
            return;
        }
        let mut player = ChapterAudioPlayer::new_null(24);
        player.custom_command = Some(("cat".to_string(), Vec::new()));
        let samples = vec![0i16; PLAYBACK_SAMPLE_RATE as usize * 2];
        player.load_pcm_stereo_48k(&samples).expect("load pcm");
        assert!(player.has_loaded_audio());
        player.play_loop_frames(0, 24).expect("play loop");
        thread::sleep(Duration::from_millis(60));
        assert!(player.state().is_playing);
        assert!(player.samples_emitted() > 0);
        assert!(player.audio_clock_frame().is_some());
        assert!(player.audio_clock_ms().is_some());
        drop(player);
    }
}
