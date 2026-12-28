//! VAD + ForcedAligner Audio Silence Floor Gating (Input Lip-Gating).
//!
//! Enforces a zeroed **WAV audio silence floor** on input audio before lip-sync rendering by:
//! 1. Resolving active speech intervals from ForcedAligner spans (and/or energy VAD).
//! 2. Applying a smooth 100-150 ms raised-cosine fade-out mask at every speech release boundary.
//! 3. Hard-clamping all non-speech WAV samples outside active+fade spans to exact `0.0_f32`.
//!
//! Note: `apply_silence_lip_gating` and `measure_silence_chatter` verify only the **WAV audio
//! silence floor** (input gating). Visual video lip-motion verification during silence requires
//! separate mouth-ROI inspection on rendered video frames.

use crate::metrics::frame_rms_db;
use crate::wav::WavAudio;
use crate::{AudioError, AudioResult};
use serde::{Deserialize, Serialize};
use std::f64::consts::PI;

pub const MIN_FADE_MS: f64 = 100.0;
pub const MAX_FADE_MS: f64 = 150.0;
pub const DEFAULT_FADE_MS: f64 = 120.0;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TimeInterval {
    pub start_sec: f64,
    pub end_sec: f64,
    #[serde(default)]
    pub label: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct LipGateConfig {
    /// Raised-cosine fade-out duration in milliseconds (must lie in [100.0, 150.0]).
    pub fade_out_ms: f64,
    /// Short raised-cosine fade-in duration in milliseconds at speech onset (default 15 ms).
    pub fade_in_ms: f64,
    /// Energy VAD floor in dBFS when deriving speech intervals without aligner spans.
    pub vad_threshold_db: f64,
    /// Merge adjacent active intervals separated by gaps shorter than this duration (ms).
    pub min_silence_gap_ms: f64,
}

impl Default for LipGateConfig {
    fn default() -> Self {
        Self {
            fade_out_ms: DEFAULT_FADE_MS,
            fade_in_ms: 15.0,
            vad_threshold_db: -42.0,
            min_silence_gap_ms: 120.0,
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct LipGateResult {
    pub gated_audio: WavAudio,
    pub active_intervals: Vec<TimeInterval>,
    pub silence_intervals: Vec<TimeInterval>,
    pub clamped_frames: usize,
    /// Maximum absolute WAV sample value across all strict silence intervals (must be `0.0`).
    pub silence_peak_abs: f32,
    /// Fraction of strict silence WAV frames with amplitude > 0.0 (must be `0.0` for audio silence floor).
    pub silence_chatter_ratio: f64,
}

/// Apply VAD + ForcedAligner audio silence floor gating to `audio`.
///
/// - When `forced_align_spans` is non-empty, those intervals define the authoritative speech spans.
/// - When `forced_align_spans` is empty, 20 ms energy VAD derives active speech intervals.
/// - Every active span fades out smoothly via raised-cosine over `fade_out_ms` (100-150 ms).
/// - All WAV samples strictly outside active + fade windows are hard-clamped to exact `0.0_f32`.
///
/// This verifies the **WAV audio silence floor** (input gating) only; visual video mouth-ROI
/// lip motion must be measured separately on rendered video frames.
pub fn apply_silence_lip_gating(
    audio: &WavAudio,
    forced_align_spans: &[TimeInterval],
    cfg: &LipGateConfig,
) -> AudioResult<LipGateResult> {
    if audio.sample_rate == 0 || audio.channels == 0 {
        return Err(AudioError::InvalidConfig(
            "audio must have non-zero sample_rate and channels".to_string(),
        ));
    }
    if !(MIN_FADE_MS..=MAX_FADE_MS).contains(&cfg.fade_out_ms) {
        return Err(AudioError::InvalidConfig(format!(
            "fade_out_ms ({:.1}) must be within [{:.1}, {:.1}] ms",
            cfg.fade_out_ms, MIN_FADE_MS, MAX_FADE_MS
        )));
    }
    if cfg.fade_in_ms < 0.0 || cfg.fade_in_ms > 50.0 {
        return Err(AudioError::InvalidConfig(format!(
            "fade_in_ms ({:.1}) must be within [0.0, 50.0] ms",
            cfg.fade_in_ms
        )));
    }

    let dur = audio.duration_sec();
    let total_frames = audio.frame_count();
    let sr = audio.sample_rate as f64;
    let ch = audio.channels as usize;

    let raw_active = if forced_align_spans.is_empty() {
        derive_vad_intervals(audio, cfg.vad_threshold_db)
    } else {
        forced_align_spans
            .iter()
            .filter(|iv| iv.end_sec > iv.start_sec)
            .map(|iv| TimeInterval {
                start_sec: iv.start_sec.clamp(0.0, dur),
                end_sec: iv.end_sec.clamp(0.0, dur),
                label: iv.label.clone(),
            })
            .filter(|iv| iv.end_sec > iv.start_sec)
            .collect()
    };

    let active_intervals = merge_intervals(raw_active, cfg.min_silence_gap_ms / 1000.0);

    // Build per-frame envelope mask initialized to exact 0.0 (hard silence clamp).
    let fade_out_frames = ((cfg.fade_out_ms / 1000.0) * sr).round() as usize;
    let fade_in_frames = ((cfg.fade_in_ms / 1000.0) * sr).round() as usize;
    let mut mask = vec![0.0_f64; total_frames];

    for iv in &active_intervals {
        let s_frame = ((iv.start_sec * sr).floor() as usize).min(total_frames);
        let e_frame = ((iv.end_sec * sr).ceil() as usize).min(total_frames);
        if e_frame <= s_frame {
            continue;
        }

        // Raised-cosine fade-in at onset
        let fi_end = (s_frame + fade_in_frames).min(e_frame);
        for f in s_frame..fi_end {
            let t = ((f - s_frame) as f64) / (fade_in_frames.max(1) as f64);
            let gain = 0.5 * (1.0 - (PI * t).cos());
            if gain > mask[f] {
                mask[f] = gain;
            }
        }
        // Full pass inside active speech
        for m in &mut mask[fi_end..e_frame] {
            *m = 1.0;
        }
        // Raised-cosine fade-out after speech end (100-150 ms)
        let fo_end = (e_frame + fade_out_frames).min(total_frames);
        for f in e_frame..fo_end {
            let t = ((f - e_frame + 1) as f64) / ((fade_out_frames + 1) as f64);
            let gain = 0.5 * (1.0 + (PI * t).cos());
            if gain > mask[f] {
                mask[f] = gain;
            }
        }
    }

    // Apply mask with hard-clamp to exact 0.0_f32 wherever mask == 0.0.
    let mut out_samples = Vec::with_capacity(audio.samples.len());
    let mut clamped_frames = 0usize;
    for f in 0..total_frames {
        let g = mask[f];
        let base = f * ch;
        if g <= 0.0 {
            clamped_frames += 1;
            for _ in 0..ch {
                out_samples.push(0.0_f32);
            }
        } else {
            let gf = g as f32;
            for c in 0..ch {
                out_samples.push(audio.samples[base + c] * gf);
            }
        }
    }

    let gated_audio = WavAudio {
        sample_rate: audio.sample_rate,
        channels: audio.channels,
        samples: out_samples,
    };

    // Strict silence intervals are regions outside [start_sec, end_sec + fade_out_sec].
    let fade_out_sec = cfg.fade_out_ms / 1000.0;
    let silence_intervals = compute_strict_silence_intervals(&active_intervals, dur, fade_out_sec);
    let (silence_peak_abs, silence_chatter_ratio) =
        measure_silence_chatter(&gated_audio, &silence_intervals, 0.0);

    Ok(LipGateResult {
        gated_audio,
        active_intervals,
        silence_intervals,
        clamped_frames,
        silence_peak_abs,
        silence_chatter_ratio,
    })
}

/// Measure WAV audio silence floor (peak absolute sample amplitude and fraction of non-silent
/// WAV frames) inside `silence_intervals`.
///
/// Verifies input WAV silence floor only; does NOT measure visual video mouth-ROI lip motion.
pub fn measure_silence_chatter(
    audio: &WavAudio,
    silence_intervals: &[TimeInterval],
    tolerance_abs: f32,
) -> (f32, f64) {
    let total_frames = audio.frame_count();
    let ch = audio.channels as usize;
    let sr = audio.sample_rate as f64;
    if total_frames == 0 || ch == 0 || sr <= 0.0 {
        return (0.0, 0.0);
    }

    let mut peak = 0.0_f32;
    let mut checked = 0usize;
    let mut non_zero = 0usize;

    for iv in silence_intervals {
        let s = ((iv.start_sec * sr).ceil() as usize).min(total_frames);
        let e = ((iv.end_sec * sr).floor() as usize).min(total_frames);
        if e <= s {
            continue;
        }
        for f in s..e {
            checked += 1;
            let base = f * ch;
            let mut frame_peak = 0.0_f32;
            for c in 0..ch {
                frame_peak = frame_peak.max(audio.samples[base + c].abs());
            }
            if frame_peak > peak {
                peak = frame_peak;
            }
            if frame_peak > tolerance_abs {
                non_zero += 1;
            }
        }
    }

    let ratio = if checked == 0 {
        0.0
    } else {
        (non_zero as f64) / (checked as f64)
    };
    (peak, ratio)
}

fn derive_vad_intervals(audio: &WavAudio, threshold_db: f64) -> Vec<TimeInterval> {
    let mono = audio.to_mono_f64();
    let sr = audio.sample_rate as f64;
    let win = (sr * 0.020).round().max(1.0) as usize;
    let hop = (sr * 0.010).round().max(1.0) as usize;
    let env_db = frame_rms_db(&mono, win, hop);
    let dur = audio.duration_sec();

    let mut out = Vec::new();
    let mut active_start: Option<usize> = None;
    for (idx, &db) in env_db.iter().enumerate() {
        if db >= threshold_db {
            if active_start.is_none() {
                active_start = Some(idx);
            }
        } else if let Some(s) = active_start.take() {
            let start_sec = ((s * hop) as f64) / sr;
            let end_sec = (((idx * hop + win) as f64) / sr).min(dur);
            out.push(TimeInterval {
                start_sec,
                end_sec,
                label: Some("vad".to_string()),
            });
        }
    }
    if let Some(s) = active_start {
        let start_sec = ((s * hop) as f64) / sr;
        out.push(TimeInterval {
            start_sec,
            end_sec: dur,
            label: Some("vad".to_string()),
        });
    }
    out
}

fn merge_intervals(mut intervals: Vec<TimeInterval>, min_gap_sec: f64) -> Vec<TimeInterval> {
    if intervals.is_empty() {
        return intervals;
    }
    intervals.sort_by(|a, b| a.start_sec.total_cmp(&b.start_sec));
    let mut merged: Vec<TimeInterval> = Vec::with_capacity(intervals.len());
    for iv in intervals {
        if let Some(last) = merged.last_mut() {
            if iv.start_sec <= last.end_sec + min_gap_sec {
                if iv.end_sec > last.end_sec {
                    last.end_sec = iv.end_sec;
                }
                continue;
            }
        }
        merged.push(iv);
    }
    merged
}

fn compute_strict_silence_intervals(
    active: &[TimeInterval],
    total_dur: f64,
    fade_out_sec: f64,
) -> Vec<TimeInterval> {
    let mut out = Vec::new();
    let mut cursor = 0.0_f64;
    for iv in active {
        if iv.start_sec > cursor {
            out.push(TimeInterval {
                start_sec: cursor,
                end_sec: iv.start_sec,
                label: Some("silence".to_string()),
            });
        }
        let guarded_end = (iv.end_sec + fade_out_sec).min(total_dur);
        if guarded_end > cursor {
            cursor = guarded_end;
        }
    }
    if total_dur > cursor {
        out.push(TimeInterval {
            start_sec: cursor,
            end_sec: total_dur,
            label: Some("silence".to_string()),
        });
    }
    out
}
