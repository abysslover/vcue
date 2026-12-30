//! Audio master clock, shared control state, and streaming feeder thread
//! for [`crate::playback::ChapterAudioPlayer`].

use crate::playback::{AudioSinkBackend, PLAYBACK_CHANNELS, PLAYBACK_SAMPLE_RATE, STREAM_CHUNK_FRAMES};
pub(crate) use crate::playback_sink::PlaybackSource;
use crate::playback_sink::{spawn_initial_sink, ChildProcessGuard, ChunkDecoder, EofWaitOutcome};
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, AtomicU8, Ordering};
use std::sync::{Arc, Condvar, Mutex, MutexGuard};
use std::time::{Duration, Instant};

#[cfg(unix)]
extern "C" {
    fn kill(pid: i32, sig: i32) -> i32;
}

#[cfg(unix)]
const SIGKILL_NUM: i32 = 9;

pub(crate) const NO_PENDING_SEEK: u64 = u64::MAX;

fn encode_backend(backend: AudioSinkBackend) -> u8 {
    match backend {
        AudioSinkBackend::NullHeadless => 0,
        AudioSinkBackend::PwCat => 1,
        AudioSinkBackend::Pacat => 2,
        AudioSinkBackend::Aplay => 3,
    }
}

fn decode_backend(raw: u8) -> AudioSinkBackend {
    match raw {
        1 => AudioSinkBackend::PwCat,
        2 => AudioSinkBackend::Pacat,
        3 => AudioSinkBackend::Aplay,
        _ => AudioSinkBackend::NullHeadless,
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

    /// Re-anchor the pipe master clock when falling back from `pw-cat` to `pacat` so buffered
    /// chunks that were never played by `pw-cat` are discarded from the clock without clobbering
    /// any concurrent user seek that already bumped `generation`.
    pub(crate) fn reset_for_pipe_fallback(
        &mut self,
        expected_generation: u64,
        fallback_frame: u32,
        fallback_sample: u64,
    ) -> (u64, u32, u64, Instant) {
        let now = Instant::now();
        if self.generation == expected_generation {
            self.stream_start_frame = fallback_frame;
            self.anchor_sample = fallback_sample;
        }
        self.clock_anchor_instant = now;
        self.pipe_written_samples = 0;
        self.pipe_last_chunk_samples = 0;
        self.pipe_last_chunk_instant = now;
        (
            self.generation,
            self.stream_start_frame,
            self.anchor_sample,
            now,
        )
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
    active_backend: AtomicU8,
    pub(crate) samples_emitted: Arc<AtomicU64>,
    pub(crate) loop_revolutions: Arc<AtomicU64>,
    pub(crate) clock: Mutex<AudioMasterClock>,
    last_error: Mutex<Option<String>>,
    active_child_pid: Mutex<Option<u32>>,
    wake_seq: Mutex<u64>,
    wake_cv: Condvar,
}

impl SharedControl {
    pub(crate) fn new(fps: u32, backend: AudioSinkBackend) -> Self {
        Self {
            stop_flag: AtomicBool::new(false),
            muted: AtomicBool::new(false),
            seek_target_sample: AtomicU64::new(NO_PENDING_SEEK),
            current_frame: AtomicU32::new(0),
            is_playing: AtomicBool::new(false),
            active_backend: AtomicU8::new(encode_backend(backend)),
            samples_emitted: Arc::new(AtomicU64::new(0)),
            loop_revolutions: Arc::new(AtomicU64::new(0)),
            clock: Mutex::new(AudioMasterClock::new(fps)),
            last_error: Mutex::new(None),
            active_child_pid: Mutex::new(None),
            wake_seq: Mutex::new(0),
            wake_cv: Condvar::new(),
        }
    }

    pub(crate) fn lock_active_child_pid(&self) -> MutexGuard<'_, Option<u32>> {
        self.active_child_pid
            .lock()
            .unwrap_or_else(|e| e.into_inner())
    }

    pub(crate) fn clear_active_child_pid(&self) {
        *self.lock_active_child_pid() = None;
    }

    pub(crate) fn active_backend(&self) -> AudioSinkBackend {
        decode_backend(self.active_backend.load(Ordering::SeqCst))
    }

    pub(crate) fn set_active_backend(&self, backend: AudioSinkBackend) {
        self.active_backend
            .store(encode_backend(backend), Ordering::SeqCst);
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
        {
            let pid_guard = self.lock_active_child_pid();
            if let Some(pid) = *pid_guard {
                #[cfg(unix)]
                {
                    if pid > 0 && pid <= i32::MAX as u32 {
                        let pgid = -(pid as i32);
                        let _ = unsafe { kill(pgid, SIGKILL_NUM) };
                        let _ = unsafe { kill(pid as i32, SIGKILL_NUM) };
                    }
                }
                #[cfg(not(unix))]
                {
                    let _ = pid;
                }
            }
        }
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

#[allow(clippy::too_many_arguments)]
fn switch_to_pacat_fallback(
    proc_guard: &mut ChildProcessGuard,
    pw_detail: String,
    prior_pwcat_error: &mut Option<String>,
    bytes_written_to_sink: &mut u64,
    cursor: &mut u64,
    fallback_start_sample: &mut u64,
    fallback_start_frame: &mut u32,
    local_generation: &mut u64,
    anchor_instant: &mut Instant,
    emitted_since_anchor: &mut u64,
    total_out: u64,
    fps: u32,
    total_frames_video: u32,
    shared: &Arc<SharedControl>,
) -> Result<bool, String> {
    proc_guard.shutdown();
    let Some((fb_p, fb_a)) =
        AudioSinkBackend::Pacat.command_spec(PLAYBACK_SAMPLE_RATE, PLAYBACK_CHANNELS)
    else {
        return Err(pw_detail);
    };
    let Some(fb) = ChildProcessGuard::spawn_tracked(fb_p, &fb_a, Arc::clone(shared))
        .map_err(|fb_err| format!("{pw_detail}; fallback {fb_err}"))?
    else {
        return Ok(false);
    };

    *proc_guard = fb;
    shared.set_active_backend(AudioSinkBackend::Pacat);
    *prior_pwcat_error = Some(pw_detail);
    *bytes_written_to_sink = 0;

    let late_seek = shared
        .seek_target_sample
        .swap(NO_PENDING_SEEK, Ordering::SeqCst);
    if late_seek != NO_PENDING_SEEK {
        *fallback_start_sample = late_seek.min(total_out);
        *fallback_start_frame = sample_to_frame(*fallback_start_sample, fps, total_frames_video);
    }

    if let Ok(mut clk) = shared.clock.lock() {
        let (gen, sf, ss, now) = clk.reset_for_pipe_fallback(
            *local_generation,
            *fallback_start_frame,
            *fallback_start_sample,
        );
        *local_generation = gen;
        *fallback_start_frame = sf;
        *fallback_start_sample = ss.min(total_out);
        *anchor_instant = now;
    } else {
        *anchor_instant = Instant::now();
    }

    *cursor = *fallback_start_sample;
    *emitted_since_anchor = 0;
    shared.samples_emitted.store(0, Ordering::SeqCst);
    shared.loop_revolutions.store(0, Ordering::SeqCst);
    shared
        .current_frame
        .store(*fallback_start_frame, Ordering::SeqCst);
    Ok(true)
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn run_feeder_thread(
    backend: AudioSinkBackend,
    custom_cmd: Option<(String, Vec<String>)>,
    source: PlaybackSource,
    start_frame: u32,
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
    let mut prior_pwcat_error: Option<String> = None;
    let mut sink_proc: Option<ChildProcessGuard> = match spawn_initial_sink(
        backend,
        custom_cmd.as_ref(),
        &mut tried_pacat_fallback,
        &mut prior_pwcat_error,
        &shared,
    ) {
        Ok(proc_opt) => proc_opt,
        Err(err_opt) => {
            if let Some(err) = err_opt {
                shared.set_error(Some(err));
            }
            shared.is_playing.store(false, Ordering::SeqCst);
            return;
        }
    };

    let mut cursor = start_sample.min(total_out);
    let mut fallback_start_sample = cursor;
    let mut fallback_start_frame = start_frame;
    let mut chunk_bytes: Vec<u8> = Vec::with_capacity(STREAM_CHUNK_FRAMES * 4);
    let mut local_generation = initial_generation;
    let mut anchor_instant = initial_anchor_instant;
    let mut emitted_since_anchor: u64 = 0;
    let mut bytes_written_to_sink: u64 = 0;

    while !shared.stop_flag.load(Ordering::SeqCst) {
        let pending_seek = shared
            .seek_target_sample
            .swap(NO_PENDING_SEEK, Ordering::SeqCst);
        if pending_seek != NO_PENDING_SEEK {
            cursor = pending_seek.min(total_out);
            fallback_start_sample = cursor;
            emitted_since_anchor = 0;
            if let Ok(clk) = shared.clock.lock() {
                local_generation = clk.generation;
                anchor_instant = clk.clock_anchor_instant;
                fallback_start_frame = clk.stream_start_frame;
            } else {
                anchor_instant = Instant::now();
                fallback_start_frame = sample_to_frame(cursor, fps, total_frames_video);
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
            }
            if let Some(ref mut proc_guard) = sink_proc {
                if !shared.stop_flag.load(Ordering::SeqCst) && bytes_written_to_sink > 0 {
                    let pipe_cap = proc_guard.pipe_capacity_bytes();
                    let within_startup_pipe = bytes_written_to_sink <= pipe_cap;
                    // Allow full kernel pipe buffer (~341ms for 64 KiB) + sink latency
                    // (`pacat --latency-msec=100` / `pw-cat`) + drain margin, waking immediately
                    // on process exit, stop, or seek.
                    let buffered_bytes = bytes_written_to_sink.min(pipe_cap);
                    let pipe_dur =
                        samples_to_duration(buffered_bytes / 4, PLAYBACK_SAMPLE_RATE);
                    let max_wait = pipe_dur + Duration::from_millis(550);
                    match proc_guard.wait_eof_drain(&shared, max_wait) {
                        EofWaitOutcome::Finished | EofWaitOutcome::Stopped => {}
                        EofWaitOutcome::Seeked => {
                            proc_guard.shutdown();
                            if shared.stop_flag.load(Ordering::SeqCst) {
                                break;
                            }
                            let respawned = if let Some((ref prog, ref args)) = custom_cmd {
                                ChildProcessGuard::spawn_tracked(prog, args, Arc::clone(&shared))
                            } else {
                                let cur_backend = shared.active_backend();
                                match cur_backend
                                    .command_spec(PLAYBACK_SAMPLE_RATE, PLAYBACK_CHANNELS)
                                {
                                    Some((p, a)) => {
                                        ChildProcessGuard::spawn_tracked(p, &a, Arc::clone(&shared))
                                    }
                                    None => Err("no active audio sink backend".to_string()),
                                }
                            };
                            match respawned {
                                Ok(Some(fresh)) => {
                                    *proc_guard = fresh;
                                    bytes_written_to_sink = 0;
                                    continue;
                                }
                                Ok(None) => break,
                                Err(err) => {
                                    shared.set_error(Some(err));
                                    break;
                                }
                            }
                        }
                        EofWaitOutcome::Failed(detail) => {
                            if within_startup_pipe && !tried_pacat_fallback {
                                tried_pacat_fallback = true;
                                match switch_to_pacat_fallback(
                                    proc_guard,
                                    detail,
                                    &mut prior_pwcat_error,
                                    &mut bytes_written_to_sink,
                                    &mut cursor,
                                    &mut fallback_start_sample,
                                    &mut fallback_start_frame,
                                    &mut local_generation,
                                    &mut anchor_instant,
                                    &mut emitted_since_anchor,
                                    total_out,
                                    fps,
                                    total_frames_video,
                                    &shared,
                                ) {
                                    Ok(true) => continue,
                                    Ok(false) => break,
                                    Err(combined) => {
                                        shared.set_error(Some(combined));
                                        break;
                                    }
                                }
                            } else {
                                let full_err = if within_startup_pipe {
                                    match prior_pwcat_error.take() {
                                        Some(pw_err) => format!("{pw_err}; fallback {detail}"),
                                        None => detail,
                                    }
                                } else {
                                    detail
                                };
                                shared.set_error(Some(full_err));
                                break;
                            }
                        }
                    }
                }
            }
            break;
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
                    let pipe_cap = proc_guard.pipe_capacity_bytes();
                    let detail = proc_guard.drain_error_detail(Some(&e));
                    if !tried_pacat_fallback && bytes_written_to_sink <= pipe_cap {
                        tried_pacat_fallback = true;
                        match switch_to_pacat_fallback(
                            proc_guard,
                            detail,
                            &mut prior_pwcat_error,
                            &mut bytes_written_to_sink,
                            &mut cursor,
                            &mut fallback_start_sample,
                            &mut fallback_start_frame,
                            &mut local_generation,
                            &mut anchor_instant,
                            &mut emitted_since_anchor,
                            total_out,
                            fps,
                            total_frames_video,
                            &shared,
                        ) {
                            Ok(true) => continue,
                            Ok(false) => break,
                            Err(combined) => {
                                shared.set_error(Some(combined));
                                break;
                            }
                        }
                    }
                    let full_err = if let Some(pw_err) = prior_pwcat_error.take() {
                        if bytes_written_to_sink <= pipe_cap {
                            format!("{pw_err}; fallback {detail}")
                        } else {
                            detail
                        }
                    } else {
                        detail
                    };
                    shared.set_error(Some(full_err));
                }
                break;
            }
            bytes_written_to_sink =
                bytes_written_to_sink.saturating_add(chunk_bytes.len() as u64);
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
