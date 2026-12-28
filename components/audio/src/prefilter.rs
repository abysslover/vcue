//! Pluggable audio pre-filter evaluation engine for screening TTS voices, BGM, and chapter mixes.
//!
//! Provides a pure-Rust deterministic DSP baseline (`DspBaselineEvaluator`) that streams WAV files
//! in bounded chunks and computes genuine acoustic metrics today on CPU, alongside a pluggable
//! contract (`AudioPrefilterEvaluator` + `ExternalModelPrefilterStub`) ready for GPU-backed
//! `UTMOSv2`, `Audiobox Aesthetics`, `emotion2vec`, and `CLAP` plugins once GPU execution is allowed.

use crate::metrics::SILENCE_DB_FLOOR;
use crate::wav::{read_wav_frames_f32, read_wav_header, WavAudio};
use crate::{AudioError, AudioResult};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::fs::File;
use std::path::Path;

pub const SCHEMA_AUDIO_PREFILTER_PLUGIN: &str = "vcue.audio_prefilter_plugin/v1";

const CLIP_SAMPLE_THRESHOLD: f32 = 0.995;
const STREAM_ANALYSIS_CHUNK_FRAMES: usize = 4096;

/// Category of audio asset being screened by the pre-filter.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PrefilterTargetKind {
    VoiceLine,
    BgmTrack,
    ChapterMix,
}

/// Evaluation backend kind (pure-Rust CPU baseline or future GPU ML plugins).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PrefilterBackendKind {
    DspBaseline,
    UtmosV2Plugin,
    AudioboxAestheticsPlugin,
    Emotion2VecPlugin,
    ClapAlignmentPlugin,
}

impl PrefilterBackendKind {
    pub fn label_ko(self) -> &'static str {
        match self {
            PrefilterBackendKind::DspBaseline => "DSP 기본 분석 (CPU)",
            PrefilterBackendKind::UtmosV2Plugin => "UTMOSv2 음성 자연도 플러그인",
            PrefilterBackendKind::AudioboxAestheticsPlugin => "Audiobox 미학 품질 플러그인",
            PrefilterBackendKind::Emotion2VecPlugin => "emotion2vec 감정 일치 플러그인",
            PrefilterBackendKind::ClapAlignmentPlugin => "CLAP 음악/프롬프트 정합 플러그인",
        }
    }

    pub fn requires_gpu(self) -> bool {
        !matches!(self, PrefilterBackendKind::DspBaseline)
    }

    pub fn default_model_id(self) -> &'static str {
        match self {
            PrefilterBackendKind::DspBaseline => "vcue-dsp-baseline-v1",
            PrefilterBackendKind::UtmosV2Plugin => "utmosv2-base",
            PrefilterBackendKind::AudioboxAestheticsPlugin => "meta-audiobox-aesthetics",
            PrefilterBackendKind::Emotion2VecPlugin => "emotion2vec-plus-large",
            PrefilterBackendKind::ClapAlignmentPlugin => "laion-clap-htsat-unfused",
        }
    }
}

/// Quality tier selector for threshold presets (decoupled from model crate for clean layering).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PrefilterTier {
    Draft,
    #[default]
    Standard,
    Highlight,
}

/// Configurable pass/fail thresholds for audio pre-filter screening.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct AudioPrefilterThresholds {
    pub min_score_0_100: f32,
    pub max_peak_dbfs: f32,
    pub min_rms_dbfs: f32,
    pub max_clip_ratio: f32,
    pub max_silence_floor_dbfs: f32,
    pub min_speech_activity_ratio: f32,
}

impl Default for AudioPrefilterThresholds {
    fn default() -> Self {
        Self::standard(PrefilterTargetKind::VoiceLine)
    }
}

impl AudioPrefilterThresholds {
    /// Relaxed thresholds for Draft tier fast iteration.
    pub fn draft(target_kind: PrefilterTargetKind) -> Self {
        match target_kind {
            PrefilterTargetKind::VoiceLine => Self {
                min_score_0_100: 55.0,
                max_peak_dbfs: -0.2,
                min_rms_dbfs: -38.0,
                max_clip_ratio: 0.015,
                max_silence_floor_dbfs: -30.0,
                min_speech_activity_ratio: 0.15,
            },
            PrefilterTargetKind::BgmTrack => Self {
                min_score_0_100: 55.0,
                max_peak_dbfs: -0.2,
                min_rms_dbfs: -40.0,
                max_clip_ratio: 0.015,
                max_silence_floor_dbfs: 0.0,
                min_speech_activity_ratio: 0.25,
            },
            PrefilterTargetKind::ChapterMix => Self {
                min_score_0_100: 55.0,
                max_peak_dbfs: -0.2,
                min_rms_dbfs: -42.0,
                max_clip_ratio: 0.015,
                max_silence_floor_dbfs: -18.0,
                min_speech_activity_ratio: 0.10,
            },
        }
    }

    /// Balanced thresholds for Standard tier production.
    pub fn standard(target_kind: PrefilterTargetKind) -> Self {
        match target_kind {
            PrefilterTargetKind::VoiceLine => Self {
                min_score_0_100: 70.0,
                max_peak_dbfs: -0.5,
                min_rms_dbfs: -32.0,
                max_clip_ratio: 0.005,
                max_silence_floor_dbfs: -38.0,
                min_speech_activity_ratio: 0.25,
            },
            PrefilterTargetKind::BgmTrack => Self {
                min_score_0_100: 70.0,
                max_peak_dbfs: -0.5,
                min_rms_dbfs: -34.0,
                max_clip_ratio: 0.005,
                max_silence_floor_dbfs: 0.0,
                min_speech_activity_ratio: 0.40,
            },
            PrefilterTargetKind::ChapterMix => Self {
                min_score_0_100: 70.0,
                max_peak_dbfs: -0.5,
                min_rms_dbfs: -36.0,
                max_clip_ratio: 0.005,
                max_silence_floor_dbfs: -24.0,
                min_speech_activity_ratio: 0.15,
            },
        }
    }

    /// Strict thresholds for Highlight / hero tier assets.
    pub fn highlight(target_kind: PrefilterTargetKind) -> Self {
        match target_kind {
            PrefilterTargetKind::VoiceLine => Self {
                min_score_0_100: 82.0,
                max_peak_dbfs: -1.0,
                min_rms_dbfs: -28.0,
                max_clip_ratio: 0.001,
                max_silence_floor_dbfs: -45.0,
                min_speech_activity_ratio: 0.30,
            },
            PrefilterTargetKind::BgmTrack => Self {
                min_score_0_100: 82.0,
                max_peak_dbfs: -1.0,
                min_rms_dbfs: -30.0,
                max_clip_ratio: 0.001,
                max_silence_floor_dbfs: 0.0,
                min_speech_activity_ratio: 0.50,
            },
            PrefilterTargetKind::ChapterMix => Self {
                min_score_0_100: 82.0,
                max_peak_dbfs: -1.0,
                min_rms_dbfs: -32.0,
                max_clip_ratio: 0.001,
                max_silence_floor_dbfs: -30.0,
                min_speech_activity_ratio: 0.20,
            },
        }
    }

    /// Resolve thresholds from a `PrefilterTier` and `PrefilterTargetKind`.
    pub fn for_tier(tier: PrefilterTier, target_kind: PrefilterTargetKind) -> Self {
        match tier {
            PrefilterTier::Draft => Self::draft(target_kind),
            PrefilterTier::Standard => Self::standard(target_kind),
            PrefilterTier::Highlight => Self::highlight(target_kind),
        }
    }

    /// Resolve thresholds from a tier name string (`"draft"`, `"standard"`, `"highlight"`).
    pub fn for_tier_name(tier_name: &str, target_kind: PrefilterTargetKind) -> Self {
        match tier_name.trim().to_ascii_lowercase().as_str() {
            "draft" => Self::draft(target_kind),
            "highlight" => Self::highlight(target_kind),
            _ => Self::standard(target_kind),
        }
    }
}

/// Genuine measured acoustic metrics plus optional external ML model score slots.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AudioPrefilterMetrics {
    pub peak_dbfs: f32,
    pub rms_dbfs: f32,
    pub clip_ratio: f32,
    pub silence_floor_dbfs: f32,
    pub speech_activity_ratio: f32,
    pub dynamic_range_db: f32,
    pub duration_ms: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub external_mos_opt: Option<f32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub external_aesthetic_opt: Option<f32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub external_emotion_match_opt: Option<f32>,
}

/// Complete pre-filter screening report for an audio asset.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AudioPrefilterReport {
    pub target_id: String,
    pub target_kind: PrefilterTargetKind,
    pub backend: PrefilterBackendKind,
    pub score_0_100: f32,
    pub passed: bool,
    pub verdict_ko: String,
    pub reasons_ko: Vec<String>,
    pub metrics: AudioPrefilterMetrics,
}

/// Pluggable audio pre-filter evaluator interface.
pub trait AudioPrefilterEvaluator: Send + Sync {
    fn backend_kind(&self) -> PrefilterBackendKind;

    fn evaluate(
        &self,
        target_id: &str,
        target_kind: PrefilterTargetKind,
        wav_path: &Path,
        thresholds: &AudioPrefilterThresholds,
    ) -> AudioResult<AudioPrefilterReport>;
}

/// Pure-Rust CPU acoustic pre-filter computing genuine streaming DSP metrics.
#[derive(Debug, Clone, Copy, Default)]
pub struct DspBaselineEvaluator;

impl DspBaselineEvaluator {
    pub fn new() -> Self {
        Self
    }

    /// Evaluate an already-loaded `WavAudio` buffer deterministically.
    pub fn evaluate_audio(
        &self,
        target_id: &str,
        target_kind: PrefilterTargetKind,
        audio: &WavAudio,
        thresholds: &AudioPrefilterThresholds,
    ) -> AudioPrefilterReport {
        let mut acc = StreamingMetricsAcc::new(audio.sample_rate, audio.channels);
        acc.push_interleaved(&audio.samples);
        let metrics = acc.finish();
        score_metrics(
            target_id,
            target_kind,
            PrefilterBackendKind::DspBaseline,
            metrics,
            thresholds,
        )
    }
}

impl AudioPrefilterEvaluator for DspBaselineEvaluator {
    fn backend_kind(&self) -> PrefilterBackendKind {
        PrefilterBackendKind::DspBaseline
    }

    fn evaluate(
        &self,
        target_id: &str,
        target_kind: PrefilterTargetKind,
        wav_path: &Path,
        thresholds: &AudioPrefilterThresholds,
    ) -> AudioResult<AudioPrefilterReport> {
        let header = read_wav_header(wav_path)?;
        let path_label = wav_path.display().to_string();
        let mut file = File::open(wav_path).map_err(|source| AudioError::Io {
            path: path_label.clone(),
            source,
        })?;

        let mut acc = StreamingMetricsAcc::new(header.sample_rate, header.channels);
        let mut raw_buf = Vec::with_capacity(STREAM_ANALYSIS_CHUNK_FRAMES * header.bytes_per_frame());
        let mut f32_buf = Vec::with_capacity(STREAM_ANALYSIS_CHUNK_FRAMES * (header.channels as usize));
        let mut cursor = 0u64;

        while cursor < header.total_frames {
            let n = read_wav_frames_f32(
                &mut file,
                &path_label,
                &header,
                cursor,
                STREAM_ANALYSIS_CHUNK_FRAMES,
                &mut raw_buf,
                &mut f32_buf,
            )?;
            if n == 0 {
                break;
            }
            acc.push_interleaved(&f32_buf);
            cursor += n as u64;
        }

        let metrics = acc.finish();
        Ok(score_metrics(
            target_id,
            target_kind,
            PrefilterBackendKind::DspBaseline,
            metrics,
            thresholds,
        ))
    }
}

struct StreamingMetricsAcc {
    sample_rate: u32,
    channels: usize,
    total_frames: u64,
    total_samples: u64,
    peak_abs: f64,
    sum_sq: f64,
    clipped_samples: u64,
    block_frames_target: usize,
    block_frames_cur: usize,
    block_mono_sum_sq: f64,
    block_rms_db: Vec<f32>,
}

impl StreamingMetricsAcc {
    fn new(sample_rate: u32, channels: u16) -> Self {
        let block_frames_target = ((sample_rate as f64) * 0.020).round().max(1.0) as usize;
        Self {
            sample_rate,
            channels: channels.max(1) as usize,
            total_frames: 0,
            total_samples: 0,
            peak_abs: 0.0,
            sum_sq: 0.0,
            clipped_samples: 0,
            block_frames_target,
            block_frames_cur: 0,
            block_mono_sum_sq: 0.0,
            block_rms_db: Vec::new(),
        }
    }

    fn push_interleaved(&mut self, samples: &[f32]) {
        let ch = self.channels;
        if ch == 0 {
            return;
        }
        let frames = samples.len() / ch;
        let inv_ch = 1.0 / (ch as f64);

        for f in 0..frames {
            let base = f * ch;
            let mut mono = 0.0_f64;
            for c in 0..ch {
                let s = samples[base + c];
                let abs_f = s.abs();
                if abs_f >= CLIP_SAMPLE_THRESHOLD {
                    self.clipped_samples += 1;
                }
                let s64 = s as f64;
                let a64 = s64.abs();
                if a64 > self.peak_abs {
                    self.peak_abs = a64;
                }
                self.sum_sq += s64 * s64;
                self.total_samples += 1;
                mono += s64;
            }
            mono *= inv_ch;
            self.block_mono_sum_sq += mono * mono;
            self.block_frames_cur += 1;
            self.total_frames += 1;

            if self.block_frames_cur >= self.block_frames_target {
                let rms = (self.block_mono_sum_sq / (self.block_frames_cur as f64)).sqrt();
                self.block_rms_db.push(linear_to_dbfs(rms) as f32);
                self.block_mono_sum_sq = 0.0;
                self.block_frames_cur = 0;
            }
        }
    }

    fn finish(mut self) -> AudioPrefilterMetrics {
        if self.block_frames_cur > 0 {
            let rms = (self.block_mono_sum_sq / (self.block_frames_cur as f64)).sqrt();
            self.block_rms_db.push(linear_to_dbfs(rms) as f32);
        }

        let duration_ms = if self.sample_rate > 0 {
            (((self.total_frames as f64) / (self.sample_rate as f64)) * 1000.0).round() as u64
        } else {
            0
        };
        let peak_dbfs = linear_to_dbfs(self.peak_abs) as f32;
        let overall_rms = if self.total_samples > 0 {
            (self.sum_sq / (self.total_samples as f64)).sqrt()
        } else {
            0.0
        };
        let rms_dbfs = linear_to_dbfs(overall_rms) as f32;
        let clip_ratio = if self.total_samples > 0 {
            (self.clipped_samples as f32) / (self.total_samples as f32)
        } else {
            0.0
        };

        let (silence_floor_dbfs, speech_activity_ratio) = if self.block_rms_db.is_empty() {
            (SILENCE_DB_FLOOR as f32, 0.0_f32)
        } else {
            let mut sorted = self.block_rms_db.clone();
            sorted.sort_by(f32::total_cmp);
            let p10_idx = ((sorted.len().saturating_sub(1)) as f64 * 0.10).round() as usize;
            let floor_db = sorted[p10_idx];

            let max_block_db = *sorted.last().unwrap_or(&(SILENCE_DB_FLOOR as f32));
            let active_ratio = if max_block_db <= -55.0 {
                0.0
            } else {
                let gate_db = (max_block_db - 30.0).max(-45.0);
                let active_blocks = self
                    .block_rms_db
                    .iter()
                    .filter(|&&db| db >= gate_db)
                    .count();
                (active_blocks as f32) / (self.block_rms_db.len() as f32)
            };
            (floor_db, active_ratio)
        };

        // Crest / dynamic range: peak - RMS when audio is non-silent.
        let dynamic_range_db = if rms_dbfs <= -100.0 {
            0.0
        } else {
            (peak_dbfs - rms_dbfs).max(0.0)
        };

        AudioPrefilterMetrics {
            peak_dbfs,
            rms_dbfs,
            clip_ratio,
            silence_floor_dbfs,
            speech_activity_ratio,
            dynamic_range_db,
            duration_ms,
            external_mos_opt: None,
            external_aesthetic_opt: None,
            external_emotion_match_opt: None,
        }
    }
}

fn linear_to_dbfs(val: f64) -> f64 {
    if !val.is_finite() || val <= 1e-6 {
        SILENCE_DB_FLOOR
    } else {
        (20.0 * val.log10()).max(SILENCE_DB_FLOOR)
    }
}

fn score_metrics(
    target_id: &str,
    target_kind: PrefilterTargetKind,
    backend: PrefilterBackendKind,
    metrics: AudioPrefilterMetrics,
    thresholds: &AudioPrefilterThresholds,
) -> AudioPrefilterReport {
    let mut score = 100.0_f32;
    let mut reasons_ko = Vec::new();

    if metrics.duration_ms == 0 {
        score = 0.0;
        reasons_ko.push("오디오 길이가 0ms입니다 (빈 파일)".to_string());
    } else {
        if metrics.rms_dbfs < thresholds.min_rms_dbfs {
            let deficit = (thresholds.min_rms_dbfs - metrics.rms_dbfs).max(0.0);
            let penalty = if metrics.rms_dbfs <= -90.0 {
                80.0
            } else {
                (deficit * 2.5).min(60.0)
            };
            score -= penalty;
            reasons_ko.push(format!(
                "평균 음량 부족 ({:.1} dBFS < 기준 {:.1} dBFS)",
                metrics.rms_dbfs, thresholds.min_rms_dbfs
            ));
        }

        if metrics.peak_dbfs > thresholds.max_peak_dbfs {
            let excess = (metrics.peak_dbfs - thresholds.max_peak_dbfs).max(0.0);
            score -= (10.0 + excess * 25.0).min(35.0);
            reasons_ko.push(format!(
                "피크 레벨 초과 ({:.2} dBFS > 기준 {:.2} dBFS)",
                metrics.peak_dbfs, thresholds.max_peak_dbfs
            ));
        }

        if metrics.clip_ratio > thresholds.max_clip_ratio {
            score -= (20.0 + metrics.clip_ratio * 200.0).min(55.0);
            reasons_ko.push(format!(
                "클리핑 비율 초과 ({:.2}% > 기준 {:.2}%)",
                metrics.clip_ratio * 100.0,
                thresholds.max_clip_ratio * 100.0
            ));
        }

        if metrics.silence_floor_dbfs > thresholds.max_silence_floor_dbfs {
            let excess = (metrics.silence_floor_dbfs - thresholds.max_silence_floor_dbfs).max(0.0);
            score -= (excess * 1.5).min(30.0);
            reasons_ko.push(format!(
                "무음 구간 배경 잡음 초과 ({:.1} dBFS > 기준 {:.1} dBFS)",
                metrics.silence_floor_dbfs, thresholds.max_silence_floor_dbfs
            ));
        }

        if metrics.speech_activity_ratio < thresholds.min_speech_activity_ratio {
            let deficit = (thresholds.min_speech_activity_ratio - metrics.speech_activity_ratio)
                .max(0.0);
            score -= (deficit * 80.0).min(45.0);
            reasons_ko.push(format!(
                "유효 발화/신호 비율 부족 ({:.1}% < 기준 {:.1}%)",
                metrics.speech_activity_ratio * 100.0,
                thresholds.min_speech_activity_ratio * 100.0
            ));
        }

        if metrics.rms_dbfs > -50.0 && metrics.dynamic_range_db < 1.5 {
            score -= 15.0;
            reasons_ko.push(format!(
                "다이나믹 레인지 과도 축소 ({:.1} dB)",
                metrics.dynamic_range_db
            ));
        }
    }

    let score_0_100 = score.clamp(0.0, 100.0);
    let passed = reasons_ko.is_empty() && score_0_100 >= thresholds.min_score_0_100;
    if !passed && reasons_ko.is_empty() {
        reasons_ko.push(format!(
            "종합 점수 미달 ({:.1} < 기준 {:.1})",
            score_0_100, thresholds.min_score_0_100
        ));
    }

    let verdict_ko = if passed {
        if score_0_100 >= 90.0 {
            "통과 (우수)".to_string()
        } else {
            "통과".to_string()
        }
    } else if score_0_100 < 40.0 {
        "불합격 (심각한 음질 결함)".to_string()
    } else {
        "불합격 (기준 미달)".to_string()
    };

    AudioPrefilterReport {
        target_id: target_id.to_string(),
        target_kind,
        backend,
        score_0_100,
        passed,
        verdict_ko,
        reasons_ko,
        metrics,
    }
}

/// Pluggable external GPU ML pre-filter stub (UTMOSv2, Audiobox Aesthetics, emotion2vec, CLAP).
/// Strictly respects GPU lock (`allow_live_gpu=false`) and exposes a deterministic dry-run JSON contract.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ExternalModelPrefilterStub {
    pub backend: PrefilterBackendKind,
    pub model_id: String,
    pub endpoint_or_bin: Option<String>,
    pub allow_live_gpu: bool,
}

impl ExternalModelPrefilterStub {
    pub fn new(backend: PrefilterBackendKind, allow_live_gpu: bool) -> Self {
        Self {
            backend,
            model_id: backend.default_model_id().to_string(),
            endpoint_or_bin: None,
            allow_live_gpu,
        }
    }

    pub fn utmos_v2(allow_live_gpu: bool) -> Self {
        Self::new(PrefilterBackendKind::UtmosV2Plugin, allow_live_gpu)
    }

    pub fn audiobox_aesthetics(allow_live_gpu: bool) -> Self {
        Self::new(PrefilterBackendKind::AudioboxAestheticsPlugin, allow_live_gpu)
    }

    pub fn emotion2vec(allow_live_gpu: bool) -> Self {
        Self::new(PrefilterBackendKind::Emotion2VecPlugin, allow_live_gpu)
    }

    pub fn clap_alignment(allow_live_gpu: bool) -> Self {
        Self::new(PrefilterBackendKind::ClapAlignmentPlugin, allow_live_gpu)
    }

    pub fn with_endpoint(mut self, endpoint_or_bin: impl Into<String>) -> Self {
        self.endpoint_or_bin = Some(endpoint_or_bin.into());
        self
    }

    /// Build a deterministic dry-run plugin handoff contract JSON without invoking any GPU/process.
    pub fn build_dry_run_contract_json(
        &self,
        target_id: &str,
        target_kind: PrefilterTargetKind,
        wav_path: &Path,
        thresholds: &AudioPrefilterThresholds,
    ) -> Value {
        let (status, message) = if !self.allow_live_gpu {
            (
                "gpu_locked",
                format!(
                    "Unconfigured / GPU locked (allow_live_gpu=false) for {} ({})",
                    self.backend.label_ko(),
                    self.model_id
                ),
            )
        } else if self.endpoint_or_bin.is_none() {
            (
                "unconfigured",
                format!(
                    "Unconfigured external plugin endpoint/binary for {} ({})",
                    self.backend.label_ko(),
                    self.model_id
                ),
            )
        } else {
            (
                "dry_run_ready",
                format!(
                    "Dry-run contract ready for {} ({}); live execution deferred",
                    self.backend.label_ko(),
                    self.model_id
                ),
            )
        };

        let expected_metric_fields: &[&str] = match self.backend {
            PrefilterBackendKind::UtmosV2Plugin => &["external_mos_opt"],
            PrefilterBackendKind::AudioboxAestheticsPlugin => &["external_aesthetic_opt"],
            PrefilterBackendKind::Emotion2VecPlugin => &["external_emotion_match_opt"],
            PrefilterBackendKind::ClapAlignmentPlugin => {
                &["external_aesthetic_opt", "external_emotion_match_opt"]
            }
            PrefilterBackendKind::DspBaseline => &[],
        };

        json!({
            "schema": SCHEMA_AUDIO_PREFILTER_PLUGIN,
            "status": status,
            "allow_live_gpu": self.allow_live_gpu,
            "backend": self.backend,
            "model_id": self.model_id,
            "endpoint_or_bin": self.endpoint_or_bin,
            "target_id": target_id,
            "target_kind": target_kind,
            "wav_path": wav_path.display().to_string(),
            "thresholds": thresholds,
            "expected_metric_fields": expected_metric_fields,
            "message": message,
        })
    }
}

impl AudioPrefilterEvaluator for ExternalModelPrefilterStub {
    fn backend_kind(&self) -> PrefilterBackendKind {
        self.backend
    }

    fn evaluate(
        &self,
        target_id: &str,
        _target_kind: PrefilterTargetKind,
        _wav_path: &Path,
        _thresholds: &AudioPrefilterThresholds,
    ) -> AudioResult<AudioPrefilterReport> {
        if !self.allow_live_gpu {
            return Err(AudioError::WorkerContract(format!(
                "Unconfigured / GPU locked (allow_live_gpu=false) for {:?} ({}) on target '{}'",
                self.backend, self.model_id, target_id
            )));
        }
        let Some(ref ep) = self.endpoint_or_bin else {
            return Err(AudioError::WorkerContract(format!(
                "Unconfigured external pre-filter plugin {:?} ({}): endpoint_or_bin is not set",
                self.backend, self.model_id
            )));
        };
        Err(AudioError::WorkerContract(format!(
            "External pre-filter plugin {:?} ({}) at '{}' is dry-run stub only; use build_dry_run_contract_json",
            self.backend, self.model_id, ep
        )))
    }
}
