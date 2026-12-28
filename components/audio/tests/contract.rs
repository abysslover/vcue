use std::f64::consts::PI;
use vcue_audio::*;
use vcue_model::{AudioCue, BgmCue, VoiceProfile};

fn make_sine_with_tail(
    sr: u32,
    freq_hz: f64,
    pre_sil_sec: f64,
    tone_sec: f64,
    tail_sec: f64,
    amp: f32,
) -> WavAudio {
    let pre = (pre_sil_sec * (sr as f64)).round() as usize;
    let tone = (tone_sec * (sr as f64)).round() as usize;
    let tail = (tail_sec * (sr as f64)).round() as usize;
    let mut samples = Vec::with_capacity(pre + tone + tail);
    samples.resize(pre, 0.0_f32);
    for i in 0..tone {
        let t = (i as f64) / (sr as f64);
        samples.push(((2.0 * PI * freq_hz * t).sin() as f32) * amp);
    }
    // Exponential decay from 0 dB down to -55 dB over tail_sec
    let decay_rate = if tail > 0 { 6.33 / (tail as f64) } else { 0.0 };
    for i in 0..tail {
        let t = ((tone + i) as f64) / (sr as f64);
        let env = (-decay_rate * (i as f64)).exp() as f32;
        samples.push(((2.0 * PI * freq_hz * t).sin() as f32) * amp * env);
    }
    WavAudio {
        sample_rate: sr,
        channels: 1,
        samples,
    }
}

#[test]
fn wav_pcm16_and_float32_roundtrip() {
    let orig = make_sine_with_tail(24_000, 110.0, 0.05, 0.25, 0.05, 0.45);
    let b16 = write_wav_bytes(&orig, WavFormat::Pcm16).expect("write pcm16");
    let r16 = read_wav_bytes(&b16).expect("read pcm16");
    assert_eq!(r16.sample_rate, 24_000);
    assert_eq!(r16.frame_count(), orig.frame_count());
    let max_err_16 = orig
        .samples
        .iter()
        .zip(&r16.samples)
        .map(|(a, b)| (a - b).abs())
        .fold(0.0_f32, f32::max);
    assert!(max_err_16 < 1e-4, "pcm16 roundtrip err={max_err_16}");

    let b32 = write_wav_bytes(&orig, WavFormat::Float32).expect("write f32");
    let r32 = read_wav_bytes(&b32).expect("read f32");
    assert_eq!(r32.samples, orig.samples);
    assert!(read_wav_bytes(b"NOT_A_WAV").is_err());
}

#[test]
fn metrics_lufs_f0_tail_and_god_vs_narrator_separation() {
    let sr = 24_000;
    // Narrator: ~95 Hz, shorter tail (~120 ms), faster pace
    let narr_wav = make_sine_with_tail(sr, 95.0, 0.10, 1.80, 0.20, 0.30);
    // God: ~76 Hz (ratio 0.80 <= 0.90), >= 1.5s pre-silence, longer tail (~380 ms, ratio > 1.30), slower pace
    let god_wav = make_sine_with_tail(sr, 76.0, 1.55, 2.50, 0.65, 0.30);

    let narr_m = analyze_voice(&narr_wav, Some(10));
    let god_m = analyze_voice(&god_wav, Some(14));

    assert!(narr_m.lufs > -25.0 && narr_m.lufs < -5.0, "lufs={}", narr_m.lufs);
    let nf0 = narr_m.f0_hz.expect("narrator f0");
    let gf0 = god_m.f0_hz.expect("god f0");
    assert!((nf0 - 95.0).abs() < 3.0, "narrator f0={nf0}");
    assert!((gf0 - 76.0).abs() < 3.0, "god f0={gf0}");
    assert!(god_m.reverb_tail_ms > narr_m.reverb_tail_ms * 1.30);

    let sep = check_god_vs_narrator_separation(&god_m, &narr_m);
    assert!(sep.pass, "expected pass, failures={:?}", sep.failures);

    // Same voice against itself must FAIL separation
    let bad = check_god_vs_narrator_separation(&narr_m, &narr_m);
    assert!(!bad.pass);
    assert!(!bad.failures.is_empty());
}

#[test]
fn silence_lip_gating_hard_clamps_to_zero_with_cosine_fade() {
    let sr = 24_000u32;
    let total = sr as usize * 3; // 3.0 seconds
    // Fill entire track with low-level room noise (0.02) + loud speech in [0.5s, 1.5s]
    let mut samples = Vec::with_capacity(total);
    for i in 0..total {
        let t = (i as f64) / (sr as f64);
        let noise = 0.02_f32 * ((2.0 * PI * 60.0 * t).sin() as f32);
        let speech = if (0.5..=1.5).contains(&t) {
            0.40_f32 * ((2.0 * PI * 140.0 * t).sin() as f32)
        } else {
            0.0
        };
        samples.push(noise + speech);
    }
    let wav = WavAudio {
        sample_rate: sr,
        channels: 1,
        samples,
    };

    let mut cue = AudioCue {
        id: "cue_01".to_string(),
        speaker: "speaker_a".to_string(),
        text: "sample line".to_string(),
        tts_text: None,
        wav_path: None,
        start_ms: 0,
        end_ms: 3000,
        speech_spans_ms: vec![[500, 1500]],
        silence_clamped: false,
        fade_ms: 120,
    };

    // Out-of-bounds fade_out_ms (<100 or >150) must be rejected
    let bad_cfg = LipGateConfig {
        fade_out_ms: 50.0,
        ..Default::default()
    };
    assert!(apply_lip_gating_for_cue(&wav, &mut cue, &bad_cfg).is_err());

    let cfg = LipGateConfig {
        fade_out_ms: 120.0,
        ..Default::default()
    };
    let res = apply_lip_gating_for_cue(&wav, &mut cue, &cfg).expect("lip gating");
    assert!(cue.silence_clamped);
    assert_eq!(cue.fade_ms, 120);
    assert_eq!(res.silence_peak_abs, 0.0, "strict silence must be exact 0.0");
    assert_eq!(res.silence_chatter_ratio, 0.0, "0% silence lip chatter required");
    assert!(res.clamped_frames > sr as usize);

    // Inside active speech (~1.0s) audio is preserved
    let mid_peak = res.gated_audio.samples[23_500..24_500]
        .iter()
        .map(|s| s.abs())
        .fold(0.0_f32, f32::max);
    assert!(mid_peak > 0.35);

    // After fade-out completes (1.5s + 0.12s = 1.62s -> check 1.65s..3.0s) EVERY sample is bitwise 0.0
    let tail_start = (1.65 * (sr as f64)) as usize;
    assert!(res.gated_audio.samples[tail_start..].iter().all(|&s| s == 0.0));
}

#[test]
fn bgm_ducking_plan_and_worker_contracts() {
    let bgm = BgmCue {
        id: "bgm_ch".to_string(),
        title_ko: "대표곡".to_string(),
        instruments: vec!["daegum".to_string(), "cello".to_string()],
        file_path: Some("private/bgm/theme.wav".to_string()),
        sha256: Some("a".repeat(64)),
        duck_db: -11.0,
        license: "CC0".to_string(),
    };
    let plan = build_ducking_plan_for_bgm_cue(
        &bgm,
        "private/vox/master.wav",
        "private/mix/out.wav",
        &DuckingConfig::default(),
        &[SilenceMuteWindow {
            start_sec: 10.0,
            end_sec: 11.5,
            why: "pre-speech silence".to_string(),
        }],
    )
    .expect("ducking plan");
    assert!(plan.filter_complex.contains("sidechaincompress="));
    assert!(plan.filter_complex.contains("between(t,10.000,11.500)"));
    assert!(plan.ffmpeg_args.contains(&"-filter_complex".to_string()));

    let profile = VoiceProfile {
        id: "vp_01".to_string(),
        speaker: "narrator".to_string(),
        engine: "qwen3_tts".to_string(),
        preset: "M5".to_string(),
        speed: 0.96,
        effect: None,
        f0_target_hz: Some(88.0),
        tail_target_ms: Some(120.0),
        ref_wav: None,
    };
    let cue = AudioCue {
        id: "vc_01".to_string(),
        speaker: "narrator".to_string(),
        text: "original text".to_string(),
        tts_text: Some("original, text".to_string()),
        wav_path: None,
        start_ms: 0,
        end_ms: 2000,
        speech_spans_ms: vec![[100, 1800]],
        silence_clamped: false,
        fade_ms: 120,
    };
    let tts_req = build_tts_request_from_profile(&profile, &cue, "ko", "out.wav");
    assert_eq!(tts_req.engine, TtsEngine::Qwen3Tts);
    let tts_res = TtsWorkerResponse {
        schema: SCHEMA_TTS_WORKER_RES.to_string(),
        voice_id: "vc_01".to_string(),
        wav_path: "out.wav".to_string(),
        sha256: "b".repeat(64),
        duration_sec: 2.0,
        actual_tts_text: "original, text".to_string(),
        aligned_spans: vec![TimeInterval {
            start_sec: 0.1,
            end_sec: 1.8,
            label: Some("word".to_string()),
        }],
    };
    assert!(validate_tts_roundtrip(&tts_req, &tts_res).is_ok());

    let mut bad_res = tts_res.clone();
    bad_res.actual_tts_text = "mutated text".to_string();
    assert!(validate_tts_roundtrip(&tts_req, &bad_res).is_err());

    let bgm_req = BgmWorkerRequest {
        schema: SCHEMA_BGM_WORKER_REQ.to_string(),
        engine: BgmEngine::AceStep15,
        cue_id: "bgm_ch".to_string(),
        chapter: "ch".to_string(),
        mood: "solemn".to_string(),
        tempo_bpm: 72,
        duration_sec: 60.0,
        seed: 42,
        instruments: vec!["strings".to_string()],
        output_wav: "bgm.wav".to_string(),
    };
    let bgm_res = BgmWorkerResponse {
        schema: SCHEMA_BGM_WORKER_RES.to_string(),
        cue_id: "bgm_ch".to_string(),
        wav_path: "bgm.wav".to_string(),
        sha256: "c".repeat(64),
        duration_sec: 60.0,
        lufs: -16.0,
        license: "Apache-2.0".to_string(),
    };
    assert!(validate_bgm_roundtrip(&bgm_req, &bgm_res).is_ok());
}

#[test]
fn audio_sync_clock_60s_drift_under_one_frame() {
    let fps = 24.0_f64;
    let sample_rate = 48_000_u32;
    let total_frames = 1440_u64; // 60 seconds @ 24 fps
    let step_ms = 1000.0_f64 / fps;

    let mut clock = AudioSyncClock::new(fps, sample_rate).expect("create sync clock");
    let mut max_abs_drift = 0.0_f64;

    for frame in 1..=total_frames {
        clock.advance_ms(step_ms);
        assert_eq!(clock.video_frame, frame, "frame mismatch at step {frame}");
        let expected_sample = AudioSyncClock::audio_sample_for_frame(frame, fps, sample_rate);
        assert_eq!(clock.audio_sample, expected_sample);
        let drift = AudioSyncClock::drift_frames(
            clock.video_frame,
            clock.audio_sample,
            fps,
            sample_rate,
        )
        .abs();
        if drift > max_abs_drift {
            max_abs_drift = drift;
        }
        assert!(
            drift <= 0.05,
            "sync drift {drift:.6} exceeded 0.05 frames at step {frame}"
        );
    }

    assert_eq!(clock.video_frame, 1440);
    assert_eq!(clock.audio_sample, 2_880_000);
    assert_eq!(AudioSyncClock::frame_for_elapsed_ms(60_000.0, fps), 1440);
    assert!(
        max_abs_drift <= 0.05 && max_abs_drift < 1.0,
        "max_abs_drift={max_abs_drift}"
    );
}

#[test]
fn chapter_audio_mix_wav_silence_gap_fades_and_voice_ducking() {
    use std::path::PathBuf;

    let base = std::env::var_os("TMPDIR")
        .map(PathBuf::from)
        .unwrap_or_else(std::env::temp_dir);
    let work = base.join("vcue_audio_chapter_mix_test");
    let _ = std::fs::remove_dir_all(&work);
    std::fs::create_dir_all(&work).expect("create audio test work dir");

    // 1. Voice WAV: 1.0s mono 24 kHz sine at 180 Hz (tests resampling 24k -> 48k + mono -> stereo)
    let voice_sr = 24_000_u32;
    let voice_len = voice_sr as usize;
    let mut voice_samples = Vec::with_capacity(voice_len);
    for i in 0..voice_len {
        let t = (i as f64) / (voice_sr as f64);
        voice_samples.push(((2.0 * PI * 180.0 * t).sin() as f32) * 0.35);
    }
    let voice_wav = WavAudio {
        sample_rate: voice_sr,
        channels: 1,
        samples: voice_samples,
    };
    let voice_path = work.join("voice.wav");
    write_wav_pcm16(&voice_path, &voice_wav).expect("write voice wav");

    // 2. BGM WAV: 6.0s stereo 48 kHz steady tone at 880 Hz (amp 0.40)
    let master_sr = 48_000_u32;
    let bgm_frames = (master_sr as usize) * 6;
    let mut bgm_samples = Vec::with_capacity(bgm_frames * 2);
    for i in 0..bgm_frames {
        let t = (i as f64) / (master_sr as f64);
        let s = ((2.0 * PI * 880.0 * t).sin() as f32) * 0.40;
        bgm_samples.push(s);
        bgm_samples.push(s);
    }
    let bgm_wav = WavAudio {
        sample_rate: master_sr,
        channels: 2,
        samples: bgm_samples,
    };
    let bgm_path = work.join("bgm.wav");
    write_wav_pcm16(&bgm_path, &bgm_wav).expect("write bgm wav");

    let out_mix = work.join("chapter_master.wav");
    let voices = vec![VoiceMixSpan {
        audio_path: voice_path.clone(),
        start_sec: 1.5,
    }];
    let bgms = vec![
        BgmMixSpan {
            audio_path: bgm_path.clone(),
            start_sec: 0.0,
            end_sec: 3.5,
            source_in_ms: 200,
            source_out_ms: None,
            gain_db: 0.0,
            duck_db: -12.0,
            fade_in_ms: 250,
            fade_out_ms: 250,
            loop_audio: false,
            mute_windows: Vec::new(),
        },
        BgmMixSpan {
            audio_path: bgm_path.clone(),
            start_sec: 4.5,
            end_sec: 6.0,
            source_in_ms: 0,
            source_out_ms: None,
            gain_db: -3.0,
            duck_db: -12.0,
            fade_in_ms: 200,
            fade_out_ms: 200,
            loop_audio: false,
            mute_windows: Vec::new(),
        },
    ];

    let mix = build_chapter_audio_mix_wav(6.0, master_sr, &voices, &bgms, &out_mix)
        .expect("build chapter mix wav");
    assert_eq!(mix.sample_rate, master_sr);
    assert_eq!(mix.channels, 2);
    assert_eq!(mix.frame_count(), (master_sr as usize) * 6);
    assert!(out_mix.is_file());

    // Round-trip read from disk
    let reloaded = read_wav_file(&out_mix).expect("read back master wav");
    assert_eq!(reloaded.sample_rate, master_sr);
    assert_eq!(reloaded.channels, 2);
    assert_eq!(reloaded.frame_count(), mix.frame_count());

    let mono = mix.to_mono_f64();
    let window_rms = |s0: f64, s1: f64| -> f64 {
        let a = (s0 * master_sr as f64) as usize;
        let b = (s1 * master_sr as f64) as usize;
        let sq: f64 = mono[a..b].iter().map(|&x| x * x).sum();
        (sq / ((b - a) as f64)).sqrt()
    };

    // 1. Strict silence gap in [3.55s .. 4.45s] (uncovered by BGM and voice)
    let gap_a = (3.55 * master_sr as f64) as usize;
    let gap_b = (4.45 * master_sr as f64) as usize;
    assert!(
        mono[gap_a..gap_b].iter().all(|&s| s == 0.0),
        "uncovered BGM silence gap must be strictly 0.0"
    );

    // 2. Fade-in ramp at start of span 1 and fade-out ramp at end of span 1
    let rms_fade_in_start = window_rms(0.0, 0.05);
    let rms_steady_bgm = window_rms(0.6, 1.1);
    let rms_fade_out_end = window_rms(3.45, 3.50);
    assert_eq!(mono[0], 0.0, "fade-in must start at 0.0");
    assert!(
        rms_fade_in_start < rms_steady_bgm * 0.25,
        "fade-in start rms {rms_fade_in_start:.4} should be well below steady {rms_steady_bgm:.4}"
    );
    assert!(
        rms_fade_out_end < rms_steady_bgm * 0.25,
        "fade-out end rms {rms_fade_out_end:.4} should be well below steady {rms_steady_bgm:.4}"
    );

    // 3. Voice-active ducking check: build voice-only reference and subtract from mix during [1.8s..2.3s]
    let voice_only_path = work.join("voice_only.wav");
    let voice_only =
        build_chapter_audio_mix_wav(6.0, master_sr, &voices, &[], &voice_only_path)
            .expect("build voice-only reference");
    let v_mono = voice_only.to_mono_f64();
    let da = (1.8 * master_sr as f64) as usize;
    let db = (2.3 * master_sr as f64) as usize;
    let ducked_bgm_rms = {
        let sq: f64 = mono[da..db]
            .iter()
            .zip(&v_mono[da..db])
            .map(|(m, v)| {
                let b = m - v;
                b * b
            })
            .sum();
        (sq / ((db - da) as f64)).sqrt()
    };
    let duck_ratio = ducked_bgm_rms / rms_steady_bgm;
    // -12 dB attenuation -> expected ratio ~ 0.251
    assert!(
        duck_ratio < 0.35 && duck_ratio > 0.15,
        "expected ~ -12 dB BGM ducking (ratio ~0.25), got ratio={duck_ratio:.3} (ducked={ducked_bgm_rms:.4}, steady={rms_steady_bgm:.4})"
    );
}
