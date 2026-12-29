//! Smoothstep BGM ducking, explicit dip curves, 2-second moving RMS quiet-passage lift,
//! and hard-mute window gain evaluation for chapter audio mixing and waveform previews.

use serde::{Deserialize, Serialize};
use std::f64::consts::PI;

const QUIET_LIFT_REF_DB: f32 = -24.0;
const RMS_WINDOW_BINS_HALF: usize = 100; // 200 * 10ms = 2.0 seconds
const VOICE_ACTIVITY_RMS_THRESHOLD: f64 = 0.005;
const DUCK_ATTACK_TAU_SEC: f64 = 0.005;
const DUCK_RELEASE_TAU_SEC: f64 = 0.040;

/// Explicit BGM attenuation or digital silence window (e.g., God's speech or dramatic dip).
///
/// - When `target_gain_db` is `None`: legacy exact digital silence (`0.0`) inside
///   `[start_ms, end_ms]` with raised-cosine fade-out before `start_ms` and fade-in after
///   `end_ms`.
/// - When `target_gain_db` is `Some(db)`: smoothstep `k*k*(3-2*k)` attenuation down to `db`
///   over `fade_out_ms` before `start_ms` and recovery over `fade_in_ms` after `end_ms`.
///   If `quiet_lift_max_db > 0.0`, quiet passages (2-second moving RMS below `-24 dBFS`) are
///   lifted by `clamp(-24.0 - own_db, 0.0, quiet_lift_max_db)` so the music never sounds cut.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct BgmMuteWindow {
    pub start_ms: u64,
    pub end_ms: u64,
    pub fade_out_ms: u32,
    pub fade_in_ms: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub target_gain_db: Option<f32>,
    #[serde(default)]
    pub quiet_lift_max_db: f32,
}

impl BgmMuteWindow {
    /// Construct a legacy hard-mute digital silence window (`target_gain_db: None`).
    pub fn hard_mute(start_ms: u64, end_ms: u64, fade_out_ms: u32, fade_in_ms: u32) -> Self {
        Self {
            start_ms,
            end_ms,
            fade_out_ms,
            fade_in_ms,
            target_gain_db: None,
            quiet_lift_max_db: 0.0,
        }
    }

    /// Construct a smoothstep ducking / dip window with optional quiet-passage lift.
    pub fn duck(
        start_ms: u64,
        end_ms: u64,
        fade_out_ms: u32,
        fade_in_ms: u32,
        target_gain_db: f32,
        quiet_lift_max_db: f32,
    ) -> Self {
        Self {
            start_ms,
            end_ms,
            fade_out_ms,
            fade_in_ms,
            target_gain_db: Some(target_gain_db),
            quiet_lift_max_db,
        }
    }
}

#[inline]
pub(crate) fn db_to_linear(db: f32) -> f32 {
    if !db.is_finite() {
        return 1.0;
    }
    10.0_f32.powf(db / 20.0)
}

/// Returns true if any window uses smoothstep ducking (`target_gain_db.is_some()`).
pub fn has_smooth_duck_windows(windows: &[BgmMuteWindow]) -> bool {
    windows.iter().any(|w| w.target_gain_db.is_some())
}

/// Smoothstep factor `k * k * (3 - 2 * k)` in `[0.0, 1.0]` for a duck/dip window at `t_sec`:
/// - `0.0` before `start - fade_out` and after `end + fade_in`
/// - `1.0` across `[start, end]`
/// - Smooth S-curve transitions across `[start - fade_out, start]` and `[end, end + fade_in]`.
pub fn smoothstep_window_factor(t_sec: f64, w: &BgmMuteWindow) -> f64 {
    if w.end_ms <= w.start_ms || !t_sec.is_finite() {
        return 0.0;
    }
    let a = (w.start_ms as f64) / 1000.0;
    let b = (w.end_ms as f64) / 1000.0;
    let down = (w.fade_out_ms as f64) / 1000.0;
    let up = (w.fade_in_ms as f64) / 1000.0;

    let lin = if t_sec >= a && t_sec <= b {
        1.0
    } else if t_sec < a {
        if down > 0.0 && t_sec > a - down {
            (t_sec - (a - down)) / down
        } else {
            0.0
        }
    } else if up > 0.0 && t_sec < b + up {
        1.0 - (t_sec - b) / up
    } else {
        0.0
    };
    let u = lin.clamp(0.0, 1.0);
    u * u * (3.0 - 2.0 * u)
}

/// Compute exact hard-mute window gain multiplier in `[0.0, 1.0]` at output frame `dst_f`,
/// considering ONLY windows with `target_gain_db.is_none()`.
pub fn compute_hard_mute_window_gain(
    dst_f: usize,
    sample_rate: u32,
    windows: &[BgmMuteWindow],
) -> f32 {
    if windows.is_empty() {
        return 1.0;
    }
    let sr = sample_rate as f64;
    let mut gain = 1.0_f32;
    for w in windows {
        if w.target_gain_db.is_some() || w.end_ms <= w.start_ms {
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
                let fo_start_i = (start_f as i64) - (fo as i64);
                let dst_i = dst_f as i64;
                if dst_i >= fo_start_i {
                    let frac = ((dst_i - fo_start_i) as f64) / (fo as f64);
                    let g = (0.5 * (1.0 + (PI * frac.clamp(0.0, 1.0)).cos())) as f32;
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

/// Compute 2-second centered moving RMS (in dBFS) on 10 ms bins of the post-piece-mix BGM track.
pub(crate) fn compute_moving_rms_db_10ms(
    bgm_pre: &[f32],
    channels: usize,
    total_frames: usize,
    sample_rate: u32,
) -> (usize, Vec<f32>) {
    let bin_frames = ((sample_rate as usize) / 100).max(1);
    if total_frames == 0 || channels == 0 {
        return (bin_frames, Vec::new());
    }
    let num_bins = total_frames.div_ceil(bin_frames);
    let mut prefix = Vec::with_capacity(num_bins + 1);
    prefix.push(0.0_f64);

    let mut acc = 0.0_f64;
    for b in 0..num_bins {
        let f0 = b * bin_frames;
        let f1 = (f0 + bin_frames).min(total_frames);
        let mut sum_sq = 0.0_f64;
        let mut count = 0usize;
        for f in f0..f1 {
            let base = f * channels;
            for c in 0..channels {
                let s = bgm_pre[base + c] as f64;
                sum_sq += s * s;
                count += 1;
            }
        }
        let bin_msq = if count > 0 {
            sum_sq / (count as f64)
        } else {
            0.0
        };
        acc += bin_msq;
        prefix.push(acc);
    }

    let mut own_db = Vec::with_capacity(num_bins);
    for i in 0..num_bins {
        let lo = i.saturating_sub(RMS_WINDOW_BINS_HALF);
        let hi = (i + RMS_WINDOW_BINS_HALF).min(num_bins);
        let avg_msq = (prefix[hi] - prefix[lo]) / ((hi - lo).max(1) as f64);
        let db = (10.0 * (avg_msq + 1e-9).log10()) as f32;
        own_db.push(db);
    }

    (bin_frames, own_db)
}

#[inline]
fn sample_own_db_at_frame(dst_f: usize, bin_frames: usize, own_db: &[f32]) -> f32 {
    if own_db.is_empty() {
        return -90.0;
    }
    let pos = (dst_f as f64) / (bin_frames.max(1) as f64);
    let i0 = (pos.floor() as usize).min(own_db.len() - 1);
    let i1 = (i0 + 1).min(own_db.len() - 1);
    let frac = (pos - (i0 as f64)).clamp(0.0, 1.0) as f32;
    own_db[i0] + (own_db[i1] - own_db[i0]) * frac
}

/// Evaluate the combined dB attenuation at time `t_sec` given `own_db` (2s BGM moving RMS in
/// dBFS), `voice_duck_db` (`<= 0.0`), and all `windows`.
pub fn evaluate_smooth_duck_db(
    t_sec: f64,
    own_db: f32,
    voice_duck_db: f32,
    windows: &[BgmMuteWindow],
) -> f32 {
    let mut k_lift_max = 0.0_f32;
    for w in windows {
        if w.target_gain_db.is_some() && w.quiet_lift_max_db > 0.0 {
            let k = smoothstep_window_factor(t_sec, w) as f32;
            if k > k_lift_max {
                k_lift_max = k;
            }
        }
    }

    let mut level_db = voice_duck_db * (1.0 - k_lift_max);
    for w in windows {
        let Some(target_db) = w.target_gain_db else {
            continue;
        };
        if !target_db.is_finite() {
            continue;
        }
        let k = smoothstep_window_factor(t_sec, w) as f32;
        if k <= 0.0 {
            continue;
        }
        let lift_db = if w.quiet_lift_max_db > 0.0 && own_db.is_finite() {
            (QUIET_LIFT_REF_DB - own_db).clamp(0.0, w.quiet_lift_max_db)
        } else {
            0.0
        };
        let effective_target = (target_db + lift_db).min(0.0);
        let min_db = level_db.min(effective_target);
        level_db += k * (min_db - level_db);
    }
    level_db
}

/// Evaluate total linear gain multiplier `[0.0, 1.0]` at time `t_sec` combining hard-mute
/// windows (`target_gain_db: None` -> exact `0.0`) and smoothstep duck/dip windows
/// (`target_gain_db: Some(db)` + optional quiet-passage lift). Shared by waveform preview.
pub fn evaluate_waveform_window_gain(
    t_sec: f64,
    own_db: f32,
    windows: &[BgmMuteWindow],
) -> f32 {
    if windows.is_empty() {
        return 1.0;
    }
    let hard_gain = compute_hard_mute_window_gain(
        (t_sec.max(0.0) * 1000.0).round() as usize,
        1000,
        windows,
    );
    if hard_gain == 0.0 {
        return 0.0;
    }
    let smooth_db = evaluate_smooth_duck_db(t_sec, own_db, 0.0, windows);
    (hard_gain * db_to_linear(smooth_db)).clamp(0.0, 1.0)
}

/// Compute a smooth per-frame voice-activity ducking envelope in `[0.0, 1.0]`.
pub(crate) fn compute_voice_duck_envelope(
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

/// Apply voice ducking + smoothstep God-ducking + explicit dips + 2s moving-RMS quiet-passage
/// lift in-place onto the post-piece-mix `bgm_mix` track.
pub(crate) fn apply_smooth_duck_envelope(
    bgm_mix: &mut [f32],
    voice_duck_db_track: &[f32],
    channels: usize,
    total_frames: usize,
    sample_rate: u32,
    windows: &[BgmMuteWindow],
) {
    if total_frames == 0 || channels == 0 {
        return;
    }
    let needs_rms = windows
        .iter()
        .any(|w| w.target_gain_db.is_some() && w.quiet_lift_max_db > 0.0);
    let (bin_frames, own_db) = if needs_rms {
        compute_moving_rms_db_10ms(bgm_mix, channels, total_frames, sample_rate)
    } else {
        (1, Vec::new())
    };

    let sr_f = sample_rate as f64;
    for f in 0..total_frames {
        let t_sec = (f as f64) / sr_f;
        let own = if needs_rms {
            sample_own_db_at_frame(f, bin_frames, &own_db)
        } else {
            0.0
        };
        let v_duck_db = voice_duck_db_track.get(f).copied().unwrap_or(0.0);
        let level_db = evaluate_smooth_duck_db(t_sec, own, v_duck_db, windows);
        let gain = db_to_linear(level_db);
        let base = f * channels;
        for c in 0..channels {
            bgm_mix[base + c] *= gain;
        }
    }
}
