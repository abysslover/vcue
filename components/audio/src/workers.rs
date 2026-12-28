//! External audio worker JSON contracts for Qwen3-TTS, Supertonic, and ACE-Step 1.5.

use crate::lip_gate::TimeInterval;
use crate::{AudioError, AudioResult};
use serde::{Deserialize, Serialize};

pub const SCHEMA_TTS_WORKER_REQ: &str = "vcue.worker.tts/v1";
pub const SCHEMA_TTS_WORKER_RES: &str = "vcue.worker.tts_result/v1";
pub const SCHEMA_BGM_WORKER_REQ: &str = "vcue.worker.bgm/v1";
pub const SCHEMA_BGM_WORKER_RES: &str = "vcue.worker.bgm_result/v1";

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TtsEngine {
    Qwen3Tts,
    Supertonic,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BgmEngine {
    AceStep15,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TtsWorkerRequest {
    pub schema: String,
    pub engine: TtsEngine,
    pub voice_id: String,
    pub speaker: String,
    pub language: String,
    /// Canonical subtitle text (exact scripture/script text).
    pub text: String,
    /// Actual string passed to synthesis (may include allowed commas/pronunciation rules).
    pub tts_text: String,
    pub preset: String,
    pub speed: f32,
    #[serde(default)]
    pub ref_audio_sha256: Option<String>,
    #[serde(default)]
    pub effect: Option<String>,
    pub output_wav: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TtsWorkerResponse {
    pub schema: String,
    pub voice_id: String,
    pub wav_path: String,
    pub sha256: String,
    pub duration_sec: f64,
    /// Exact string that was synthesized; verified against `request.tts_text`.
    pub actual_tts_text: String,
    #[serde(default)]
    pub aligned_spans: Vec<TimeInterval>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct BgmWorkerRequest {
    pub schema: String,
    pub engine: BgmEngine,
    pub cue_id: String,
    pub chapter: String,
    pub mood: String,
    pub tempo_bpm: u32,
    pub duration_sec: f64,
    pub seed: u64,
    #[serde(default)]
    pub instruments: Vec<String>,
    pub output_wav: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct BgmWorkerResponse {
    pub schema: String,
    pub cue_id: String,
    pub wav_path: String,
    pub sha256: String,
    pub duration_sec: f64,
    pub lufs: f64,
    pub license: String,
}

pub fn validate_tts_roundtrip(
    req: &TtsWorkerRequest,
    res: &TtsWorkerResponse,
) -> AudioResult<()> {
    if req.schema != SCHEMA_TTS_WORKER_REQ {
        return Err(AudioError::WorkerContract(format!(
            "invalid TTS request schema '{}'",
            req.schema
        )));
    }
    if res.schema != SCHEMA_TTS_WORKER_RES {
        return Err(AudioError::WorkerContract(format!(
            "invalid TTS response schema '{}'",
            res.schema
        )));
    }
    if req.voice_id != res.voice_id {
        return Err(AudioError::WorkerContract(format!(
            "voice_id mismatch: req '{}' vs res '{}'",
            req.voice_id, res.voice_id
        )));
    }
    if res.actual_tts_text != req.tts_text {
        return Err(AudioError::WorkerContract(
            "synthesized actual_tts_text does not match requested tts_text".to_string(),
        ));
    }
    if res.sha256.len() != 64 || !res.sha256.chars().all(|c| c.is_ascii_hexdigit()) {
        return Err(AudioError::WorkerContract(
            "TTS response sha256 must be a 64-char hex digest".to_string(),
        ));
    }
    if res.duration_sec <= 0.0 {
        return Err(AudioError::WorkerContract(
            "TTS response duration_sec must be > 0".to_string(),
        ));
    }
    Ok(())
}

pub fn validate_bgm_roundtrip(
    req: &BgmWorkerRequest,
    res: &BgmWorkerResponse,
) -> AudioResult<()> {
    if req.schema != SCHEMA_BGM_WORKER_REQ {
        return Err(AudioError::WorkerContract(format!(
            "invalid BGM request schema '{}'",
            req.schema
        )));
    }
    if res.schema != SCHEMA_BGM_WORKER_RES {
        return Err(AudioError::WorkerContract(format!(
            "invalid BGM response schema '{}'",
            res.schema
        )));
    }
    if req.cue_id != res.cue_id {
        return Err(AudioError::WorkerContract(format!(
            "cue_id mismatch: req '{}' vs res '{}'",
            req.cue_id, res.cue_id
        )));
    }
    if res.license.trim().is_empty() {
        return Err(AudioError::WorkerContract(
            "BGM response license must be non-empty".to_string(),
        ));
    }
    if res.duration_sec <= 0.0 {
        return Err(AudioError::WorkerContract(
            "BGM response duration_sec must be > 0".to_string(),
        ));
    }
    Ok(())
}
