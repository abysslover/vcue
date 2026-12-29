//! Pure-Rust ITU-R BS.1770 K-weighting LUFS, 60 ms autocorrelation F0, reverb tail (-12 dB to
//! -45 dB ms), VAD speech bounds, and God-vs-narrator acoustic separation checks.

use crate::wav::{read_wav_frames_f32, read_wav_header, WavAudio};
use crate::{AudioError, AudioResult};
use serde::{Deserialize, Serialize};
use std::f64::consts::PI;
use std::fs::File;
use std::path::Path;

pub const SILENCE_DB_FLOOR: f64 = -120.0;
/// Threshold (dBFS) below which a 10 ms frame of a 20-step `voice` WAV counts as silence.
pub const VOICE_EDGE_SILENCE_THRESHOLD_DB: f64 = -40.0;
/// Single tunable threshold (seconds): leading or trailing silence strictly exceeding this
/// triggers a non-blocking lip-sync warning for 20-step speaking shots.
pub const VOICE_EDGE_SILENCE_WARN_SECS: f64 = 0.4;

#[derive(Debug, Clone, Copy)]
struct BiquadCoeffs {
    b0: f64,
    b1: f64,
    b2: f64,
    a1: f64,
    a2: f64,
}

#[derive(Debug, Clone, Copy, Default)]
struct BiquadState {
    z1: f64,
    z2: f64,
}

impl BiquadState {
    fn tick(&mut self, c: &BiquadCoeffs, x: f64) -> f64 {
        let y = c.b0 * x + self.z1;
        self.z1 = c.b1 * x - c.a1 * y + self.z2;
        self.z2 = c.b2 * x - c.a2 * y;
        y
    }
}

/// ITU-R BS.1770-4 Stage 1 high-shelf pre-filter (+4 dB at 1681.97 Hz, Q = 0.707175).
fn k_prefilter_coeffs(sample_rate: f64) -> BiquadCoeffs {
    let db = 3.999_843_853_973_347;
    let f0 = 1_681.974_450_955_533;
    let q = 0.707_175_236_955_419_6;
    let k = (PI * f0 / sample_rate).tan();
    let vh = 10.0_f64.powf(db / 20.0);
    let vb = vh.powf(0.499_666_774_154_541_6);
    let a0 = 1.0 + k / q + k * k;
    BiquadCoeffs {
        b0: (vh + vb * k / q + k * k) / a0,
        b1: 2.0 * (k * k - vh) / a0,
        b2: (vh - vb * k / q + k * k) / a0,
        a1: 2.0 * (k * k - 1.0) / a0,
        a2: (1.0 - k / q + k * k) / a0,
    }
}

/// ITU-R BS.1770-4 Stage 2 RLB high-pass filter (38.135 Hz, Q = 0.500327).
fn k_rlb_coeffs(sample_rate: f64) -> BiquadCoeffs {
    let f0 = 38.135_470_876_024_44;
    let q = 0.500_327_037_323_877_3;
    let k = (PI * f0 / sample_rate).tan();
    let a0 = 1.0 + k / q + k * k;
    BiquadCoeffs {
        b0: 1.0 / a0,
        b1: -2.0 / a0,
        b2: 1.0 / a0,
        a1: 2.0 * (k * k - 1.0) / a0,
        a2: (1.0 - k / q + k * k) / a0,
    }
}

/// Integrated loudness (LUFS) using ITU-R BS.1770 K-weighting and 400 ms / 100 ms gated blocks.
pub fn integrated_lufs(audio: &WavAudio) -> f64 {
    let frames = audio.frame_count();
    let ch = audio.channels as usize;
    if frames == 0 || ch == 0 || audio.sample_rate == 0 {
        return SILENCE_DB_FLOOR;
    }

    let sr = audio.sample_rate as f64;
    let pre = k_prefilter_coeffs(sr);
    let rlb = k_rlb_coeffs(sr);

    let mut filtered = vec![vec![0.0_f64; frames]; ch];
    for c in 0..ch {
        let mut s1 = BiquadState::default();
        let mut s2 = BiquadState::default();
        for f in 0..frames {
            let x = audio.samples[f * ch + c] as f64;
            filtered[c][f] = s2.tick(&rlb, s1.tick(&pre, x));
        }
    }

    let block_len = (sr * 0.400).round().max(1.0) as usize;
    let hop_len = (sr * 0.100).round().max(1.0) as usize;
    if frames < block_len {
        let mut energy = 0.0;
        for c in 0..ch {
            let w = if c == 3 { 0.0 } else if c >= 4 { 1.41 } else { 1.0 };
            let mean_sq = filtered[c].iter().map(|v| v * v).sum::<f64>() / (frames as f64);
            energy += w * mean_sq;
        }
        return energy_to_lufs(energy);
    }

    let mut block_energies = Vec::new();
    let mut start = 0usize;
    while start + block_len <= frames {
        let mut energy = 0.0;
        for c in 0..ch {
            let w = if c == 3 { 0.0 } else if c >= 4 { 1.41 } else { 1.0 };
            let mean_sq = filtered[c][start..start + block_len]
                .iter()
                .map(|v| v * v)
                .sum::<f64>()
                / (block_len as f64);
            energy += w * mean_sq;
        }
        if energy_to_lufs(energy) > -70.0 {
            block_energies.push(energy);
        }
        start += hop_len;
    }

    if block_energies.is_empty() {
        return SILENCE_DB_FLOOR;
    }
    let abs_mean = block_energies.iter().sum::<f64>() / (block_energies.len() as f64);
    let rel_threshold = energy_to_lufs(abs_mean) - 10.0;
    let gated: Vec<f64> = block_energies
        .into_iter()
        .filter(|&e| energy_to_lufs(e) > rel_threshold)
        .collect();
    if gated.is_empty() {
        return SILENCE_DB_FLOOR;
    }
    let final_mean = gated.iter().sum::<f64>() / (gated.len() as f64);
    energy_to_lufs(final_mean)
}

fn energy_to_lufs(energy: f64) -> f64 {
    if !energy.is_finite() || energy <= 1e-12 {
        SILENCE_DB_FLOOR
    } else {
        (-0.691 + 10.0 * energy.log10()).max(SILENCE_DB_FLOOR)
    }
}

pub fn sample_peak_dbfs(audio: &WavAudio) -> f64 {
    let peak = audio
        .samples
        .iter()
        .fold(0.0_f64, |acc, &s| acc.max((s as f64).abs()));
    if peak <= 1e-6 {
        SILENCE_DB_FLOOR
    } else {
        (20.0 * peak.log10()).max(SILENCE_DB_FLOOR)
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SpeechBounds {
    pub start_sec: f64,
    pub end_sec: f64,
    pub speech_duration_sec: f64,
    pub pre_silence_sec: f64,
    pub post_silence_sec: f64,
}

pub(crate) fn frame_rms_db(mono: &[f64], win: usize, hop: usize) -> Vec<f64> {
    if mono.is_empty() || win == 0 || hop == 0 {
        return Vec::new();
    }
    let mut out = Vec::new();
    let mut i = 0usize;
    while i < mono.len() {
        let end = (i + win).min(mono.len());
        let len = (end - i).max(1);
        let rms = (mono[i..end].iter().map(|v| v * v).sum::<f64>() / (len as f64)).sqrt();
        let db = if rms <= 1e-6 {
            SILENCE_DB_FLOOR
        } else {
            (20.0 * rms.log10()).max(SILENCE_DB_FLOOR)
        };
        out.push(db);
        if end == mono.len() {
            break;
        }
        i += hop;
    }
    out
}

pub fn detect_speech_bounds(audio: &WavAudio) -> SpeechBounds {
    let dur = audio.duration_sec();
    let mono = audio.to_mono_f64();
    if mono.is_empty() || audio.sample_rate == 0 {
        return SpeechBounds {
            start_sec: 0.0,
            end_sec: 0.0,
            speech_duration_sec: 0.0,
            pre_silence_sec: dur,
            post_silence_sec: 0.0,
        };
    }

    let win = ((audio.sample_rate as f64) * 0.020).round().max(1.0) as usize;
    let hop = ((audio.sample_rate as f64) * 0.010).round().max(1.0) as usize;
    let env_db = frame_rms_db(&mono, win, hop);
    let max_db = env_db.iter().copied().fold(SILENCE_DB_FLOOR, f64::max);
    if max_db <= -55.0 {
        return SpeechBounds {
            start_sec: 0.0,
            end_sec: 0.0,
            speech_duration_sec: 0.0,
            pre_silence_sec: dur,
            post_silence_sec: 0.0,
        };
    }

    let threshold_db = (max_db - 30.0).max(-45.0);
    let first_idx = env_db.iter().position(|&d| d >= threshold_db);
    let last_idx = env_db.iter().rposition(|&d| d >= threshold_db);

    match (first_idx, last_idx) {
        (Some(f), Some(l)) => {
            let start_sec = ((f * hop) as f64) / (audio.sample_rate as f64);
            let end_sample = (l * hop + win).min(mono.len());
            let end_sec = (end_sample as f64) / (audio.sample_rate as f64);
            SpeechBounds {
                start_sec,
                end_sec,
                speech_duration_sec: (end_sec - start_sec).max(0.0),
                pre_silence_sec: start_sec.max(0.0),
                post_silence_sec: (dur - end_sec).max(0.0),
            }
        }
        _ => SpeechBounds {
            start_sec: 0.0,
            end_sec: 0.0,
            speech_duration_sec: 0.0,
            pre_silence_sec: dur,
            post_silence_sec: 0.0,
        },
    }
}

fn frame_autocorr_f0(frame: &[f64], sample_rate: u32, min_hz: f64, max_hz: f64) -> Option<f64> {
    let n = frame.len();
    if n < 32 || sample_rate == 0 {
        return None;
    }
    let mean = frame.iter().sum::<f64>() / (n as f64);
    let centered: Vec<f64> = frame.iter().map(|v| v - mean).collect();
    if centered.iter().map(|v| v * v).sum::<f64>() <= 1e-8 {
        return None;
    }

    let min_lag = ((sample_rate as f64) / max_hz).floor().max(2.0) as usize;
    let max_lag = ((sample_rate as f64) / min_hz)
        .ceil()
        .min((n / 2) as f64) as usize;
    if min_lag >= max_lag {
        return None;
    }

    let mut nacf = vec![0.0_f64; max_lag + 1];
    let mut global_max = 0.0_f64;
    for lag in min_lag..=max_lag {
        let len = n - lag;
        let (mut dot, mut e1, mut e2) = (0.0, 0.0, 0.0);
        for i in 0..len {
            let a = centered[i];
            let b = centered[i + lag];
            dot += a * b;
            e1 += a * a;
            e2 += b * b;
        }
        let denom = (e1 * e2).sqrt();
        let val = if denom > 1e-12 { dot / denom } else { 0.0 };
        nacf[lag] = val;
        if val > global_max {
            global_max = val;
        }
    }
    if global_max < 0.45 {
        return None;
    }

    let accept_floor = (global_max * 0.92).max(0.45);
    let mut best_lag = None;
    for lag in (min_lag + 1)..max_lag {
        if nacf[lag] >= nacf[lag - 1] && nacf[lag] >= nacf[lag + 1] && nacf[lag] >= accept_floor {
            best_lag = Some(lag);
            break;
        }
    }
    let lag = best_lag.unwrap_or_else(|| {
        (min_lag..=max_lag)
            .max_by(|&a, &b| nacf[a].total_cmp(&nacf[b]))
            .unwrap_or(min_lag)
    });
    Some((sample_rate as f64) / (lag as f64))
}

/// 60 ms window autocorrelation median F0 in Hz.
pub fn estimate_median_f0_hz(audio: &WavAudio) -> Option<f64> {
    let mono = audio.to_mono_f64();
    let sr = audio.sample_rate;
    let win = ((sr as f64) * 0.060).round() as usize;
    let hop = ((sr as f64) * 0.015).round().max(1.0) as usize;
    if sr == 0 || mono.len() < win || win < 32 {
        return None;
    }
    let max_rms = frame_rms_db(&mono, win, hop)
        .into_iter()
        .fold(SILENCE_DB_FLOOR, f64::max);
    if max_rms <= -50.0 {
        return None;
    }
    let voice_gate_db = (max_rms - 28.0).max(-45.0);

    let mut f0_vals = Vec::new();
    let mut i = 0usize;
    while i + win <= mono.len() {
        let slice = &mono[i..i + win];
        let rms = (slice.iter().map(|v| v * v).sum::<f64>() / (win as f64)).sqrt();
        let db = if rms <= 1e-6 { SILENCE_DB_FLOOR } else { 20.0 * rms.log10() };
        if db >= voice_gate_db {
            if let Some(hz) = frame_autocorr_f0(slice, sr, 55.0, 350.0) {
                f0_vals.push(hz);
            }
        }
        i += hop;
    }
    if f0_vals.is_empty() {
        return None;
    }
    f0_vals.sort_by(f64::total_cmp);
    let mid = f0_vals.len() / 2;
    Some(if f0_vals.len() % 2 == 1 {
        f0_vals[mid]
    } else {
        0.5 * (f0_vals[mid - 1] + f0_vals[mid])
    })
}

/// Measure reverb decay tail from -12 dB to -45 dB relative to peak at end of audio (ms).
pub fn measure_reverb_tail_ms(audio: &WavAudio) -> f64 {
    let mono = audio.to_mono_f64();
    let sr = audio.sample_rate;
    if mono.is_empty() || sr == 0 {
        return 0.0;
    }
    let win = ((sr as f64) * 0.010).round().max(1.0) as usize;
    let hop = ((sr as f64) * 0.005).round().max(1.0) as usize;
    let hop_ms = ((hop as f64) / (sr as f64)) * 1000.0;
    let env_db = frame_rms_db(&mono, win, hop);
    if env_db.len() < 3 {
        return 0.0;
    }
    let peak_db = env_db.iter().copied().fold(SILENCE_DB_FLOOR, f64::max);
    if peak_db <= -55.0 {
        return 0.0;
    }
    let hi_db = peak_db - 12.0;
    let lo_db = peak_db - 45.0;
    let Some(last_hi) = env_db.iter().rposition(|&d| d >= hi_db) else {
        return 0.0;
    };
    for idx in (last_hi + 1)..env_db.len() {
        if env_db[idx] <= lo_db {
            let prev = env_db[idx - 1];
            let curr = env_db[idx];
            let frac = if (prev - curr).abs() > 1e-6 {
                ((prev - lo_db) / (prev - curr)).clamp(0.0, 1.0)
            } else {
                0.0
            };
            return ((((idx - 1 - last_hi) as f64) + frac) * hop_ms).max(0.0);
        }
    }
    ((env_db.len().saturating_sub(1 + last_hi)) as f64) * hop_ms
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct VoiceMetrics {
    pub sample_rate: u32,
    pub duration_sec: f64,
    pub lufs: f64,
    pub sample_peak_dbfs: f64,
    pub bounds: SpeechBounds,
    pub f0_hz: Option<f64>,
    pub reverb_tail_ms: f64,
    pub syllable_pace_file: Option<f64>,
}

pub fn analyze_voice(audio: &WavAudio, syllable_count: Option<usize>) -> VoiceMetrics {
    let bounds = detect_speech_bounds(audio);
    let duration_sec = audio.duration_sec();
    let syllable_pace_file = syllable_count.and_then(|n| {
        if duration_sec > 0.0 {
            Some((n as f64) / duration_sec)
        } else {
            None
        }
    });
    VoiceMetrics {
        sample_rate: audio.sample_rate,
        duration_sec,
        lufs: integrated_lufs(audio),
        sample_peak_dbfs: sample_peak_dbfs(audio),
        bounds,
        f0_hz: estimate_median_f0_hz(audio),
        reverb_tail_ms: measure_reverb_tail_ms(audio),
        syllable_pace_file,
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct GodSeparationReport {
    pub pass: bool,
    pub f0_ratio: Option<f64>,
    pub pace_ratio: Option<f64>,
    pub tail_ratio: Option<f64>,
    pub pre_silence_sec: f64,
    pub failures: Vec<String>,
}

/// Verify God vs Narrator acoustic separation contract:
/// - F0 ratio <= 0.90
/// - File-duration pace ratio <= 0.92
/// - Reverb tail ratio >= 1.30
/// - Pre-speech silence before God voice >= 1.40s
pub fn check_god_vs_narrator_separation(
    god: &VoiceMetrics,
    narrator: &VoiceMetrics,
) -> GodSeparationReport {
    let mut failures = Vec::new();
    let f0_ratio = match (god.f0_hz, narrator.f0_hz) {
        (Some(g), Some(n)) if n > 0.0 => {
            let r = g / n;
            if r > 0.90 {
                failures.push(format!("f0 ratio {r:.3} exceeds 0.90"));
            }
            Some(r)
        }
        _ => {
            failures.push("missing F0 estimate for god or narrator".to_string());
            None
        }
    };

    let pace_ratio = match (god.syllable_pace_file, narrator.syllable_pace_file) {
        (Some(g), Some(n)) if n > 0.0 => {
            let r = g / n;
            if r > 0.92 {
                failures.push(format!("pace ratio {r:.3} exceeds 0.92"));
            }
            Some(r)
        }
        _ => None,
    };

    let tail_ratio = if narrator.reverb_tail_ms > 0.0 {
        let r = god.reverb_tail_ms / narrator.reverb_tail_ms;
        if r < 1.30 {
            failures.push(format!("reverb tail ratio {r:.3} below 1.30"));
        }
        Some(r)
    } else {
        failures.push("narrator reverb tail is 0 ms".to_string());
        None
    };

    let pre_silence_sec = god.bounds.pre_silence_sec;
    if pre_silence_sec < 1.40 {
        failures.push(format!("pre-speech silence {pre_silence_sec:.2}s below 1.40s"));
    }

    GodSeparationReport {
        pass: failures.is_empty(),
        f0_ratio,
        pace_ratio,
        tail_ratio,
        pre_silence_sec,
        failures,
    }
}

/// Measured leading and trailing silence around speech in a WAV file at a fixed dBFS threshold.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct VoiceEdgeSilence {
    pub total_duration_sec: f64,
    pub leading_silence_sec: f64,
    pub trailing_silence_sec: f64,
    pub is_all_silent: bool,
}

/// Stream a WAV file in bounded chunks and measure leading/trailing silence below `threshold_db`
/// using 10 ms RMS windows. Entirely silent WAVs (`is_all_silent == true`) are distinguished
/// cleanly so silent-action shots are never misflagged as speaking shots with bad lip-sync padding.
pub fn measure_voice_edge_silence_file(
    path: impl AsRef<Path>,
    threshold_db: f64,
) -> AudioResult<VoiceEdgeSilence> {
    let path = path.as_ref();
    let hdr = read_wav_header(path)?;
    let total_duration_sec = hdr.duration_sec();
    if hdr.total_frames == 0 || hdr.sample_rate == 0 || hdr.channels == 0 {
        return Ok(VoiceEdgeSilence {
            total_duration_sec,
            leading_silence_sec: total_duration_sec,
            trailing_silence_sec: total_duration_sec,
            is_all_silent: true,
        });
    }

    let mut file = File::open(path).map_err(|source| AudioError::Io {
        path: path.display().to_string(),
        source,
    })?;
    let path_label = path.display().to_string();
    let ch = hdr.channels as usize;
    let win_frames = ((hdr.sample_rate as f64) * 0.010).round().max(1.0) as usize;
    let chunk_frames = win_frames * 100; // ~1s per bounded read
    let mut raw_buf = Vec::new();
    let mut samples = Vec::new();

    let mut frame_cursor = 0u64;
    let mut first_active_frame: Option<u64> = None;
    let mut last_active_end_frame: u64 = 0;

    while frame_cursor < hdr.total_frames {
        let got = read_wav_frames_f32(
            &mut file,
            &path_label,
            &hdr,
            frame_cursor,
            chunk_frames,
            &mut raw_buf,
            &mut samples,
        )?;
        if got == 0 {
            break;
        }
        let mut local_start = 0usize;
        while local_start < got {
            let local_end = (local_start + win_frames).min(got);
            let s_lo = local_start * ch;
            let s_hi = local_end * ch;
            let slice = &samples[s_lo..s_hi];
            let mean_sq = slice.iter().map(|&v| (v as f64) * (v as f64)).sum::<f64>()
                / (slice.len().max(1) as f64);
            let rms = mean_sq.sqrt();
            let db = if rms <= 1e-6 {
                SILENCE_DB_FLOOR
            } else {
                (20.0 * rms.log10()).max(SILENCE_DB_FLOOR)
            };
            if db >= threshold_db {
                let abs_start = frame_cursor + (local_start as u64);
                let abs_end = frame_cursor + (local_end as u64);
                if first_active_frame.is_none() {
                    first_active_frame = Some(abs_start);
                }
                last_active_end_frame = abs_end;
            }
            local_start = local_end;
        }
        frame_cursor += got as u64;
    }

    let sr = hdr.sample_rate as f64;
    match first_active_frame {
        Some(first_f) => Ok(VoiceEdgeSilence {
            total_duration_sec,
            leading_silence_sec: (first_f as f64) / sr,
            trailing_silence_sec: (hdr.total_frames.saturating_sub(last_active_end_frame) as f64)
                / sr,
            is_all_silent: false,
        }),
        None => Ok(VoiceEdgeSilence {
            total_duration_sec,
            leading_silence_sec: total_duration_sec,
            trailing_silence_sec: total_duration_sec,
            is_all_silent: true,
        }),
    }
}
