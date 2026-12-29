//! Pure-Rust audio component for `vcue` (Layer 0).
//!
//! Provides:
//! - WAV PCM16/float32 IO (`wav`)
//! - ITU-R BS.1770 LUFS, 60 ms autocorrelation F0, reverb tail, God-vs-narrator separation (`metrics`)
//! - VAD + ForcedAligner Silence Lip-Gating (`lip_gate`) with 0.0 hard-clamp + 100-150 ms cosine fade
//! - BGM `sidechaincompress` ducking plan (`ducking`)
//! - Frame-accurate A/V sync clock and pure-Rust chapter audio mixer (`sync`)
//! - Real-time streaming GUI audio playback engine (`playback`)
//! - Pluggable CPU DSP & future GPU ML audio pre-filter screening (`prefilter`)
//! - Qwen3-TTS / Supertonic / ACE-Step 1.5 worker JSON contracts (`workers`)

pub mod bgm_duck;
pub mod ducking;
pub mod lip_gate;
pub mod metrics;
pub mod playback;
mod playback_sink;
mod playback_stream;
pub mod prefilter;
pub mod sync;
pub mod wav;
pub mod workers;

pub use ducking::{
    build_bgm_ducking_plan, build_bgm_ducking_plan_with_duration, DuckingConfig, DuckingPlan,
    SilenceMuteWindow,
};
pub use lip_gate::{
    apply_silence_lip_gating, measure_silence_chatter, LipGateConfig, LipGateResult, TimeInterval,
    DEFAULT_FADE_MS, MAX_FADE_MS, MIN_FADE_MS,
};
pub use metrics::{
    analyze_voice, check_god_vs_narrator_separation, detect_speech_bounds, estimate_median_f0_hz,
    integrated_lufs, measure_reverb_tail_ms, measure_voice_edge_silence_file, sample_peak_dbfs,
    GodSeparationReport, SpeechBounds, VoiceEdgeSilence, VoiceMetrics, SILENCE_DB_FLOOR,
    VOICE_EDGE_SILENCE_THRESHOLD_DB, VOICE_EDGE_SILENCE_WARN_SECS,
};
pub use playback::{
    audio_clock_position_from_samples, detect_audio_backend_with_inputs,
    detect_available_audio_backend, duration_to_samples, pipe_sink_clamped_samples,
    samples_to_duration, AudioPlaybackState, AudioSinkBackend, ChapterAudioPlayer,
    PLAYBACK_CHANNELS, PLAYBACK_SAMPLE_RATE, STREAM_CHUNK_FRAMES,
};
pub use prefilter::{
    AudioPrefilterEvaluator, AudioPrefilterMetrics, AudioPrefilterReport, AudioPrefilterThresholds,
    DspBaselineEvaluator, ExternalModelPrefilterStub, PrefilterBackendKind, PrefilterTargetKind,
    PrefilterTier, SCHEMA_AUDIO_PREFILTER_PLUGIN,
};
pub use bgm_duck::{
    compute_hard_mute_window_gain, evaluate_smooth_duck_db, evaluate_waveform_window_gain,
    has_smooth_duck_windows, smoothstep_window_factor,
};
pub use sync::{
    audio_sample_for_frame, build_chapter_audio_mix_wav, build_chapter_audio_mix_with_gains,
    build_chapter_audio_mix_with_stems, drift_frames, frame_for_elapsed_ms,
    render_bgm_track_only_wav, AudioSyncClock, BgmMixSpan, BgmMuteWindow, VoiceMixSpan,
};
pub use wav::{
    read_wav_bytes, read_wav_file, read_wav_frames_f32, read_wav_header, write_wav_bytes,
    write_wav_file, write_wav_pcm16, WavAudio, WavFormat, WavHeader,
};
pub use workers::{
    validate_bgm_roundtrip, validate_tts_roundtrip, BgmEngine, BgmWorkerRequest, BgmWorkerResponse,
    TtsEngine, TtsWorkerRequest, TtsWorkerResponse, SCHEMA_BGM_WORKER_REQ, SCHEMA_BGM_WORKER_RES,
    SCHEMA_TTS_WORKER_REQ, SCHEMA_TTS_WORKER_RES,
};

use vcue_model::{AudioCue, BgmCue, VoiceProfile};

#[derive(Debug, thiserror::Error)]
pub enum AudioError {
    #[error("WAV error: {0}")]
    Wav(String),
    #[error("Invalid audio configuration: {0}")]
    InvalidConfig(String),
    #[error("Audio playback error: {0}")]
    Playback(String),
    #[error("Worker contract error: {0}")]
    WorkerContract(String),
    #[error("IO error at {path}: {source}")]
    Io {
        path: String,
        #[source]
        source: std::io::Error,
    },
}

pub type AudioResult<T> = Result<T, AudioError>;

/// Convert `vcue_model::AudioCue::speech_spans_ms` into relative `TimeInterval` spans (seconds).
pub fn intervals_from_audio_cue(cue: &AudioCue) -> Vec<TimeInterval> {
    cue.speech_spans_ms
        .iter()
        .filter(|span| span[1] > span[0])
        .map(|span| TimeInterval {
            start_sec: (span[0] as f64) / 1000.0,
            end_sec: (span[1] as f64) / 1000.0,
            label: Some(cue.id.clone()),
        })
        .collect()
}

/// Apply Silence Lip-Gating using an `AudioCue`'s `speech_spans_ms` and update its gating flags.
pub fn apply_lip_gating_for_cue(
    audio: &WavAudio,
    cue: &mut AudioCue,
    cfg: &LipGateConfig,
) -> AudioResult<LipGateResult> {
    let spans = intervals_from_audio_cue(cue);
    let result = apply_silence_lip_gating(audio, &spans, cfg)?;
    cue.silence_clamped = result.silence_peak_abs == 0.0 && result.silence_chatter_ratio == 0.0;
    cue.fade_ms = cfg.fade_out_ms.round() as u32;
    Ok(result)
}

/// Build an `ffmpeg` BGM `sidechaincompress` ducking plan directly from a `vcue_model::BgmCue`.
pub fn build_ducking_plan_for_bgm_cue(
    bgm: &BgmCue,
    voice_input: &str,
    output_path: &str,
    cfg: &DuckingConfig,
    mute_windows: &[SilenceMuteWindow],
) -> AudioResult<DuckingPlan> {
    let bgm_path = bgm.file_path.as_deref().ok_or_else(|| {
        AudioError::InvalidConfig(format!("BGM cue '{}' has no file_path set", bgm.id))
    })?;
    let mut effective_cfg = cfg.clone();
    effective_cfg.bgm_base_gain_db = bgm.duck_db as f64;
    build_bgm_ducking_plan(bgm_path, voice_input, output_path, &effective_cfg, mute_windows)
}

/// Build a `TtsWorkerRequest` from a `vcue_model::VoiceProfile` and `vcue_model::AudioCue`.
pub fn build_tts_request_from_profile(
    profile: &VoiceProfile,
    cue: &AudioCue,
    language: &str,
    output_wav: &str,
) -> TtsWorkerRequest {
    let engine = if profile.engine.to_ascii_lowercase().contains("qwen") {
        TtsEngine::Qwen3Tts
    } else {
        TtsEngine::Supertonic
    };
    TtsWorkerRequest {
        schema: SCHEMA_TTS_WORKER_REQ.to_string(),
        engine,
        voice_id: cue.id.clone(),
        speaker: profile.speaker.clone(),
        language: language.to_string(),
        text: cue.text.clone(),
        tts_text: cue.tts_text.clone().unwrap_or_else(|| cue.text.clone()),
        preset: profile.preset.clone(),
        speed: profile.speed,
        ref_audio_sha256: None,
        effect: profile.effect.clone(),
        output_wav: output_wav.to_string(),
    }
}
