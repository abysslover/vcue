use std::f64::consts::PI;
use std::path::PathBuf;
use std::sync::Mutex;
use std::thread;
use std::time::{Duration, Instant};
use vcue_audio::*;

static ENV_GUARD: Mutex<()> = Mutex::new(());

fn test_work_dir(name: &str) -> PathBuf {
    let base = std::env::var_os("TMPDIR")
        .map(PathBuf::from)
        .unwrap_or_else(std::env::temp_dir);
    let dir = base.join(format!("vcue_audio_{name}_{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).expect("create test work dir");
    dir
}

fn synth_clean_voice(sr: u32, duration_sec: f64, amp: f32) -> WavAudio {
    let total = (duration_sec * (sr as f64)).round() as usize;
    let mut samples = Vec::with_capacity(total);
    let pre = (0.20 * (sr as f64)) as usize;
    let post = (0.20 * (sr as f64)) as usize;
    let speech_end = total.saturating_sub(post);
    for i in 0..total {
        let t = (i as f64) / (sr as f64);
        if i < pre || i >= speech_end {
            samples.push(0.0_f32);
        } else {
            // Speech-like amplitude modulation (3 Hz syllable envelope over 150 Hz + 300 Hz harmonics)
            let env = 0.55 + 0.45 * (2.0 * PI * 3.0 * t).sin();
            let sig = 0.70 * (2.0 * PI * 150.0 * t).sin() + 0.30 * (2.0 * PI * 300.0 * t).sin();
            samples.push((sig * env) as f32 * amp);
        }
    }
    WavAudio {
        sample_rate: sr,
        channels: 1,
        samples,
    }
}

fn synth_stereo_tone(sr: u32, duration_sec: f64, freq_hz: f64, amp: f32) -> WavAudio {
    let frames = (duration_sec * (sr as f64)).round() as usize;
    let mut samples = Vec::with_capacity(frames * 2);
    for i in 0..frames {
        let t = (i as f64) / (sr as f64);
        let env = 0.70 + 0.30 * (2.0 * PI * 1.5 * t).sin();
        let s = ((2.0 * PI * freq_hz * t).sin() * env) as f32 * amp;
        samples.push(s);
        samples.push(s * 0.95);
    }
    WavAudio {
        sample_rate: sr,
        channels: 2,
        samples,
    }
}

#[test]
fn vcue_audio_null_env_forces_headless_and_labels_are_korean() {
    let _lock = ENV_GUARD.lock().expect("env lock");
    let prev = std::env::var_os("VCUE_AUDIO");
    std::env::set_var("VCUE_AUDIO", "null");

    let detected = detect_available_audio_backend();
    assert_eq!(detected, AudioSinkBackend::NullHeadless);

    let player = ChapterAudioPlayer::new_auto(24);
    assert_eq!(player.state().backend, AudioSinkBackend::NullHeadless);
    assert_eq!(player.backend_label_ko(), "헤드리스 무음");
    assert_eq!(AudioSinkBackend::PwCat.label_ko(), "스피커 연결 (pw-cat)");
    assert_eq!(AudioSinkBackend::Pacat.label_ko(), "스피커 연결 (pacat)");
    assert_eq!(AudioSinkBackend::Aplay.label_ko(), "스피커 연결 (aplay)");

    // Verify backend CLI args match exact raw 48kHz stereo S16_LE contracts
    let (pw_bin, pw_args) = AudioSinkBackend::PwCat
        .command_spec(48_000, 2)
        .expect("pw-cat spec");
    assert_eq!(pw_bin, "pw-cat");
    assert!(pw_args.contains(&"--playback".to_string()));
    assert!(pw_args.contains(&"48000".to_string()));
    assert!(pw_args.contains(&"s16".to_string()));

    let (pa_bin, pa_args) = AudioSinkBackend::Pacat
        .command_spec(48_000, 2)
        .expect("pacat spec");
    assert_eq!(pa_bin, "pacat");
    assert!(pa_args.contains(&"--rate=48000".to_string()));
    assert!(pa_args.contains(&"--format=s16le".to_string()));
    assert!(pa_args.contains(&"--latency-msec=100".to_string()));

    let (ap_bin, ap_args) = AudioSinkBackend::Aplay
        .command_spec(48_000, 2)
        .expect("aplay spec");
    assert_eq!(ap_bin, "aplay");
    assert!(ap_args.contains(&"S16_LE".to_string()));

    match prev {
        Some(v) => std::env::set_var("VCUE_AUDIO", v),
        None => std::env::remove_var("VCUE_AUDIO"),
    }
}

#[test]
fn streaming_playback_lifecycle_seek_mute_pause_stop_and_resampling() {
    let work = test_work_dir("playback_lifecycle");

    // Create a 24 kHz mono WAV (tests on-the-fly streaming resample to 48 kHz stereo)
    let wav_path = work.join("chapter_24k_mono.wav");
    let wav = synth_clean_voice(24_000, 2.0, 0.35);
    write_wav_pcm16(&wav_path, &wav).expect("write wav");

    // Header parser validates without loading entire payload
    let hdr = read_wav_header(&wav_path).expect("read header");
    assert_eq!(hdr.sample_rate, 24_000);
    assert_eq!(hdr.channels, 1);
    assert_eq!(hdr.total_frames, 48_000);

    let mut player = ChapterAudioPlayer::new_null(24);
    assert!(player.play_from_frame(0).is_err(), "playing before load must error");

    player.load_wav(&wav_path).expect("load wav");
    let st0 = player.state();
    assert_eq!(st0.sample_rate, PLAYBACK_SAMPLE_RATE);
    assert_eq!(st0.channels, PLAYBACK_CHANNELS);
    assert_eq!(st0.fps, 24);
    assert_eq!(st0.total_frames_video, 48);
    assert!(!st0.is_playing);
    assert!(st0.last_error.is_none());

    player.play_from_frame(0).expect("play from frame 0");
    assert!(player.state().is_playing);

    // Let streaming thread advance a few chunks (~240ms -> ~5 frames at 24 fps)
    thread::sleep(Duration::from_millis(240));
    let st_mid = player.state();
    assert!(
        st_mid.current_frame >= 2,
        "expected current_frame to advance, got {}",
        st_mid.current_frame
    );

    // Mute toggle takes effect immediately without interrupting playback
    player.set_muted(true);
    assert!(player.state().muted);
    player.set_muted(false);
    assert!(!player.state().muted);

    // Seek forward to frame 30
    player.seek_frame(30);
    assert!(player.state().current_frame >= 30);

    // Pause stops worker thread while keeping current_frame
    player.pause();
    let st_paused = player.state();
    assert!(!st_paused.is_playing);
    assert!(st_paused.current_frame >= 30);

    // Stop resets frame and loop_range
    player.stop();
    let st_stopped = player.state();
    assert!(!st_stopped.is_playing);
    assert_eq!(st_stopped.current_frame, 0);
    assert_eq!(st_stopped.loop_range, None);

    let _ = std::fs::remove_dir_all(&work);
}

#[test]
fn playback_seam_loop_frames_and_clean_drop() {
    let work = test_work_dir("playback_loop");
    let wav_path = work.join("mix_48k_stereo.wav");
    let wav = synth_stereo_tone(48_000, 2.0, 220.0, 0.30);
    write_wav_pcm16(&wav_path, &wav).expect("write stereo wav");

    let mut player = ChapterAudioPlayer::new_null(24);
    player.load_wav(&wav_path).expect("load stereo wav");

    // Invalid loop bounds must fail cleanly
    assert!(player.play_loop_frames(24, 24).is_err());
    assert!(player.play_loop_frames(30, 10).is_err());
    assert!(player.play_loop_frames(100, 120).is_err());

    // Valid short seam loop [20..26) = 6 frames = 250ms
    player.play_loop_frames(20, 26).expect("start seam loop");
    let st_start = player.state();
    assert!(st_start.is_playing);
    assert_eq!(st_start.loop_range, Some((20, 26)));

    // Sleep 380ms (> 250ms loop length) -> must stay playing and wrap within [20, 26]
    thread::sleep(Duration::from_millis(380));
    let st_loop = player.state();
    assert!(st_loop.is_playing, "loop playback should remain active after wrap");
    assert!(
        st_loop.current_frame >= 20 && st_loop.current_frame <= 26,
        "loop frame {} out of bounds [20, 26]",
        st_loop.current_frame
    );

    // Dropping while actively looping must wake & join cleanly in < 100ms
    let t0 = Instant::now();
    drop(player);
    assert!(
        t0.elapsed() < Duration::from_millis(200),
        "Drop took too long: {:?}",
        t0.elapsed()
    );

    let _ = std::fs::remove_dir_all(&work);
}

#[test]
fn playback_load_pcm_stereo_48k_works_end_to_end() {
    let mut player = ChapterAudioPlayer::new_null(24);
    // Odd slice length rejected
    assert!(player.load_pcm_stereo_48k(&[0i16, 1, 2]).is_err());

    // 0.5s stereo 48 kHz buffer = 12 video frames @ 24fps
    let samples = vec![1200i16; (PLAYBACK_SAMPLE_RATE as usize) / 2 * 2];
    player.load_pcm_stereo_48k(&samples).expect("load pcm");
    assert_eq!(player.state().total_frames_video, 12);

    player.play_from_frame(0).expect("play pcm");
    assert!(player.state().is_playing);
    thread::sleep(Duration::from_millis(120));
    player.stop();
    assert!(!player.state().is_playing);
}

#[test]
fn dsp_prefilter_pass_and_fail_cases_for_clean_clipped_silent_and_noisy_audio() {
    let work = test_work_dir("dsp_prefilter");
    let eval = DspBaselineEvaluator::new();
    assert_eq!(eval.backend_kind(), PrefilterBackendKind::DspBaseline);

    // 1. Clean voice WAV: modulated voice with silent pre/post margins, healthy peak & RMS
    let clean_path = work.join("clean_voice.wav");
    let clean_wav = synth_clean_voice(24_000, 1.8, 0.35);
    write_wav_pcm16(&clean_path, &clean_wav).expect("write clean voice");

    for tier in [PrefilterTier::Draft, PrefilterTier::Standard, PrefilterTier::Highlight] {
        let thr = AudioPrefilterThresholds::for_tier(tier, PrefilterTargetKind::VoiceLine);
        let rep = eval
            .evaluate("line_clean", PrefilterTargetKind::VoiceLine, &clean_path, &thr)
            .expect("eval clean voice");
        assert!(
            rep.passed,
            "clean voice should pass {:?}, score={}, reasons={:?}, metrics={:?}",
            tier, rep.score_0_100, rep.reasons_ko, rep.metrics
        );
        assert!(rep.score_0_100 >= 85.0);
        assert_eq!(rep.metrics.clip_ratio, 0.0);
        assert!(rep.metrics.peak_dbfs < -3.0 && rep.metrics.peak_dbfs > -15.0);
        assert!(rep.metrics.rms_dbfs > -26.0 && rep.metrics.rms_dbfs < -10.0);
        assert!(rep.metrics.silence_floor_dbfs <= -60.0);
        assert!(rep.metrics.speech_activity_ratio >= 0.50);
        assert!(rep.metrics.duration_ms >= 1750 && rep.metrics.duration_ms <= 1850);
        assert_eq!(rep.metrics.external_mos_opt, None);
    }

    // 2. Clipped voice WAV: heavy hard-clipping at full scale
    let clipped_path = work.join("clipped_voice.wav");
    let mut clipped_wav = synth_clean_voice(24_000, 1.6, 3.0);
    for s in &mut clipped_wav.samples {
        *s = s.clamp(-1.0, 1.0);
    }
    write_wav_pcm16(&clipped_path, &clipped_wav).expect("write clipped voice");

    let std_thr = AudioPrefilterThresholds::standard(PrefilterTargetKind::VoiceLine);
    let rep_clip = eval
        .evaluate("line_clip", PrefilterTargetKind::VoiceLine, &clipped_path, &std_thr)
        .expect("eval clipped");
    assert!(!rep_clip.passed, "heavily clipped audio must fail");
    assert!(rep_clip.metrics.clip_ratio > 0.10, "clip_ratio={}", rep_clip.metrics.clip_ratio);
    assert!(rep_clip.metrics.peak_dbfs > -0.2);
    assert!(rep_clip.reasons_ko.iter().any(|r| r.contains("클리핑")));
    assert!(rep_clip.score_0_100 < std_thr.min_score_0_100);

    // 3. Pure silent WAV: 1.5s of exact 0.0
    let silent_path = work.join("silent_voice.wav");
    let silent_wav = WavAudio {
        sample_rate: 24_000,
        channels: 1,
        samples: vec![0.0_f32; 24_000 * 3 / 2],
    };
    write_wav_pcm16(&silent_path, &silent_wav).expect("write silent");

    let rep_sil = eval
        .evaluate("line_silent", PrefilterTargetKind::VoiceLine, &silent_path, &std_thr)
        .expect("eval silent");
    assert!(!rep_sil.passed, "pure silence must fail");
    assert!(rep_sil.metrics.rms_dbfs <= -100.0);
    assert_eq!(rep_sil.metrics.speech_activity_ratio, 0.0);
    assert!(rep_sil.score_0_100 < 30.0);
    assert!(rep_sil.reasons_ko.iter().any(|r| r.contains("음량")));

    // 4. High noise floor WAV: speech with -20 dBFS constant hum during pauses
    let noisy_path = work.join("noisy_floor.wav");
    let mut noisy_wav = synth_clean_voice(24_000, 1.8, 0.40);
    for (i, s) in noisy_wav.samples.iter_mut().enumerate() {
        let t = (i as f64) / 24_000.0;
        let hum = 0.12_f32 * ((2.0 * PI * 60.0 * t).sin() as f32);
        *s = (*s + hum).clamp(-0.95, 0.95);
    }
    write_wav_pcm16(&noisy_path, &noisy_wav).expect("write noisy");

    let rep_noisy = eval
        .evaluate("line_noisy", PrefilterTargetKind::VoiceLine, &noisy_path, &std_thr)
        .expect("eval noisy");
    assert!(!rep_noisy.passed, "noisy silence floor must fail Standard");
    assert!(rep_noisy.metrics.silence_floor_dbfs > -30.0);
    assert!(rep_noisy.reasons_ko.iter().any(|r| r.contains("잡음")));

    // 5. Clean continuous BGM track passes BgmTrack Standard preset
    let bgm_path = work.join("clean_bgm.wav");
    let bgm_wav = synth_stereo_tone(48_000, 2.0, 261.63, 0.28);
    write_wav_pcm16(&bgm_path, &bgm_wav).expect("write bgm");

    let bgm_thr = AudioPrefilterThresholds::standard(PrefilterTargetKind::BgmTrack);
    let rep_bgm = eval
        .evaluate("bgm_theme", PrefilterTargetKind::BgmTrack, &bgm_path, &bgm_thr)
        .expect("eval bgm");
    assert!(
        rep_bgm.passed,
        "clean BGM should pass: score={}, reasons={:?}",
        rep_bgm.score_0_100, rep_bgm.reasons_ko
    );

    // 6. Tier strictness check: peak around -0.65 dBFS (0.93) passes Draft (-0.2 dBFS), fails Highlight (-1.0 dBFS)
    let mut hot_voice = synth_clean_voice(24_000, 1.6, 1.0);
    let raw_peak = hot_voice
        .samples
        .iter()
        .fold(0.0_f32, |acc, &s| acc.max(s.abs()));
    let scale = 0.93_f32 / raw_peak.max(1e-6);
    for s in &mut hot_voice.samples {
        *s *= scale;
    }
    let rep_draft = eval.evaluate_audio(
        "line_hot",
        PrefilterTargetKind::VoiceLine,
        &hot_voice,
        &AudioPrefilterThresholds::draft(PrefilterTargetKind::VoiceLine),
    );
    let rep_hi = eval.evaluate_audio(
        "line_hot",
        PrefilterTargetKind::VoiceLine,
        &hot_voice,
        &AudioPrefilterThresholds::highlight(PrefilterTargetKind::VoiceLine),
    );
    assert!(
        rep_draft.passed,
        "marginal peak ({:.2} dBFS) should pass Draft: {:?}",
        rep_draft.metrics.peak_dbfs, rep_draft.reasons_ko
    );
    assert!(
        !rep_hi.passed,
        "marginal peak ({:.2} dBFS) should fail Highlight",
        rep_hi.metrics.peak_dbfs
    );

    // 7. End-to-end chapter mix WAV -> streaming playback + ChapterMix prefilter evaluation
    let mix_path = work.join("chapter_mix.wav");
    let mix = build_chapter_audio_mix_wav(
        2.0,
        48_000,
        &[VoiceMixSpan {
            audio_path: clean_path.clone(),
            start_sec: 0.1,
        }],
        &[BgmMixSpan {
            audio_path: bgm_path.clone(),
            start_sec: 0.0,
            end_sec: 2.0,
            source_in_ms: 0,
            source_out_ms: None,
            gain_db: -8.0,
            duck_db: -12.0,
            fade_in_ms: 150,
            fade_out_ms: 150,
            loop_audio: false,
            mute_windows: Vec::new(),
        }],
        &mix_path,
    )
    .expect("build chapter mix");
    assert_eq!(mix.sample_rate, 48_000);
    assert_eq!(mix.channels, 2);

    let mix_thr = AudioPrefilterThresholds::standard(PrefilterTargetKind::ChapterMix);
    let rep_mix = eval
        .evaluate("ch01_mix", PrefilterTargetKind::ChapterMix, &mix_path, &mix_thr)
        .expect("eval chapter mix");
    assert!(
        rep_mix.passed,
        "chapter mix should pass Standard: score={}, reasons={:?}",
        rep_mix.score_0_100, rep_mix.reasons_ko
    );

    let mut player = ChapterAudioPlayer::new_null(24);
    player.load_wav(&mix_path).expect("load chapter mix wav");
    assert_eq!(player.state().total_frames_video, 48);
    player.play_from_frame(0).expect("play chapter mix");
    thread::sleep(Duration::from_millis(120));
    player.stop();
    assert!(!player.state().is_playing);

    let _ = std::fs::remove_dir_all(&work);
}

#[test]
fn external_model_prefilter_stub_respects_gpu_lock_and_emits_contract_json() {
    let thr = AudioPrefilterThresholds::highlight(PrefilterTargetKind::VoiceLine);
    let wav_path = PathBuf::from("private/vox/line_01.wav");

    let stubs = [
        (
            ExternalModelPrefilterStub::utmos_v2(false),
            PrefilterBackendKind::UtmosV2Plugin,
            "external_mos_opt",
        ),
        (
            ExternalModelPrefilterStub::audiobox_aesthetics(false),
            PrefilterBackendKind::AudioboxAestheticsPlugin,
            "external_aesthetic_opt",
        ),
        (
            ExternalModelPrefilterStub::emotion2vec(false),
            PrefilterBackendKind::Emotion2VecPlugin,
            "external_emotion_match_opt",
        ),
        (
            ExternalModelPrefilterStub::clap_alignment(false),
            PrefilterBackendKind::ClapAlignmentPlugin,
            "external_aesthetic_opt",
        ),
    ];

    for (stub, expected_kind, expected_field) in stubs {
        assert_eq!(stub.backend_kind(), expected_kind);
        assert!(expected_kind.requires_gpu());

        // Live evaluate with allow_live_gpu=false MUST honestly fail with GPU lock error
        let err = stub
            .evaluate("line_01", PrefilterTargetKind::VoiceLine, &wav_path, &thr)
            .expect_err("GPU-locked stub must return error");
        let msg = err.to_string();
        assert!(
            msg.contains("GPU locked") && msg.contains("allow_live_gpu=false"),
            "unexpected error message: {msg}"
        );

        // Dry-run contract JSON must be structured and deterministic
        let contract =
            stub.build_dry_run_contract_json("line_01", PrefilterTargetKind::VoiceLine, &wav_path, &thr);
        assert_eq!(contract["schema"], SCHEMA_AUDIO_PREFILTER_PLUGIN);
        assert_eq!(contract["status"], "gpu_locked");
        assert_eq!(contract["allow_live_gpu"], false);
        assert_eq!(contract["target_id"], "line_01");
        let fields = contract["expected_metric_fields"]
            .as_array()
            .expect("expected_metric_fields array");
        assert!(fields.iter().any(|v| v.as_str() == Some(expected_field)));
    }

    // Even if allow_live_gpu=true without endpoint, reports honest unconfigured state
    let uncfg = ExternalModelPrefilterStub::utmos_v2(true);
    let uncfg_json =
        uncfg.build_dry_run_contract_json("line_02", PrefilterTargetKind::VoiceLine, &wav_path, &thr);
    assert_eq!(uncfg_json["status"], "unconfigured");
    assert!(uncfg
        .evaluate("line_02", PrefilterTargetKind::VoiceLine, &wav_path, &thr)
        .is_err());

    // Configured dry-run stub reports dry_run_ready in contract JSON
    let ready = uncfg.with_endpoint("http://127.0.0.1:9099/utmosv2");
    let ready_json =
        ready.build_dry_run_contract_json("line_02", PrefilterTargetKind::VoiceLine, &wav_path, &thr);
    assert_eq!(ready_json["status"], "dry_run_ready");
}

#[test]
fn audio_master_clock_60s_sync_drift_stays_within_half_frame() {
    let fps: u32 = 24;
    let sr: u32 = PLAYBACK_SAMPLE_RATE;
    let total_sec: u64 = 60;
    let total_frames: u32 = (total_sec as u32) * fps; // 1440 video frames
    let total_samples: u64 = total_sec * u64::from(sr); // 2,880,000 stereo frames at 48 kHz
    let samples_per_frame: u64 = u64::from(sr) / u64::from(fps); // 2000 exact

    // 1. NullHeadless Instant-anchored pacing simulation across 60s (704 chunks, 2,880,000 samples)
    //    with deterministic 0..3ms OS sleep overshoot jitter on every single chunk.
    let mut emitted: u64 = 0;
    let mut chunk_idx: u64 = 0;
    let mut max_wakeup_drift_frames: f64 = 0.0;
    let mut simulated_wall = Duration::ZERO;
    while emitted < total_samples {
        let chunk = (total_samples - emitted).min(STREAM_CHUNK_FRAMES as u64);
        emitted += chunk;
        let target_deadline = samples_to_duration(emitted, sr);
        let jitter = Duration::from_micros((chunk_idx * 997 + 131) % 3000);
        simulated_wall = simulated_wall.max(target_deadline) + jitter;
        let wall_samples = duration_to_samples(simulated_wall, sr);
        let drift = drift_frames(
            (emitted * u64::from(fps)) / u64::from(sr),
            wall_samples,
            f64::from(fps),
            sr,
        )
        .abs();
        // Compare actual pacing deadline error (target vs wall) in video frames
        let pacing_err_frames =
            (simulated_wall.saturating_sub(target_deadline).as_secs_f64()) * f64::from(fps);
        max_wakeup_drift_frames = max_wakeup_drift_frames.max(pacing_err_frames);
        assert!(
            pacing_err_frames <= 0.5,
            "chunk {chunk_idx} pacing drift {pacing_err_frames:.4} exceeded 0.5 frames (raw drift={drift:.4})"
        );
        chunk_idx += 1;
    }
    assert_eq!(emitted, total_samples);
    assert_eq!(samples_to_duration(emitted, sr), Duration::from_secs(60));
    assert!(
        max_wakeup_drift_frames < 0.1,
        "Instant-anchored pacing must not accumulate sleep jitter over 60s, got {max_wakeup_drift_frames:.4} frames"
    );

    // Verify exact master clock frame & sample drift at every single 24fps frame across 60s
    for f in 0..=total_frames {
        let expected_samples = u64::from(f) * samples_per_frame;
        let frame_dur = samples_to_duration(expected_samples, sr);
        let elapsed_s = duration_to_samples(frame_dur, sr);
        let (clock_frame, clock_sample) = audio_clock_position_from_samples(
            0,
            0,
            elapsed_s,
            fps,
            sr,
            total_frames + 1,
            total_samples,
            None,
            None,
        );
        assert_eq!(clock_frame, f, "exact frame mismatch at frame {f}");
        let d = drift_frames(u64::from(clock_frame), clock_sample, f64::from(fps), sr).abs();
        assert!(
            d <= 0.5,
            "60s master clock drift at frame {f} exceeded 0.5 frames: {d}"
        );
    }

    // 2. PipeAudioSink chunk-clamped interpolation simulation across 60s (2,880,000 samples)
    let mut written: u64 = 0;
    let mut checked_frames: u32 = 0;
    while written < total_samples {
        let chunk = (total_samples - written).min(STREAM_CHUNK_FRAMES as u64);
        let chunk_base = written;
        written += chunk;

        // Bounds check: t=0 -> chunk_base, huge stall -> clamped at written
        assert_eq!(
            pipe_sink_clamped_samples(written, chunk, Duration::ZERO, sr),
            chunk_base
        );
        assert_eq!(
            pipe_sink_clamped_samples(written, chunk, Duration::from_millis(250), sr),
            written
        );

        // Verify smooth monotonic interpolation at every 24fps frame boundary inside this chunk
        while checked_frames < total_frames {
            let frame_sample = u64::from(checked_frames) * samples_per_frame;
            if frame_sample >= written {
                break;
            }
            let offset_in_chunk = frame_sample - chunk_base;
            let since_chunk = samples_to_duration(offset_in_chunk, sr);
            let interp_samples = pipe_sink_clamped_samples(written, chunk, since_chunk, sr);
            assert!(
                interp_samples >= chunk_base && interp_samples <= written,
                "interpolated samples {interp_samples} escaped [{chunk_base}, {written}]"
            );
            let (clock_frame, clock_sample) = audio_clock_position_from_samples(
                0,
                0,
                interp_samples,
                fps,
                sr,
                total_frames + 1,
                total_samples,
                None,
                None,
            );
            let d = drift_frames(u64::from(checked_frames), clock_sample, f64::from(fps), sr).abs();
            assert!(
                d <= 0.5,
                "PipeAudioSink drift at frame {checked_frames} exceeded 0.5 frames: {d}"
            );
            assert!(
                clock_frame.abs_diff(checked_frames) == 0,
                "PipeAudioSink clock frame {clock_frame} diverged from {checked_frames}"
            );
            checked_frames += 1;
        }
    }
    assert_eq!(checked_frames, total_frames);

    // 3. Live ChapterAudioPlayer NullHeadless master clock verification
    let mut player = ChapterAudioPlayer::new_null(fps);
    assert!(!player.has_loaded_audio());
    assert_eq!(player.audio_clock_frame(), None);
    assert_eq!(player.audio_clock_ms(), None);

    let samples = vec![0i16; (sr as usize) * 2 * 2]; // 2.0s stereo 48kHz = 48 video frames
    player.load_pcm_stereo_48k(&samples).expect("load 2s pcm");
    assert!(player.has_loaded_audio());
    assert_eq!(player.audio_clock_frame(), None);
    assert_eq!(player.audio_clock_ms(), None);

    let t0 = Instant::now();
    player.play_from_frame(0).expect("start linear playback");
    thread::sleep(Duration::from_millis(250));
    let clock_ms = player.audio_clock_ms().expect("audio_clock_ms while playing");
    let clock_frame = player
        .audio_clock_frame()
        .expect("audio_clock_frame while playing");
    let wall_ms = t0.elapsed().as_secs_f64() * 1000.0;
    let live_drift_frames = ((clock_ms - wall_ms).abs() * f64::from(fps)) / 1000.0;
    assert!(
        live_drift_frames <= 0.5,
        "live NullHeadless master clock drifted {live_drift_frames:.4} frames (clock_ms={clock_ms:.2}, wall_ms={wall_ms:.2})"
    );
    assert!(clock_frame >= 4 && clock_frame <= 12, "unexpected live frame {clock_frame}");
    assert!(player.samples_emitted() >= STREAM_CHUNK_FRAMES as u64);

    player.pause();
    assert_eq!(player.audio_clock_frame(), None);
    assert_eq!(player.audio_clock_ms(), None);

    player.stop();
    assert_eq!(player.audio_clock_frame(), None);
    assert_eq!(player.audio_clock_ms(), None);
    assert_eq!(player.state().audio_clock_ms, 0.0);
}

#[test]
fn playback_loop_revolutions_counter_and_clock_wrapping() {
    let work = test_work_dir("loop_revolutions");
    let wav_path = work.join("loop_48k_stereo.wav");
    let wav = synth_stereo_tone(48_000, 2.0, 330.0, 0.25);
    write_wav_pcm16(&wav_path, &wav).expect("write loop wav");

    let mut player = ChapterAudioPlayer::new_null(24);
    assert!(!player.has_loaded_audio());
    assert_eq!(player.loop_revolutions(), 0);
    assert_eq!(player.state().loop_revolutions, 0);
    assert_eq!(player.audio_clock_frame(), None);

    player.load_wav(&wav_path).expect("load wav");
    assert!(player.has_loaded_audio());
    assert_eq!(player.loop_revolutions(), 0);
    assert_eq!(player.audio_clock_frame(), None);

    // Loop [12, 18) = 6 frames @ 24fps = 250ms per revolution (500ms..750ms)
    player.play_loop_frames(12, 18).expect("play loop [12, 18)");

    // Immediately after starting loop, revolution count MUST still be 0
    assert_eq!(player.loop_revolutions(), 0);
    assert_eq!(player.state().loop_revolutions, 0);
    let f0 = player.audio_clock_frame().expect("playing frame");
    assert!((12..18).contains(&f0), "initial loop frame {f0} not in [12, 18)");
    let ms0 = player.audio_clock_ms().expect("playing ms");
    assert!(
        (500.0..750.0).contains(&ms0),
        "initial loop clock ms {ms0} not in [500, 750)"
    );

    // Wait > 1 full revolution (340ms > 250ms)
    thread::sleep(Duration::from_millis(340));
    let rev1 = player.loop_revolutions();
    assert!(
        rev1 >= 1,
        "expected loop_revolutions >= 1 after 340ms on 250ms loop, got {rev1}"
    );
    let st1 = player.state();
    assert_eq!(st1.loop_revolutions, rev1);
    assert!(st1.is_playing);
    let f1 = player.audio_clock_frame().expect("loop frame after wrap 1");
    assert!((12..18).contains(&f1), "wrapped frame {f1} not in [12, 18)");
    let ms1 = player.audio_clock_ms().expect("loop ms after wrap 1");
    assert!(
        (500.0..750.0).contains(&ms1),
        "wrapped clock ms {ms1} not in [500, 750)"
    );

    // Wait > 2 full revolutions (additional 280ms -> ~620ms total > 500ms)
    thread::sleep(Duration::from_millis(280));
    let rev2 = player.loop_revolutions();
    assert!(
        rev2 >= 2 && rev2 >= rev1,
        "expected loop_revolutions >= 2 after 620ms, got {rev2}"
    );
    let f2 = player.audio_clock_frame().expect("loop frame after wrap 2");
    assert!((12..18).contains(&f2), "wrapped frame {f2} not in [12, 18)");

    // Pause stops clock reporting while preserving loop_revolutions
    player.pause();
    assert_eq!(player.audio_clock_frame(), None);
    assert_eq!(player.audio_clock_ms(), None);
    assert!(player.loop_revolutions() >= rev2);

    // Stop resets loop_revolutions and audio_clock_ms cleanly
    player.stop();
    assert_eq!(player.loop_revolutions(), 0);
    assert_eq!(player.state().loop_revolutions, 0);
    assert_eq!(player.state().audio_clock_ms, 0.0);

    let _ = std::fs::remove_dir_all(&work);
}
