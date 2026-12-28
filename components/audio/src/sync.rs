//! Frame-accurate A/V sync clock and deterministic pure-Rust chapter audio mixer.
//!
//! Pure Layer 0 Rust: reads real WAV files, resamples cleanly with linear interpolation,
//! mixes voice and BGM spans with voice-active ducking and cosine fade-in/out, leaves
//! uncovered regions bit-exact silent (`0.0`), and writes a PCM16 master WAV.

use crate::wav::{read_wav_file, read_wav_frames_f32, read_wav_header, write_wav_pcm16, WavAudio};
use crate::{AudioError, AudioResult};
use serde::{Deserialize, Serialize};
use std::f64::consts::{FRAC_PI_2, PI};
use std::fs::File;
use std::path::{Path, PathBuf};

const VOICE_ACTIVITY_RMS_THRESHOLD: f64 = 0.005;
const DUCK_ATTACK_TAU_SEC: f64 = 0.005;
const DUCK_RELEASE_TAU_SEC: f64 = 0.040;

/// Frame-accurate A/V playback synchronization clock.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct AudioSyncClock {
    pub fps: f64,
    pub sample_rate: u32,
    pub video_frame: u64,
    pub audio_sample: u64,
    pub elapsed_ms: f64,
}

impl AudioSyncClock {
    /// Construct a new sync clock anchored at frame 0 / sample 0.
    pub fn new(fps: f64, sample_rate: u32) -> AudioResult<Self> {
        if !fps.is_finite() || fps <= 0.0 {
            return Err(AudioError::InvalidConfig(format!(
                "fps must be finite and > 0, got {fps}"
            )));
        }
        if sample_rate == 0 {
            return Err(AudioError::InvalidConfig(
                "sample_rate must be > 0".to_string(),
            ));
        }
        Ok(Self {
            fps,
            sample_rate,
            video_frame: 0,
            audio_sample: 0,
            elapsed_ms: 0.0,
        })
    }

    /// Reset playback position back to 0.
    pub fn reset(&mut self) {
        self.video_frame = 0;
        self.audio_sample = 0;
        self.elapsed_ms = 0.0;
    }

    /// Advance the clock by `delta_ms` milliseconds and update video frame + audio sample indices.
    pub fn advance_ms(&mut self, delta_ms: f64) {
        if !delta_ms.is_finite() {
            return;
        }
        self.elapsed_ms = (self.elapsed_ms + delta_ms).max(0.0);
        self.video_frame = Self::frame_for_elapsed_ms(self.elapsed_ms, self.fps);
        self.audio_sample =
            ((self.elapsed_ms * (self.sample_rate as f64)) / 1000.0).round().max(0.0) as u64;
    }

    /// Seek directly to an exact video frame index, aligning elapsed time and audio sample index.
    pub fn seek_frame(&mut self, frame: u64) {
        self.video_frame = frame;
        self.elapsed_ms = (frame as f64) * 1000.0 / self.fps;
        self.audio_sample = Self::audio_sample_for_frame(frame, self.fps, self.sample_rate);
    }

    /// Seek directly to an elapsed timestamp in milliseconds.
    pub fn seek_ms(&mut self, elapsed_ms: f64) {
        let clamped = if elapsed_ms.is_finite() {
            elapsed_ms.max(0.0)
        } else {
            0.0
        };
        self.elapsed_ms = clamped;
        self.video_frame = Self::frame_for_elapsed_ms(clamped, self.fps);
        self.audio_sample =
            ((clamped * (self.sample_rate as f64)) / 1000.0).round().max(0.0) as u64;
    }

    /// Current signed A/V drift in video frames (`video_frame - audio_frame`).
    pub fn current_drift_frames(&self) -> f64 {
        Self::drift_frames(self.video_frame, self.audio_sample, self.fps, self.sample_rate)
    }

    /// Compute the video frame index for an elapsed duration in milliseconds at `fps`.
    /// Uses a small `1e-9` epsilon so exact rational frame boundaries (`k * 1000.0 / fps`)
    /// never suffer IEEE-754 under-flooring.
    pub fn frame_for_elapsed_ms(elapsed_ms: f64, fps: f64) -> u64 {
        if !elapsed_ms.is_finite() || !fps.is_finite() || elapsed_ms <= 0.0 || fps <= 0.0 {
            return 0;
        }
        ((elapsed_ms * fps) / 1000.0 + 1e-9).floor().max(0.0) as u64
    }

    /// Compute the exact audio sample index corresponding to `frame` at `fps` and `sample_rate`.
    pub fn audio_sample_for_frame(frame: u64, fps: f64, sample_rate: u32) -> u64 {
        if !fps.is_finite() || fps <= 0.0 || sample_rate == 0 {
            return 0;
        }
        ((frame as f64) * (sample_rate as f64) / fps)
            .round()
            .max(0.0) as u64
    }

    /// Compute signed A/V sync drift in video frames: `video_frame - (audio_sample / sample_rate) * fps`.
    pub fn drift_frames(video_frame: u64, audio_sample: u64, fps: f64, sample_rate: u32) -> f64 {
        if !fps.is_finite() || fps <= 0.0 || sample_rate == 0 {
            return 0.0;
        }
        let audio_frame = (audio_sample as f64) * fps / (sample_rate as f64);
        (video_frame as f64) - audio_frame
    }
}

/// Free-function alias for [`AudioSyncClock::frame_for_elapsed_ms`].
pub fn frame_for_elapsed_ms(elapsed_ms: f64, fps: f64) -> u64 {
    AudioSyncClock::frame_for_elapsed_ms(elapsed_ms, fps)
}

/// Free-function alias for [`AudioSyncClock::audio_sample_for_frame`].
pub fn audio_sample_for_frame(frame: u64, fps: f64, sample_rate: u32) -> u64 {
    AudioSyncClock::audio_sample_for_frame(frame, fps, sample_rate)
}

/// Free-function alias for [`AudioSyncClock::drift_frames`].
pub fn drift_frames(video_frame: u64, audio_sample: u64, fps: f64, sample_rate: u32) -> f64 {
    AudioSyncClock::drift_frames(video_frame, audio_sample, fps, sample_rate)
}

/// Explicit BGM digital silence window (e.g. during God's speech) with raised-cosine
/// fade-out immediately before `start_ms` and raised-cosine fade-in immediately after `end_ms`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct BgmMuteWindow {
    pub start_ms: u64,
    pub end_ms: u64,
    pub fade_out_ms: u32,
    pub fade_in_ms: u32,
}

/// Scheduled BGM placement span on a chapter audio timeline.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct BgmMixSpan {
    pub audio_path: PathBuf,
    pub start_sec: f64,
    pub end_sec: f64,
    pub source_in_ms: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source_out_ms: Option<u64>,
    pub gain_db: f32,
    pub duck_db: f32,
    pub fade_in_ms: u32,
    pub fade_out_ms: u32,
    #[serde(default)]
    pub loop_audio: bool,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub mute_windows: Vec<BgmMuteWindow>,
}

impl BgmMixSpan {
    /// Construct a `BgmMixSpan` with default `source_out_ms: None`, `loop_audio: false`,
    /// and empty `mute_windows`.
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        audio_path: PathBuf,
        start_sec: f64,
        end_sec: f64,
        source_in_ms: u64,
        gain_db: f32,
        duck_db: f32,
        fade_in_ms: u32,
        fade_out_ms: u32,
    ) -> Self {
        Self {
            audio_path,
            start_sec,
            end_sec,
            source_in_ms,
            source_out_ms: None,
            gain_db,
            duck_db,
            fade_in_ms,
            fade_out_ms,
            loop_audio: false,
            mute_windows: Vec::new(),
        }
    }
}

/// Scheduled voice cue placement on a chapter audio timeline.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct VoiceMixSpan {
    pub audio_path: PathBuf,
    pub start_sec: f64,
}

fn db_to_linear(db: f32) -> f32 {
    10.0_f32.powf(db / 20.0)
}

/// Convert `src` to `target_channels` (1 or 2) and `target_sr` via linear interpolation.
fn resample_and_conform(src: &WavAudio, target_sr: u32, target_channels: usize) -> Vec<f32> {
    let src_frames = src.frame_count();
    let src_ch = src.channels as usize;
    if src_frames == 0 || src_ch == 0 || src.sample_rate == 0 {
        return Vec::new();
    }

    let sample_at = |frame_idx: usize, ch: usize| -> f32 {
        let base = frame_idx * src_ch;
        if src_ch == target_channels {
            src.samples[base + ch]
        } else if src_ch == 1 {
            src.samples[base]
        } else if target_channels == 1 {
            let mut sum = 0.0f32;
            for c in 0..src_ch {
                sum += src.samples[base + c];
            }
            sum / (src_ch as f32)
        } else {
            // Stereo target from >=2 channels
            src.samples[base + ch.min(src_ch - 1)]
        }
    };

    if src.sample_rate == target_sr {
        let mut out = Vec::with_capacity(src_frames * target_channels);
        for f in 0..src_frames {
            for c in 0..target_channels {
                out.push(sample_at(f, c));
            }
        }
        return out;
    }

    let ratio = (src.sample_rate as f64) / (target_sr as f64);
    let dst_frames = (((src_frames as f64) * (target_sr as f64)) / (src.sample_rate as f64))
        .round()
        .max(1.0) as usize;
    let mut out = Vec::with_capacity(dst_frames * target_channels);
    for df in 0..dst_frames {
        let pos = (df as f64) * ratio;
        let idx0 = (pos.floor() as usize).min(src_frames - 1);
        let idx1 = (idx0 + 1).min(src_frames - 1);
        let frac = (pos - (idx0 as f64)) as f32;
        for c in 0..target_channels {
            let s0 = sample_at(idx0, c);
            let s1 = sample_at(idx1, c);
            out.push(s0 + (s1 - s0) * frac);
        }
    }
    out
}

/// Compute a smooth per-frame voice-activity ducking envelope in `[0.0, 1.0]`.
fn compute_voice_duck_envelope(
    voice_mix: &[f32],
    channels: usize,
    total_frames: usize,
    sample_rate: u32,
) -> Vec<f32> {
    if total_frames == 0 || channels == 0 {
        return Vec::new();
    }
    let block_frames = ((sample_rate as usize) / 100).max(1); // 10 ms RMS blocks
    let mut raw_active = vec![0.0_f32; total_frames];

    let mut start = 0usize;
    while start < total_frames {
        let end = (start + block_frames).min(total_frames);
        let mut sum_sq = 0.0_f64;
        let mut count = 0usize;
        for f in start..end {
            let base = f * channels;
            for c in 0..channels {
                let s = voice_mix[base + c] as f64;
                sum_sq += s * s;
                count += 1;
            }
        }
        let rms = if count > 0 {
            (sum_sq / (count as f64)).sqrt()
        } else {
            0.0
        };
        if rms >= VOICE_ACTIVITY_RMS_THRESHOLD {
            for v in &mut raw_active[start..end] {
                *v = 1.0;
            }
        }
        start = end;
    }

    let sr_f = sample_rate as f64;
    let attack_alpha = (1.0 - (-1.0 / (DUCK_ATTACK_TAU_SEC * sr_f)).exp()) as f32;
    let release_alpha = (1.0 - (-1.0 / (DUCK_RELEASE_TAU_SEC * sr_f)).exp()) as f32;

    let mut env = vec![0.0_f32; total_frames];
    let mut cur = 0.0_f32;
    for (i, &target) in raw_active.iter().enumerate() {
        let alpha = if target > cur {
            attack_alpha
        } else {
            release_alpha
        };
        cur += alpha * (target - cur);
        env[i] = cur.clamp(0.0, 1.0);
    }
    env
}

/// Compute exact mute-window gain multiplier in `[0.0, 1.0]` at output frame `dst_f`:
/// - Inside `[win.start_ms, win.end_ms]`: exact `0.0` (true digital silence, zero bleed).
/// - Immediately before `win.start_ms`: smooth raised-cosine fade-out over `fade_out_ms`.
/// - Immediately after `win.end_ms`: smooth raised-cosine fade-in over `fade_in_ms`.
fn compute_mute_window_gain(dst_f: usize, sample_rate: u32, windows: &[BgmMuteWindow]) -> f32 {
    if windows.is_empty() {
        return 1.0;
    }
    let sr = sample_rate as f64;
    let mut gain = 1.0_f32;
    for w in windows {
        if w.end_ms <= w.start_ms {
            continue;
        }
        let start_f = ((w.start_ms as f64) * sr / 1000.0).floor() as usize;
        let end_f = ((w.end_ms as f64) * sr / 1000.0).ceil() as usize;
        if dst_f >= start_f && dst_f <= end_f {
            return 0.0;
        }
        if dst_f < start_f {
            let fo = (((w.fade_out_ms as f64) * sr) / 1000.0).round() as usize;
            if fo > 0 {
                let fo_start = start_f.saturating_sub(fo);
                if dst_f >= fo_start {
                    let frac = ((dst_f - fo_start) as f64) / (fo as f64);
                    let g = (0.5 * (1.0 + (PI * frac).cos())) as f32;
                    gain = gain.min(g);
                }
            }
        } else {
            let fi = (((w.fade_in_ms as f64) * sr) / 1000.0).round() as usize;
            if fi > 0 {
                let rel = dst_f - end_f;
                if rel < fi {
                    let frac = (rel as f64) / (fi as f64);
                    let g = (0.5 * (1.0 - (PI * frac).cos())) as f32;
                    gain = gain.min(g);
                }
            }
        }
    }
    gain.clamp(0.0, 1.0)
}

/// Sample a conformed BGM buffer at `pos` with seamless equal-power raised-cosine loop crossfade.
#[inline]
fn sample_looped_bgm(
    conformed: &[f32],
    src_total_frames: usize,
    out_channels: usize,
    pos: usize,
    xfade_frames: usize,
    ch: usize,
) -> f32 {
    if xfade_frames == 0 || src_total_frames <= xfade_frames {
        return conformed[(pos % src_total_frames) * out_channels + ch];
    }
    let period = src_total_frames - xfade_frames;
    if pos < period {
        return conformed[pos * out_channels + ch];
    }
    let u = (pos - period) % period;
    if u < xfade_frames {
        let frac = (u as f64) / (xfade_frames as f64);
        let w_in = (0.5 * (1.0 - (PI * frac).cos())).sqrt() as f32;
        let w_out = (0.5 * (1.0 + (PI * frac).cos())).sqrt() as f32;
        let tail = conformed[(period + u) * out_channels + ch];
        let head = conformed[u * out_channels + ch];
        tail * w_out + head * w_in
    } else {
        conformed[u * out_channels + ch]
    }
}

/// Read only the bounded source excerpt `[source_in_ms, needed_end_ms)` when `loop_audio` is
/// false, avoiding loading multi-minute BGM WAVs into RAM for short piece or shot previews.
fn read_bgm_span_excerpt(b: &BgmMixSpan) -> AudioResult<(WavAudio, bool)> {
    if b.loop_audio {
        return Ok((read_wav_file(&b.audio_path)?, false));
    }
    let header = read_wav_header(&b.audio_path)?;
    if header.sample_rate == 0 || header.channels == 0 || header.total_frames == 0 {
        return Ok((
            WavAudio {
                sample_rate: header.sample_rate.max(1),
                channels: header.channels.max(1),
                samples: Vec::new(),
            },
            true,
        ));
    }
    let src_sr = header.sample_rate as f64;
    let in_f = (((b.source_in_ms as f64) / 1000.0) * src_sr)
        .round()
        .max(0.0) as u64;
    let span_ms = if b.end_sec > b.start_sec {
        Some(((b.end_sec - b.start_sec) * 1000.0).ceil() as u64 + 50)
    } else {
        None
    };
    let max_end_ms = match (b.source_out_ms, span_ms) {
        (Some(out_ms), Some(sm)) => out_ms.min(b.source_in_ms.saturating_add(sm)),
        (Some(out_ms), None) => out_ms,
        (None, Some(sm)) => b.source_in_ms.saturating_add(sm),
        (None, None) => return Ok((read_wav_file(&b.audio_path)?, false)),
    };
    let out_f = ((((max_end_ms as f64) / 1000.0) * src_sr)
        .round()
        .max(0.0) as u64)
        .min(header.total_frames);
    if in_f >= out_f {
        return Ok((
            WavAudio {
                sample_rate: header.sample_rate,
                channels: header.channels,
                samples: Vec::new(),
            },
            true,
        ));
    }
    let total_need = (out_f - in_f) as usize;
    let ch = header.channels as usize;
    let path_label = b.audio_path.display().to_string();
    let mut file = File::open(&b.audio_path).map_err(|source| AudioError::Io {
        path: path_label.clone(),
        source,
    })?;
    let mut samples = Vec::with_capacity(total_need * ch);
    let mut raw_buf = Vec::with_capacity(8192 * header.bytes_per_frame());
    let mut f32_buf = Vec::with_capacity(8192 * ch);
    let mut cursor = in_f;
    while cursor < out_f {
        let want = ((out_f - cursor) as usize).min(8192);
        let n = read_wav_frames_f32(&mut file, &path_label, &header, cursor, want, &mut raw_buf, &mut f32_buf)?;
        if n == 0 {
            break;
        }
        samples.extend_from_slice(&f32_buf[..n * ch]);
        cursor += n as u64;
    }
    Ok((
        WavAudio {
            sample_rate: header.sample_rate,
            channels: header.channels,
            samples,
        },
        true,
    ))
}

/// Internal deterministic mixer returning `(out_channels, voice_mix, bgm_mix)`.
fn mix_chapter_tracks(
    total_duration_sec: f64,
    sample_rate: u32,
    voices: &[VoiceMixSpan],
    bgms: &[BgmMixSpan],
) -> AudioResult<(usize, Vec<f32>, Vec<f32>)> {
    if sample_rate == 0 {
        return Err(AudioError::InvalidConfig(
            "sample_rate must be > 0".to_string(),
        ));
    }
    if !total_duration_sec.is_finite() || total_duration_sec <= 0.0 {
        return Err(AudioError::InvalidConfig(format!(
            "total_duration_sec must be finite and > 0, got {total_duration_sec}"
        )));
    }

    let total_frames = ((total_duration_sec * (sample_rate as f64)).round() as usize).max(1);

    // Load all real WAV inputs upfront so we can determine mono vs stereo cleanly.
    let mut loaded_voices: Vec<(usize, WavAudio)> = Vec::with_capacity(voices.len());
    let mut any_stereo = false;
    for v in voices {
        if !v.start_sec.is_finite() || v.start_sec < 0.0 {
            return Err(AudioError::InvalidConfig(format!(
                "invalid VoiceMixSpan start_sec: {}",
                v.start_sec
            )));
        }
        let wav = read_wav_file(&v.audio_path)?;
        if wav.channels >= 2 {
            any_stereo = true;
        }
        let start_frame = (v.start_sec * (sample_rate as f64)).round().max(0.0) as usize;
        loaded_voices.push((start_frame, wav));
    }

    let mut loaded_bgms: Vec<(&BgmMixSpan, WavAudio, bool)> = Vec::with_capacity(bgms.len());
    for b in bgms {
        if !b.start_sec.is_finite()
            || !b.end_sec.is_finite()
            || b.start_sec < 0.0
            || b.end_sec < b.start_sec
        {
            return Err(AudioError::InvalidConfig(format!(
                "invalid BgmMixSpan range [{}, {}]",
                b.start_sec, b.end_sec
            )));
        }
        if let Some(out_ms) = b.source_out_ms {
            if out_ms <= b.source_in_ms {
                return Err(AudioError::InvalidConfig(format!(
                    "invalid BgmMixSpan source_out_ms ({out_ms}) <= source_in_ms ({})",
                    b.source_in_ms
                )));
            }
        }
        let (wav, already_trimmed) = read_bgm_span_excerpt(b)?;
        if wav.channels >= 2 {
            any_stereo = true;
        }
        loaded_bgms.push((b, wav, already_trimmed));
    }

    let out_channels: usize = if any_stereo { 2 } else { 1 };
    let total_samples = total_frames * out_channels;

    // 1. Mix all voice tracks into voice_mix
    let mut voice_mix = vec![0.0_f32; total_samples];
    for (start_frame, wav) in &loaded_voices {
        if *start_frame >= total_frames {
            continue;
        }
        let conformed = resample_and_conform(wav, sample_rate, out_channels);
        let clip_frames = conformed.len() / out_channels;
        let copy_frames = clip_frames.min(total_frames - *start_frame);
        for f in 0..copy_frames {
            let dst_base = (*start_frame + f) * out_channels;
            let src_base = f * out_channels;
            for c in 0..out_channels {
                voice_mix[dst_base + c] += conformed[src_base + c];
            }
        }
    }

    // 2. Compute smooth voice-activity ducking envelope
    let duck_env = compute_voice_duck_envelope(&voice_mix, out_channels, total_frames, sample_rate);

    // 3. Prepare BGM spans (applying source_in_ms..source_out_ms excerpt trimming) so we can
    //    detect overlapping piece transitions and apply equal-power crossfades cleanly.
    struct PreparedBgm<'a> {
        span: &'a BgmMixSpan,
        conformed: Vec<f32>,
        src_total_frames: usize,
        src_offset: usize,
        dst_start: usize,
        render_frames: usize,
    }

    let sr_f = sample_rate as f64;
    let mut prepared: Vec<PreparedBgm<'_>> = Vec::with_capacity(loaded_bgms.len());
    for (span, wav, already_trimmed) in &loaded_bgms {
        let eff_end_sec = if span.end_sec <= span.start_sec {
            if let Some(out_ms) = span.source_out_ms {
                span.start_sec + ((out_ms - span.source_in_ms) as f64) / 1000.0
            } else {
                span.end_sec
            }
        } else {
            span.end_sec
        };

        let dst_start = ((span.start_sec * sr_f).round().max(0.0) as usize).min(total_frames);
        let dst_end = ((eff_end_sec * sr_f).round().max(0.0) as usize).min(total_frames);
        if dst_end <= dst_start {
            continue;
        }
        let span_frames = dst_end - dst_start;
        let conformed = resample_and_conform(wav, sample_rate, out_channels);
        let full_src_frames = conformed.len() / out_channels;
        if full_src_frames == 0 {
            continue;
        }

        let (buf, src_total_frames, src_offset) = if *already_trimmed {
            (conformed, full_src_frames, 0usize)
        } else if let Some(out_ms) = span.source_out_ms {
            let in_f = (((span.source_in_ms as f64) / 1000.0) * sr_f).round() as usize;
            let out_f =
                ((((out_ms as f64) / 1000.0) * sr_f).round() as usize).min(full_src_frames);
            if in_f >= out_f {
                continue;
            }
            let sliced = conformed[in_f * out_channels..out_f * out_channels].to_vec();
            (sliced, out_f - in_f, 0usize)
        } else {
            let raw_src_offset = (((span.source_in_ms as f64) / 1000.0) * sr_f).round() as usize;
            let offset = if span.loop_audio {
                raw_src_offset % full_src_frames
            } else if raw_src_offset >= full_src_frames {
                continue;
            } else {
                raw_src_offset
            };
            (conformed, full_src_frames, offset)
        };

        let render_frames = if span.loop_audio {
            span_frames
        } else {
            (src_total_frames - src_offset).min(span_frames)
        };
        if render_frames == 0 {
            continue;
        }
        prepared.push(PreparedBgm {
            span,
            conformed: buf,
            src_total_frames,
            src_offset,
            dst_start,
            render_frames,
        });
    }

    // Detect pairwise overlaps (a_start < b_start < a_end <= b_end) for equal-power crossfades.
    let mut incoming_xfades: Vec<Option<(usize, usize)>> = vec![None; prepared.len()];
    let mut outgoing_xfades: Vec<Option<(usize, usize)>> = vec![None; prepared.len()];
    let mut order: Vec<usize> = (0..prepared.len()).collect();
    order.sort_by_key(|&i| (prepared[i].dst_start, prepared[i].dst_start + prepared[i].render_frames, i));
    for pos_a in 0..order.len() {
        let idx_a = order[pos_a];
        let a_start = prepared[idx_a].dst_start;
        let a_end = a_start + prepared[idx_a].render_frames;
        for &idx_b in &order[(pos_a + 1)..] {
            let b_start = prepared[idx_b].dst_start;
            let b_end = b_start + prepared[idx_b].render_frames;
            if b_start >= a_end {
                break;
            }
            if a_start < b_start && b_start < a_end && a_end <= b_end {
                if outgoing_xfades[idx_a].is_none() && incoming_xfades[idx_b].is_none() {
                    outgoing_xfades[idx_a] = Some((b_start, a_end));
                    incoming_xfades[idx_b] = Some((b_start, a_end));
                    break;
                }
            }
        }
    }

    // 4. Mix BGM spans with gain_db, voice-active duck_db, source trim, equal-power overlap
    //    crossfade, seamless looping, raised-cosine fades, and exact digital silence mute windows.
    let mut bgm_mix = vec![0.0_f32; total_samples];
    for (idx, item) in prepared.iter().enumerate() {
        let span = item.span;
        let fade_in_frames = (((span.fade_in_ms as f64) / 1000.0) * sr_f).round() as usize;
        let fade_out_frames = (((span.fade_out_ms as f64) / 1000.0) * sr_f).round() as usize;
        let base_gain = db_to_linear(span.gain_db);
        let duck_atten_db = if span.duck_db > 0.0 {
            -span.duck_db
        } else {
            span.duck_db
        };
        let loop_xfade_frames = if span.loop_audio {
            (((sample_rate as usize) * 80) / 1000).min(item.src_total_frames / 4)
        } else {
            0
        };
        let in_xfade = incoming_xfades[idx];
        let out_xfade = outgoing_xfades[idx];

        for rel in 0..item.render_frames {
            let dst_f = item.dst_start + rel;
            let mute_gain = compute_mute_window_gain(dst_f, sample_rate, &span.mute_windows);
            if mute_gain == 0.0 {
                continue;
            }

            let fade_in = if let Some((ov_s, ov_e)) = in_xfade {
                if dst_f >= ov_s && dst_f < ov_e {
                    let t = ((dst_f - ov_s) as f64) / ((ov_e - ov_s).max(1) as f64);
                    (t * FRAC_PI_2).sin() as f32
                } else {
                    1.0
                }
            } else if fade_in_frames > 0 && rel < fade_in_frames {
                (0.5 * (1.0 - (PI * (rel as f64) / (fade_in_frames as f64)).cos())) as f32
            } else {
                1.0
            };

            let rem = item.render_frames - 1 - rel;
            let fade_out = if let Some((ov_s, ov_e)) = out_xfade {
                if dst_f >= ov_s && dst_f < ov_e {
                    let t = ((dst_f - ov_s) as f64) / ((ov_e - ov_s).max(1) as f64);
                    (t * FRAC_PI_2).cos() as f32
                } else {
                    1.0
                }
            } else if fade_out_frames > 0 && rem < fade_out_frames {
                (0.5 * (1.0 - (PI * (rem as f64) / (fade_out_frames as f64)).cos())) as f32
            } else {
                1.0
            };

            let duck_gain = db_to_linear(duck_atten_db * duck_env[dst_f]);
            let gain = base_gain * duck_gain * fade_in * fade_out * mute_gain;

            let dst_base = dst_f * out_channels;
            let pos = item.src_offset + rel;
            if span.loop_audio {
                for c in 0..out_channels {
                    let s = sample_looped_bgm(
                        &item.conformed,
                        item.src_total_frames,
                        out_channels,
                        pos,
                        loop_xfade_frames,
                        c,
                    );
                    bgm_mix[dst_base + c] += s * gain;
                }
            } else {
                let src_base = pos * out_channels;
                for c in 0..out_channels {
                    bgm_mix[dst_base + c] += item.conformed[src_base + c] * gain;
                }
            }
        }
    }

    Ok((out_channels, voice_mix, bgm_mix))
}

/// Deterministically mix real voice and BGM WAV spans into a chapter master WAV:
/// - Reads WAV files via [`read_wav_file`] and resamples cleanly to `sample_rate`.
/// - Applies voice-active ducking (`duck_db`), base gain (`gain_db`), seamless crossfaded
///   looping (`loop_audio`), raised-cosine `fade_in_ms`/`fade_out_ms`, and exact `0.0` digital
///   silence inside every `mute_windows` interval.
/// - Preserves strict `0.0` silence in uncovered regions (silence gaps).
/// - Writes the final master mix as PCM16 WAV via [`write_wav_pcm16`].
pub fn build_chapter_audio_mix_wav(
    total_duration_sec: f64,
    sample_rate: u32,
    voices: &[VoiceMixSpan],
    bgms: &[BgmMixSpan],
    out_wav: &Path,
) -> AudioResult<WavAudio> {
    let (out_channels, voice_mix, bgm_mix) =
        mix_chapter_tracks(total_duration_sec, sample_rate, voices, bgms)?;

    let total_samples = voice_mix.len();
    let mut master_samples = Vec::with_capacity(total_samples);
    for i in 0..total_samples {
        let v = (voice_mix[i] + bgm_mix[i]).clamp(-1.0, 1.0);
        master_samples.push(v);
    }

    let mixed = WavAudio {
        sample_rate,
        channels: out_channels as u16,
        samples: master_samples,
    };
    write_wav_pcm16(out_wav, &mixed)?;
    Ok(mixed)
}

/// Render ONLY the processed BGM track (with identical voice-driven ducking, seamless looping,
/// fades, and exact digital silence mute windows, excluding voice samples) to a PCM16 WAV.
/// Useful for inspecting isolated BGM silence (`max_abs == 0.0`, `RMS == 0.0`) during God's speech.
pub fn render_bgm_track_only_wav(
    total_duration_sec: f64,
    sample_rate: u32,
    voices: &[VoiceMixSpan],
    bgms: &[BgmMixSpan],
    out_wav: &Path,
) -> AudioResult<WavAudio> {
    let (out_channels, _voice_mix, bgm_mix) =
        mix_chapter_tracks(total_duration_sec, sample_rate, voices, bgms)?;

    let samples: Vec<f32> = bgm_mix.into_iter().map(|s| s.clamp(-1.0, 1.0)).collect();
    let bgm_only = WavAudio {
        sample_rate,
        channels: out_channels as u16,
        samples,
    };
    write_wav_pcm16(out_wav, &bgm_only)?;
    Ok(bgm_only)
}
