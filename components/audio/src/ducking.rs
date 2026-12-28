//! BGM `sidechaincompress` ducking plan builder for external `ffmpeg` audio mixing.

use crate::{AudioError, AudioResult};
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DuckingConfig {
    /// Sidechain threshold in linear amplitude (default 0.03 ~ -30 dB).
    pub threshold: f64,
    /// Compression ratio when voice is active (default 4.5).
    pub ratio: f64,
    /// Attack time in milliseconds (default 25.0).
    pub attack_ms: f64,
    /// Release time in milliseconds (default 350.0).
    pub release_ms: f64,
    /// Makeup gain (linear, default 1.0).
    pub makeup: f64,
    /// Knee width (default 2.828).
    pub knee: f64,
    /// Base BGM attenuation in dB prior to sidechain ducking (default -10.0 dB).
    pub bgm_base_gain_db: f64,
    /// Target integrated output loudness in LUFS (default -14.0).
    pub target_lufs: f64,
}

impl Default for DuckingConfig {
    fn default() -> Self {
        Self {
            threshold: 0.03,
            ratio: 4.5,
            attack_ms: 25.0,
            release_ms: 350.0,
            makeup: 1.0,
            knee: 2.828,
            bgm_base_gain_db: -10.0,
            target_lufs: -14.0,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SilenceMuteWindow {
    pub start_sec: f64,
    pub end_sec: f64,
    pub why: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DuckingPlan {
    pub bgm_input: String,
    pub voice_input: String,
    pub output_path: String,
    pub filter_complex: String,
    pub ffmpeg_args: Vec<String>,
    pub mute_windows: Vec<SilenceMuteWindow>,
}

/// Build a deterministic `ffmpeg` `sidechaincompress` ducking command plan.
/// Pads both inputs by +10 s (`apad=pad_dur=10`) before `sidechaincompress` so lookahead
/// buffers never truncate early, then trims cleanly back to the unpadded duration via
/// `amix=duration=shortest` (and optional explicit `atrim` when `duration_sec` is known).
/// Keeps all decoding/encoding strictly outside the `vcue` core process.
pub fn build_bgm_ducking_plan(
    bgm_input: &str,
    voice_input: &str,
    output_path: &str,
    cfg: &DuckingConfig,
    mute_windows: &[SilenceMuteWindow],
) -> AudioResult<DuckingPlan> {
    build_bgm_ducking_plan_with_duration(
        bgm_input,
        voice_input,
        output_path,
        cfg,
        mute_windows,
        None,
    )
}

/// Same as [`build_bgm_ducking_plan`], with an optional exact output duration in seconds
/// for explicit `atrim=0:<duration>` trimming after `+10s` sidechain padding.
pub fn build_bgm_ducking_plan_with_duration(
    bgm_input: &str,
    voice_input: &str,
    output_path: &str,
    cfg: &DuckingConfig,
    mute_windows: &[SilenceMuteWindow],
    duration_sec: Option<f64>,
) -> AudioResult<DuckingPlan> {
    if bgm_input.trim().is_empty() || voice_input.trim().is_empty() || output_path.trim().is_empty()
    {
        return Err(AudioError::InvalidConfig(
            "bgm_input, voice_input, and output_path must be non-empty".to_string(),
        ));
    }
    if !(0.000_976_563..=1.0).contains(&cfg.threshold) {
        return Err(AudioError::InvalidConfig(format!(
            "sidechain threshold {} must be in [0.000976563, 1.0]",
            cfg.threshold
        )));
    }
    if !(1.0..=20.0).contains(&cfg.ratio) {
        return Err(AudioError::InvalidConfig(format!(
            "sidechain ratio {} must be in [1.0, 20.0]",
            cfg.ratio
        )));
    }
    if !(0.01..=2000.0).contains(&cfg.attack_ms) || !(0.01..=9000.0).contains(&cfg.release_ms) {
        return Err(AudioError::InvalidConfig(
            "attack_ms / release_ms out of ffmpeg sidechaincompress bounds".to_string(),
        ));
    }
    if let Some(d) = duration_sec {
        if !d.is_finite() || d <= 0.0 {
            return Err(AudioError::InvalidConfig(format!(
                "duration_sec must be finite and > 0, got {d}"
            )));
        }
    }

    let mut mute_chain = String::new();
    for w in mute_windows {
        if w.end_sec > w.start_sec {
            mute_chain.push_str(&format!(
                ",volume=enable='between(t,{:.3},{:.3})':volume=0",
                w.start_sec, w.end_sec
            ));
        }
    }

    let trim_tail = match duration_sec {
        Some(d) => format!(",atrim=0:{d:.3},asetpts=PTS-STARTPTS"),
        None => String::new(),
    };

    let filter_complex = format!(
        "[0:a]volume={:.2}dB{mute_chain},apad=pad_dur=10[bgm_pre];\
         [1:a]asplit=2[sc_raw][vox];\
         [sc_raw]apad=pad_dur=10[sc];\
         [bgm_pre][sc]sidechaincompress=threshold={:.6}:ratio={:.2}:attack={:.2}:release={:.2}:makeup={:.2}:knee={:.3}[bgm_duck];\
         [bgm_duck][vox]amix=inputs=2:duration=shortest:dropout_transition=0:normalize=0{trim_tail},\
         loudnorm=I={:.1}:TP=-1.5:LRA=11[aout]",
        cfg.bgm_base_gain_db,
        cfg.threshold,
        cfg.ratio,
        cfg.attack_ms,
        cfg.release_ms,
        cfg.makeup,
        cfg.knee,
        cfg.target_lufs,
    );

    let ffmpeg_args = vec![
        "-y".to_string(),
        "-i".to_string(),
        bgm_input.to_string(),
        "-i".to_string(),
        voice_input.to_string(),
        "-filter_complex".to_string(),
        filter_complex.clone(),
        "-map".to_string(),
        "[aout]".to_string(),
        "-c:a".to_string(),
        "pcm_s16le".to_string(),
        "-ar".to_string(),
        "48000".to_string(),
        output_path.to_string(),
    ];

    Ok(DuckingPlan {
        bgm_input: bgm_input.to_string(),
        voice_input: voice_input.to_string(),
        output_path: output_path.to_string(),
        filter_complex,
        ffmpeg_args,
        mute_windows: mute_windows.to_vec(),
    })
}
