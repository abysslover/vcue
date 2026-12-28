# vcue-audio 0.0.1

Layer 0 audio component for `vcue`. Pure Rust, zero network/process/thread/unsafe code, budget <= 100 MiB and <= 15 s.

## Contract

1. **WAV IO (`wav`)**: Reads and writes RIFF/WAVE PCM 16-bit and IEEE float32 (plus PCM 24/32-bit read). Rejects truncated or misaligned streams cleanly.
2. **Acoustic Metrics (`metrics`)**:
   - ITU-R BS.1770-4 K-weighting integrated loudness (`integrated_lufs`) and sample peak dBFS.
   - 20 ms short-time energy VAD (`detect_speech_bounds`).
   - 60 ms normalized autocorrelation median F0 (`estimate_median_f0_hz`).
   - Reverb decay tail from -12 dB to -45 dB relative to peak (`measure_reverb_tail_ms`).
   - God-vs-narrator acoustic separation (`check_god_vs_narrator_separation`): F0 ratio <= 0.90, pace ratio <= 0.92, tail ratio >= 1.30, pre-speech silence >= 1.40 s.
3. **VAD + ForcedAligner Audio Silence Floor Gating (`lip_gate`)**:
   - Consumes ForcedAligner intervals (or falls back to 20 ms energy VAD).
   - Enforces raised-cosine fade-out duration within `[100.0, 150.0]` ms.
   - Hard-clamps all strict non-speech WAV samples outside active + fade windows to exact `0.0_f32`, verifying the **WAV audio silence floor** (`silence_peak_abs == 0.0`, `silence_chatter_ratio == 0.0`). Visual video lip-motion stillness requires separate mouth-ROI visual inspection on rendered video frames.
4. **BGM Ducking Plan (`ducking`)**:
   - Generates deterministic external `ffmpeg` `sidechaincompress` filter graphs and argument lists with optional pre-speech silence muting windows. Never decodes/encodes audio in-process.
5. **External Audio Worker Contracts (`workers`)**:
   - Strict `#[serde(deny_unknown_fields)]` JSON schemas for `Qwen3Tts`, `Supertonic`, and `AceStep15` (`vcue.worker.tts/v1`, `vcue.worker.bgm/v1`) with round-trip verification (`actual_tts_text == tts_text`, 64-char SHA-256, non-empty license).
6. **A/V Sync Clock & Deterministic Chapter Audio Mixer (`sync`)**:
   - `AudioSyncClock` tracks frame-accurate playback position (`frame_for_elapsed_ms`, `audio_sample_for_frame`, `drift_frames`), maintaining `<= 0.05` frames drift (strictly `< 1.0` frame) across a 60-second (1440 frames @ 24 fps, 2,880,000 samples @ 48 kHz) simulation.
   - `build_chapter_audio_mix_wav` reads real WAVs (`VoiceMixSpan`, `BgmMixSpan`), resamples cleanly to the target sample rate, applies voice-active ducking (`duck_db`), base gain (`gain_db`), `source_in_ms`, and raised-cosine `fade_in_ms`/`fade_out_ms`, leaves uncovered gaps strictly silent (`0.0`), and writes a deterministic PCM16 master WAV via `write_wav_pcm16`.
