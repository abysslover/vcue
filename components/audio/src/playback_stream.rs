//! Bounded-memory PCM16LE streaming chunk decoder, child process reaper, and feeder thread
//! for [`crate::playback::ChapterAudioPlayer`].

use crate::playback::{AudioSinkBackend, PLAYBACK_CHANNELS, PLAYBACK_SAMPLE_RATE, STREAM_CHUNK_FRAMES};
use crate::wav::{read_wav_frames_f32, WavHeader};
use crate::{AudioError, AudioResult};
use std::fs::File;
use std::io::{Read, Seek, SeekFrom, Write};
use std::path::PathBuf;
use std::process::{Child, ChildStderr, ChildStdin, Command, Stdio};
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::time::{Duration, Instant};

pub(crate) const NO_PENDING_SEEK: u64 = u64::MAX;

#[derive(Clone)]
pub(crate) enum PlaybackSource {
    WavFile {
        path: PathBuf,
        header: WavHeader,
        total_out_frames: u64,
    },
    Stereo48kPcm16 {
        samples: Arc<Vec<i16>>,
        total_out_frames: u64,
    },
}

impl PlaybackSource {
    pub(crate) fn total_out_frames(&self) -> u64 {
        match self {
            PlaybackSource::WavFile { total_out_frames, .. }
            | PlaybackSource::Stereo48kPcm16 { total_out_frames, .. } => *total_out_frames,
        }
    }
}

pub(crate) enum SleepOutcome {
    Elapsed,
    Stopped,
    Seeked,
}

/// Convert a 48 kHz sample count to an exact monotonic `Duration` without cumulative rounding drift.
pub fn samples_to_duration(samples: u64, sample_rate: u32) -> Duration {
    let sr = u128::from(sample_rate.max(1));
    let s = u128::from(samples);
    let secs = s / sr;
    let rem = s % sr;
    let nanos = (rem * 1_000_000_000u128 + sr / 2) / sr;
    Duration::new(secs as u64, nanos as u32)
}

/// Convert a monotonic `Duration` to nearest exact elapsed audio samples at `sample_rate`.
pub fn duration_to_samples(dur: Duration, sample_rate: u32) -> u64 {
    let sr = u128::from(sample_rate.max(1));
    let whole = u128::from(dur.as_secs()) * sr;
    let frac = (u128::from(dur.subsec_nanos()) * sr + 500_000_000u128) / 1_000_000_000u128;
    (whole + frac) as u64
}

/// Compute PipeAudioSink interpolated elapsed samples clamped strictly to
/// `[written_samples - last_chunk_samples, written_samples]`.
pub fn pipe_sink_clamped_samples(
    written_samples: u64,
    last_chunk_samples: u64,
    since_last_chunk: Duration,
    sample_rate: u32,
) -> u64 {
    if written_samples == 0 {
        return 0;
    }
    let chunk_base = written_samples.saturating_sub(last_chunk_samples);
    let interp = duration_to_samples(since_last_chunk, sample_rate);
    chunk_base.saturating_add(interp).min(written_samples)
}

/// Compute exact `(video_frame, audio_sample_pos)` from an audio master clock anchor and elapsed
/// audio samples, wrapping cleanly inside `loop_range` when looping.
#[allow(clippy::too_many_arguments)]
pub fn audio_clock_position_from_samples(
    start_frame: u32,
    anchor_sample: u64,
    elapsed_samples: u64,
    fps: u32,
    sample_rate: u32,
    total_frames_video: u32,
    total_out_frames: u64,
    loop_frames: Option<(u32, u32)>,
    loop_samples: Option<(u64, u64)>,
) -> (u32, u64) {
    let sr = u128::from(sample_rate.max(1));
    let fps_u128 = u128::from(fps.max(1));
    let max_video_frame = total_frames_video.saturating_sub(1);

    if let (Some((ls_f, le_f)), Some((ls_s, le_s))) = (loop_frames, loop_samples) {
        let loop_len_s = le_s.saturating_sub(ls_s).max(1);
        let start_offset_s = anchor_sample.saturating_sub(ls_s) % loop_len_s;
        let cur_in_loop_s = start_offset_s.saturating_add(elapsed_samples) % loop_len_s;
        let pos_sample = ls_s.saturating_add(cur_in_loop_s);

        let delta_frames = ((u128::from(cur_in_loop_s) * fps_u128) / sr) as u32;
        let max_loop_frame = le_f.saturating_sub(1).max(ls_f);
        let frame = ls_f
            .saturating_add(delta_frames)
            .min(max_loop_frame)
            .min(max_video_frame);
        (frame, pos_sample)
    } else {
        let pos_sample = anchor_sample
            .saturating_add(elapsed_samples)
            .min(total_out_frames);
        let delta_frames = ((u128::from(elapsed_samples) * fps_u128) / sr) as u64;
        let frame = u64::from(start_frame)
            .saturating_add(delta_frames)
            .min(u64::from(max_video_frame)) as u32;
        (frame, pos_sample)
    }
}

/// Sample-accurate audio master clock state shared between `ChapterAudioPlayer` and its feeder.
#[derive(Debug, Clone)]
pub(crate) struct AudioMasterClock {
    pub(crate) generation: u64,
    pub(crate) stream_start_frame: u32,
    pub(crate) anchor_sample: u64,
    pub(crate) clock_anchor_instant: Instant,
    pub(crate) pipe_sink_mode: bool,
    pub(crate) pipe_written_samples: u64,
    pub(crate) pipe_last_chunk_samples: u64,
    pub(crate) pipe_last_chunk_instant: Instant,
    pub(crate) loop_frames: Option<(u32, u32)>,
    pub(crate) loop_samples: Option<(u64, u64)>,
    pub(crate) total_out_frames: u64,
    pub(crate) total_frames_video: u32,
    pub(crate) fps: u32,
}

impl AudioMasterClock {
    pub(crate) fn new(fps: u32) -> Self {
        let now = Instant::now();
        Self {
            generation: 0,
            stream_start_frame: 0,
            anchor_sample: 0,
            clock_anchor_instant: now,
            pipe_sink_mode: false,
            pipe_written_samples: 0,
            pipe_last_chunk_samples: 0,
            pipe_last_chunk_instant: now,
            loop_frames: None,
            loop_samples: None,
            total_out_frames: 0,
            total_frames_video: 0,
            fps: fps.max(1),
        }
    }

    #[allow(clippy::too_many_arguments)]
    pub(crate) fn reset_anchor(
        &mut self,
        stream_start_frame: u32,
        anchor_sample: u64,
        pipe_sink_mode: bool,
        loop_frames: Option<(u32, u32)>,
        loop_samples: Option<(u64, u64)>,
        total_out_frames: u64,
        total_frames_video: u32,
        fps: u32,
    ) -> (u64, Instant) {
        let now = Instant::now();
        self.generation = self.generation.wrapping_add(1);
        self.stream_start_frame = stream_start_frame;
        self.anchor_sample = anchor_sample;
        self.clock_anchor_instant = now;
        self.pipe_sink_mode = pipe_sink_mode;
        self.pipe_written_samples = 0;
        self.pipe_last_chunk_samples = 0;
        self.pipe_last_chunk_instant = now;
        self.loop_frames = loop_frames;
        self.loop_samples = loop_samples;
        self.total_out_frames = total_out_frames;
        self.total_frames_video = total_frames_video;
        self.fps = fps.max(1);
        (self.generation, now)
    }

    pub(crate) fn reanchor_seek(&mut self, frame: u32, sample: u64) -> (u64, Instant) {
        let now = Instant::now();
        self.generation = self.generation.wrapping_add(1);
        self.stream_start_frame = frame;
        self.anchor_sample = sample;
        self.clock_anchor_instant = now;
        self.pipe_written_samples = 0;
        self.pipe_last_chunk_samples = 0;
        self.pipe_last_chunk_instant = now;
        (self.generation, now)
    }

    pub(crate) fn record_pipe_chunk(&mut self, generation: u64, chunk_frames: u64, now: Instant) {
        if self.generation == generation {
            self.pipe_written_samples = self.pipe_written_samples.saturating_add(chunk_frames);
            self.pipe_last_chunk_samples = chunk_frames;
            self.pipe_last_chunk_instant = now;
        }
    }

    pub(crate) fn elapsed_samples_at(&self, now: Instant) -> u64 {
        if self.pipe_sink_mode {
            let since_chunk = now.saturating_duration_since(self.pipe_last_chunk_instant);
            pipe_sink_clamped_samples(
                self.pipe_written_samples,
                self.pipe_last_chunk_samples,
                since_chunk,
                PLAYBACK_SAMPLE_RATE,
            )
        } else {
            let since_anchor = now.saturating_duration_since(self.clock_anchor_instant);
            duration_to_samples(since_anchor, PLAYBACK_SAMPLE_RATE)
        }
    }

    pub(crate) fn position_at(&self, now: Instant) -> (u32, u64) {
        let elapsed = self.elapsed_samples_at(now);
        audio_clock_position_from_samples(
            self.stream_start_frame,
            self.anchor_sample,
            elapsed,
            self.fps,
            PLAYBACK_SAMPLE_RATE,
            self.total_frames_video,
            self.total_out_frames,
            self.loop_frames,
            self.loop_samples,
        )
    }
}

pub(crate) struct SharedControl {
    pub(crate) stop_flag: AtomicBool,
    pub(crate) muted: AtomicBool,
    pub(crate) seek_target_sample: AtomicU64,
    pub(crate) current_frame: AtomicU32,
    pub(crate) is_playing: AtomicBool,
    pub(crate) samples_emitted: Arc<AtomicU64>,
    pub(crate) loop_revolutions: Arc<AtomicU64>,
    pub(crate) clock: Mutex<AudioMasterClock>,
    last_error: Mutex<Option<String>>,
    wake_seq: Mutex<u64>,
    wake_cv: Condvar,
}

impl SharedControl {
    pub(crate) fn new(fps: u32) -> Self {
        Self {
            stop_flag: AtomicBool::new(false),
            muted: AtomicBool::new(false),
            seek_target_sample: AtomicU64::new(NO_PENDING_SEEK),
            current_frame: AtomicU32::new(0),
            is_playing: AtomicBool::new(false),
            samples_emitted: Arc::new(AtomicU64::new(0)),
            loop_revolutions: Arc::new(AtomicU64::new(0)),
            clock: Mutex::new(AudioMasterClock::new(fps)),
            last_error: Mutex::new(None),
            wake_seq: Mutex::new(0),
            wake_cv: Condvar::new(),
        }
    }

    pub(crate) fn set_error(&self, err: Option<String>) {
        if let Ok(mut guard) = self.last_error.lock() {
            *guard = err;
        }
    }

    pub(crate) fn get_error(&self) -> Option<String> {
        self.last_error.lock().ok().and_then(|g| g.clone())
    }

    pub(crate) fn take_error(&self) -> Option<String> {
        self.last_error.lock().ok().and_then(|mut g| g.take())
    }

    pub(crate) fn signal_stop(&self) {
        self.stop_flag.store(true, Ordering::SeqCst);
        if let Ok(mut seq) = self.wake_seq.lock() {
            *seq = seq.wrapping_add(1);
            self.wake_cv.notify_all();
        }
    }

    pub(crate) fn signal_seek_wake(&self) {
        if let Ok(mut seq) = self.wake_seq.lock() {
            *seq = seq.wrapping_add(1);
            self.wake_cv.notify_all();
        }
    }

    pub(crate) fn reset_for_play(&self) {
        self.stop_flag.store(false, Ordering::SeqCst);
        self.seek_target_sample
            .store(NO_PENDING_SEEK, Ordering::SeqCst);
        self.samples_emitted.store(0, Ordering::SeqCst);
        self.loop_revolutions.store(0, Ordering::SeqCst);
    }

    pub(crate) fn sleep_until_or_interrupt(&self, deadline: Instant) -> SleepOutcome {
        loop {
            if self.stop_flag.load(Ordering::SeqCst) {
                return SleepOutcome::Stopped;
            }
            if self.seek_target_sample.load(Ordering::SeqCst) != NO_PENDING_SEEK {
                return SleepOutcome::Seeked;
            }
            let now = Instant::now();
            if now >= deadline {
                return SleepOutcome::Elapsed;
            }
            let remaining = deadline - now;
            let Ok(guard) = self.wake_seq.lock() else {
                return if self.stop_flag.load(Ordering::SeqCst) {
                    SleepOutcome::Stopped
                } else {
                    SleepOutcome::Elapsed
                };
            };
            if self.stop_flag.load(Ordering::SeqCst) {
                return SleepOutcome::Stopped;
            }
            if self.seek_target_sample.load(Ordering::SeqCst) != NO_PENDING_SEEK {
                return SleepOutcome::Seeked;
            }
            let _ = self.wake_cv.wait_timeout(guard, remaining);
        }
    }
}

/// RAII guard guaranteeing spawned audio child processes are closed, killed, and reaped.
struct ChildProcessGuard {
    program: String,
    stdin: Option<ChildStdin>,
    stderr: Option<ChildStderr>,
    child: Option<Child>,
}

impl ChildProcessGuard {
    fn spawn(program: &str, args: &[String]) -> Result<Self, String> {
        let mut child = Command::new(program)
            .args(args)
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .stderr(Stdio::piped())
            .spawn()
            .map_err(|e| format!("failed to spawn audio backend '{program}': {e}"))?;
        let stdin = child.stdin.take();
        let stderr = child.stderr.take();
        Ok(Self {
            program: program.to_string(),
            stdin,
            stderr,
            child: Some(child),
        })
    }

    fn write_all(&mut self, bytes: &[u8]) -> Result<(), std::io::Error> {
        if let Some(ref mut stdin) = self.stdin {
            stdin.write_all(bytes)
        } else {
            Err(std::io::Error::new(
                std::io::ErrorKind::BrokenPipe,
                "audio backend stdin closed",
            ))
        }
    }

    fn drain_error_detail(&mut self, write_err: &std::io::Error) -> String {
        let _ = self.stdin.take();
        let mut exit_note = String::new();
        if let Some(ref mut child) = self.child {
            for _ in 0..5 {
                if let Ok(Some(st)) = child.try_wait() {
                    exit_note = format!(" (exit {st})");
                    break;
                }
                std::thread::sleep(Duration::from_millis(10));
            }
        }
        let mut stderr_line = String::new();
        if let Some(mut err_pipe) = self.stderr.take() {
            let mut buf = [0u8; 256];
            if let Ok(n) = err_pipe.read(&mut buf) {
                stderr_line = String::from_utf8_lossy(&buf[..n])
                    .lines()
                    .find(|l| !l.trim().is_empty())
                    .unwrap_or("")
                    .trim()
                    .to_string();
            }
        }
        if stderr_line.is_empty() {
            format!("audio backend '{}' failed{exit_note}: {write_err}", self.program)
        } else {
            format!("audio backend '{}' failed{exit_note}: {stderr_line}", self.program)
        }
    }

    fn shutdown(&mut self) {
        let _ = self.stdin.take();
        if let Some(mut child) = self.child.take() {
            match child.try_wait() {
                Ok(Some(_)) => {}
                _ => {
                    let _ = child.kill();
                    let _ = child.wait();
                }
            }
        }
    }
}

impl Drop for ChildProcessGuard {
    fn drop(&mut self) {
        self.shutdown();
    }
}

pub(crate) fn frame_to_sample(frame: u32, fps: u32) -> u64 {
    let f = fps.max(1) as f64;
    (((frame as f64) * (PLAYBACK_SAMPLE_RATE as f64)) / f)
        .round()
        .max(0.0) as u64
}

pub(crate) fn sample_to_frame(sample: u64, fps: u32, total_frames_video: u32) -> u32 {
    if total_frames_video == 0 {
        return 0;
    }
    let raw = (((sample as f64) * (fps.max(1) as f64)) / (PLAYBACK_SAMPLE_RATE as f64))
        .floor()
        .max(0.0) as u32;
    raw.min(total_frames_video.saturating_sub(1))
}

struct ChunkDecoder {
    source: PlaybackSource,
    file: Option<File>,
    path_label: String,
    raw_buf: Vec<u8>,
    f32_buf: Vec<f32>,
}

impl ChunkDecoder {
    fn open(source: PlaybackSource) -> AudioResult<Self> {
        let (file, path_label) = match &source {
            PlaybackSource::WavFile { path, .. } => {
                let f = File::open(path).map_err(|source_err| AudioError::Io {
                    path: path.display().to_string(),
                    source: source_err,
                })?;
                (Some(f), path.display().to_string())
            }
            PlaybackSource::Stereo48kPcm16 { .. } => (None, "<memory-pcm16>".to_string()),
        };
        Ok(Self {
            source,
            file,
            path_label,
            raw_buf: Vec::with_capacity(STREAM_CHUNK_FRAMES * 4),
            f32_buf: Vec::with_capacity(STREAM_CHUNK_FRAMES * 2),
        })
    }

    fn read_chunk(
        &mut self,
        out_start: u64,
        max_frames: usize,
        muted: bool,
        out_bytes: &mut Vec<u8>,
    ) -> AudioResult<usize> {
        out_bytes.clear();
        let total_out = self.source.total_out_frames();
        if out_start >= total_out || max_frames == 0 {
            return Ok(0);
        }
        let frames = (total_out - out_start).min(max_frames as u64) as usize;
        let byte_count = frames * 4;
        if muted {
            out_bytes.resize(byte_count, 0);
            return Ok(frames);
        }

        match &self.source {
            PlaybackSource::Stereo48kPcm16 { samples, .. } => {
                out_bytes.reserve(byte_count);
                let start_idx = (out_start as usize) * 2;
                let end_idx = (start_idx + frames * 2).min(samples.len());
                for &s in &samples[start_idx..end_idx] {
                    out_bytes.extend_from_slice(&s.to_le_bytes());
                }
                Ok((end_idx - start_idx) / 2)
            }
            PlaybackSource::WavFile { header, .. } => {
                let file = self.file.as_mut().ok_or_else(|| {
                    AudioError::Playback("WAV file handle unexpectedly closed".to_string())
                })?;
                if header.sample_rate == PLAYBACK_SAMPLE_RATE
                    && header.channels == 2
                    && header.format_tag == 1
                    && header.bits_per_sample == 16
                {
                    out_bytes.resize(byte_count, 0);
                    let pos = header.data_offset + out_start * 4;
                    file.seek(SeekFrom::Start(pos))
                        .map_err(|source| AudioError::Io {
                            path: self.path_label.clone(),
                            source,
                        })?;
                    file.read_exact(out_bytes).map_err(|source| AudioError::Io {
                        path: self.path_label.clone(),
                        source,
                    })?;
                    return Ok(frames);
                }

                let ratio = (header.sample_rate as f64) / (PLAYBACK_SAMPLE_RATE as f64);
                let src_start = ((out_start as f64) * ratio).floor().max(0.0) as u64;
                let src_end_est = (((out_start + frames as u64) as f64) * ratio).ceil() as u64 + 2;
                let src_count = src_end_est
                    .min(header.total_frames)
                    .saturating_sub(src_start)
                    .max(1) as usize;
                let read_src = read_wav_frames_f32(
                    file,
                    &self.path_label,
                    header,
                    src_start,
                    src_count,
                    &mut self.raw_buf,
                    &mut self.f32_buf,
                )?;
                if read_src == 0 {
                    return Ok(0);
                }
                let src_ch = header.channels as usize;
                out_bytes.reserve(byte_count);
                for f in 0..frames {
                    let src_pos = ((out_start + f as u64) as f64) * ratio - (src_start as f64);
                    let i0 = (src_pos.floor().max(0.0) as usize).min(read_src - 1);
                    let i1 = (i0 + 1).min(read_src - 1);
                    let frac = (src_pos - (i0 as f64)).clamp(0.0, 1.0) as f32;
                    let (l0, r0) = extract_stereo(&self.f32_buf, i0, src_ch);
                    let (l1, r1) = extract_stereo(&self.f32_buf, i1, src_ch);
                    let l = ((l0 + (l1 - l0) * frac).clamp(-1.0, 1.0) * 32767.0).round() as i16;
                    let r = ((r0 + (r1 - r0) * frac).clamp(-1.0, 1.0) * 32767.0).round() as i16;
                    out_bytes.extend_from_slice(&l.to_le_bytes());
                    out_bytes.extend_from_slice(&r.to_le_bytes());
                }
                Ok(frames)
            }
        }
    }
}

fn extract_stereo(buf: &[f32], frame_idx: usize, channels: usize) -> (f32, f32) {
    let base = frame_idx * channels;
    if channels == 1 {
        let s = buf[base];
        (s, s)
    } else {
        (buf[base], buf[base + 1])
    }
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn run_feeder_thread(
    backend: AudioSinkBackend,
    custom_cmd: Option<(String, Vec<String>)>,
    source: PlaybackSource,
    start_sample: u64,
    loop_samples: Option<(u64, u64)>,
    fps: u32,
    total_frames_video: u32,
    initial_generation: u64,
    initial_anchor_instant: Instant,
    shared: Arc<SharedControl>,
) {
    let total_out = source.total_out_frames();
    let mut decoder = match ChunkDecoder::open(source) {
        Ok(d) => d,
        Err(e) => {
            shared.set_error(Some(e.to_string()));
            shared.is_playing.store(false, Ordering::SeqCst);
            return;
        }
    };

    let mut tried_pacat_fallback = custom_cmd.is_some() || backend != AudioSinkBackend::PwCat;
    let mut sink_proc: Option<ChildProcessGuard> = if let Some((prog, args)) = custom_cmd {
        match ChildProcessGuard::spawn(&prog, &args) {
            Ok(g) => Some(g),
            Err(err) => {
                shared.set_error(Some(err));
                shared.is_playing.store(false, Ordering::SeqCst);
                return;
            }
        }
    } else if let Some((prog, args)) =
        backend.command_spec(PLAYBACK_SAMPLE_RATE, PLAYBACK_CHANNELS)
    {
        match ChildProcessGuard::spawn(prog, &args) {
            Ok(g) => Some(g),
            Err(err) => {
                if !tried_pacat_fallback {
                    tried_pacat_fallback = true;
                    if let Some((fb_p, fb_a)) = AudioSinkBackend::Pacat
                        .command_spec(PLAYBACK_SAMPLE_RATE, PLAYBACK_CHANNELS)
                    {
                        match ChildProcessGuard::spawn(fb_p, &fb_a) {
                            Ok(g) => Some(g),
                            Err(e2) => {
                                shared.set_error(Some(format!("{err}; fallback {e2}")));
                                shared.is_playing.store(false, Ordering::SeqCst);
                                return;
                            }
                        }
                    } else {
                        shared.set_error(Some(err));
                        shared.is_playing.store(false, Ordering::SeqCst);
                        return;
                    }
                } else {
                    shared.set_error(Some(err));
                    shared.is_playing.store(false, Ordering::SeqCst);
                    return;
                }
            }
        }
    } else {
        None
    };

    let mut cursor = start_sample.min(total_out);
    let mut chunk_bytes: Vec<u8> = Vec::with_capacity(STREAM_CHUNK_FRAMES * 4);
    let mut local_generation = initial_generation;
    let mut anchor_instant = initial_anchor_instant;
    let mut emitted_since_anchor: u64 = 0;
    let mut chunks_written: u64 = 0;

    while !shared.stop_flag.load(Ordering::SeqCst) {
        let pending_seek = shared
            .seek_target_sample
            .swap(NO_PENDING_SEEK, Ordering::SeqCst);
        if pending_seek != NO_PENDING_SEEK {
            cursor = pending_seek.min(total_out);
            emitted_since_anchor = 0;
            if let Ok(clk) = shared.clock.lock() {
                local_generation = clk.generation;
                anchor_instant = clk.clock_anchor_instant;
            } else {
                anchor_instant = Instant::now();
            }
        }

        let end_bound = match loop_samples {
            Some((ls, le)) => {
                if cursor < ls || cursor >= le {
                    cursor = ls;
                }
                le.min(total_out)
            }
            None => total_out,
        };

        if cursor >= end_bound {
            if let Some((ls, _)) = loop_samples {
                cursor = ls;
                continue;
            } else {
                break;
            }
        }

        let want_frames = (end_bound - cursor).min(STREAM_CHUNK_FRAMES as u64) as usize;
        let muted = shared.muted.load(Ordering::Relaxed);
        let read_frames = match decoder.read_chunk(cursor, want_frames, muted, &mut chunk_bytes) {
            Ok(n) => n,
            Err(e) => {
                shared.set_error(Some(e.to_string()));
                break;
            }
        };
        if read_frames == 0 {
            if let Some((ls, _)) = loop_samples {
                cursor = ls;
                continue;
            }
            break;
        }

        let chunk_frames_u64 = read_frames as u64;
        if let Some(ref mut proc_guard) = sink_proc {
            if let Err(e) = proc_guard.write_all(&chunk_bytes) {
                if !shared.stop_flag.load(Ordering::SeqCst) {
                    let detail = proc_guard.drain_error_detail(&e);
                    if chunks_written == 0 && !tried_pacat_fallback {
                        tried_pacat_fallback = true;
                        proc_guard.shutdown();
                        if let Some((fb_p, fb_a)) = AudioSinkBackend::Pacat
                            .command_spec(PLAYBACK_SAMPLE_RATE, PLAYBACK_CHANNELS)
                        {
                            if let Ok(mut fb) = ChildProcessGuard::spawn(fb_p, &fb_a) {
                                if fb.write_all(&chunk_bytes).is_ok() {
                                    *proc_guard = fb;
                                    chunks_written = 1;
                                    let now = Instant::now();
                                    shared.samples_emitted.fetch_add(chunk_frames_u64, Ordering::SeqCst);
                                    if let Ok(mut clk) = shared.clock.lock() {
                                        clk.record_pipe_chunk(local_generation, chunk_frames_u64, now);
                                    }
                                    cursor = cursor.saturating_add(chunk_frames_u64);
                                    continue;
                                } else {
                                    fb.shutdown();
                                }
                            }
                        }
                    }
                    shared.set_error(Some(detail));
                }
                break;
            }
            chunks_written = chunks_written.saturating_add(1);
            let write_done_instant = Instant::now();
            shared
                .samples_emitted
                .fetch_add(chunk_frames_u64, Ordering::SeqCst);
            if let Ok(mut clk) = shared.clock.lock() {
                clk.record_pipe_chunk(local_generation, chunk_frames_u64, write_done_instant);
            }
        } else {
            let next_emitted = emitted_since_anchor.saturating_add(chunk_frames_u64);
            let target_deadline =
                anchor_instant + samples_to_duration(next_emitted, PLAYBACK_SAMPLE_RATE);
            match shared.sleep_until_or_interrupt(target_deadline) {
                SleepOutcome::Stopped => break,
                SleepOutcome::Seeked => continue,
                SleepOutcome::Elapsed => {}
            }
            emitted_since_anchor = next_emitted;
            shared
                .samples_emitted
                .fetch_add(chunk_frames_u64, Ordering::SeqCst);
        }

        // If a seek landed concurrently, skip stale cursor/frame/revolution updates.
        if shared.seek_target_sample.load(Ordering::SeqCst) != NO_PENDING_SEEK {
            continue;
        }

        cursor = cursor.saturating_add(chunk_frames_u64);
        if let Some((ls, le)) = loop_samples {
            if cursor >= le.min(total_out) {
                cursor = ls;
                shared.loop_revolutions.fetch_add(1, Ordering::SeqCst);
            }
        }

        let cur_frame = sample_to_frame(cursor, fps, total_frames_video);
        shared.current_frame.store(cur_frame, Ordering::SeqCst);
    }

    if let Some(ref mut proc_guard) = sink_proc {
        proc_guard.shutdown();
    }
    shared.is_playing.store(false, Ordering::SeqCst);
}
