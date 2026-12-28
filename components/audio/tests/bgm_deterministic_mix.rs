//! V-BGM2 deterministic speaker-driven BGM mixing verification tests:
//! - Short 4s BGM WAV seamlessly looped over a 13s chapter (zero silent gaps across loop seams)
//! - 0-3s: full BGM (no speech)
//! - 3-6s: narrator speech (BGM cleanly ducked below 0-3s RMS, still > 0)
//! - 6-10s: God speech mute window (isolated BGM track: exact max_abs == 0.0, RMS == 0.0)
//! - 10-13s: next non-God shot (BGM smoothly resumes > 0, zero silent gaps)
//! - 3 identical mix runs produce byte-for-byte identical SHA-256 WAVs

use std::f64::consts::PI;
use std::fs;
use std::path::PathBuf;
use std::time::{SystemTime, UNIX_EPOCH};
use vcue_audio::{
    build_bgm_ducking_plan, build_bgm_ducking_plan_with_duration, build_chapter_audio_mix_wav,
    read_wav_file, render_bgm_track_only_wav, write_wav_pcm16, BgmMixSpan, BgmMuteWindow,
    DuckingConfig, SilenceMuteWindow, VoiceMixSpan, WavAudio,
};
use vcue_model::sha256_file;

fn scratch_dir(tag: &str) -> PathBuf {
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_nanos();
    let dir = std::env::temp_dir().join(format!(
        "vcue_bgm_det_{tag}_{}_{}",
        std::process::id(),
        nanos
    ));
    fs::create_dir_all(&dir).expect("create scratch dir");
    dir
}

fn synth_stereo_sine_wav(path: &PathBuf, sr: u32, sec: f64, freq_hz: f64, amp: f32) {
    let frames = (sr as f64 * sec).round() as usize;
    let mut samples = Vec::with_capacity(frames * 2);
    for i in 0..frames {
        let t = (i as f64) / (sr as f64);
        let s = ((2.0 * PI * freq_hz * t).sin() as f32) * amp;
        samples.push(s);
        samples.push(s);
    }
    write_wav_pcm16(
        path,
        &WavAudio {
            sample_rate: sr,
            channels: 2,
            samples,
        },
    )
    .expect("write stereo sine wav");
}

fn synth_mono_sine_wav(path: &PathBuf, sr: u32, sec: f64, freq_hz: f64, amp: f32) {
    let frames = (sr as f64 * sec).round() as usize;
    let mut samples = Vec::with_capacity(frames);
    for i in 0..frames {
        let t = (i as f64) / (sr as f64);
        samples.push(((2.0 * PI * freq_hz * t).sin() as f32) * amp);
    }
    write_wav_pcm16(
        path,
        &WavAudio {
            sample_rate: sr,
            channels: 1,
            samples,
        },
    )
    .expect("write mono sine wav");
}

fn window_stats(mono: &[f64], sr: u32, s0: f64, s1: f64) -> (f64, f64) {
    let a = ((s0 * sr as f64).round() as usize).min(mono.len());
    let b = ((s1 * sr as f64).round() as usize).min(mono.len());
    assert!(b > a, "invalid window [{s0}, {s1}]");
    let mut max_abs = 0.0_f64;
    let mut sum_sq = 0.0_f64;
    for &x in &mono[a..b] {
        let ax = x.abs();
        if ax > max_abs {
            max_abs = ax;
        }
        sum_sq += x * x;
    }
    let rms = (sum_sq / ((b - a) as f64)).sqrt();
    (max_abs, rms)
}

#[test]
fn deterministic_speaker_driven_bgm_mix_god_silence_ducking_loop_and_sha256() {
    let work = scratch_dir("mix_13s");
    let sr = 48_000_u32;

    // 4.0s BGM loop source (continuous stereo 440 Hz bed, amp 0.45)
    let bgm_path = work.join("bgm_4s.wav");
    synth_stereo_sine_wav(&bgm_path, sr, 4.0, 440.0, 0.45);

    // 3.0s Narrator voice at 3.0..6.0s (220 Hz, amp 0.35)
    let narrator_path = work.join("narrator_3s.wav");
    synth_mono_sine_wav(&narrator_path, sr, 3.0, 220.0, 0.35);

    // 3.5s God voice at 6.0..9.5s (110 Hz, amp 0.40)
    let god_path = work.join("god_3p5s.wav");
    synth_mono_sine_wav(&god_path, sr, 3.5, 110.0, 0.40);

    let voices = vec![
        VoiceMixSpan {
            audio_path: narrator_path.clone(),
            start_sec: 3.0,
        },
        VoiceMixSpan {
            audio_path: god_path.clone(),
            start_sec: 6.0,
        },
    ];
    let bgms = vec![BgmMixSpan {
        audio_path: bgm_path.clone(),
        start_sec: 0.0,
        end_sec: 13.0,
        source_in_ms: 0,
        gain_db: -6.0,
        duck_db: -12.0,
        fade_in_ms: 200,
        fade_out_ms: 200,
        loop_audio: true,
        mute_windows: vec![BgmMuteWindow {
            start_ms: 6_000,
            end_ms: 10_000,
            fade_out_ms: 350,
            fade_in_ms: 500,
        }],
    }];

    // 1. Render isolated BGM track to verify exact silence, ducking, fade, and seamless loop
    let bgm_only_path = work.join("bgm_only.wav");
    let bgm_only = render_bgm_track_only_wav(13.0, sr, &voices, &bgms, &bgm_only_path)
        .expect("render isolated BGM track");
    let reloaded_bgm = read_wav_file(&bgm_only_path).expect("reload isolated BGM wav");
    assert_eq!(reloaded_bgm.sample_rate, sr);
    assert_eq!(reloaded_bgm.channels, 2);
    assert_eq!(reloaded_bgm.frame_count(), (sr as usize) * 13);
    let bgm_mono = reloaded_bgm.to_mono_f64();

    // 0-3s (steady 0.5-2.5s): full BGM (no speech)
    let (_, rms_full_bgm) = window_stats(&bgm_mono, sr, 0.5, 2.5);
    assert!(
        rms_full_bgm > 0.10,
        "0-3s full BGM RMS should be strong (> 0.10), got {rms_full_bgm:.5}"
    );

    // 3-6s (steady 3.3-5.4s): narrator speech -> BGM cleanly ducked below 0-3s RMS, still > 0
    let (_, rms_ducked_bgm) = window_stats(&bgm_mono, sr, 3.3, 5.4);
    let duck_ratio = rms_ducked_bgm / rms_full_bgm;
    assert!(
        rms_ducked_bgm > 0.01 && duck_ratio < 0.35 && duck_ratio > 0.15,
        "3-6s narrator BGM should be ducked ~ -12 dB (ratio ~0.25), got ratio={duck_ratio:.3} (ducked={rms_ducked_bgm:.5}, full={rms_full_bgm:.5})"
    );

    // Pre-God fade-out [5.65s..6.0s] ramps cleanly down to 0
    let (_, rms_pre_god_tail) = window_stats(&bgm_mono, sr, 5.90, 6.00);
    assert!(
        rms_pre_god_tail < rms_ducked_bgm * 0.45,
        "pre-God fade-out tail ({rms_pre_god_tail:.5}) must attenuate smoothly below ducked RMS ({rms_ducked_bgm:.5})"
    );

    // 6.0-10.0s: God speech shot -> COMPLETE DIGITAL SILENCE (exact max_abs == 0.0, RMS == 0.0)
    let (god_max_abs, god_rms) = window_stats(&bgm_mono, sr, 6.0, 10.0);
    assert_eq!(
        god_max_abs, 0.0,
        "isolated BGM max_abs during God speech [6.0..10.0s] MUST be exact 0.0, got {god_max_abs}"
    );
    assert_eq!(
        god_rms, 0.0,
        "isolated BGM RMS during God speech [6.0..10.0s] MUST be exact 0.0, got {god_rms}"
    );
    // Also verify raw f32 stereo samples in memory are exact 0.0
    let raw_a = (6 * sr as usize) * 2;
    let raw_b = (10 * sr as usize) * 2;
    assert!(
        bgm_only.samples[raw_a..raw_b].iter().all(|&s| s == 0.0),
        "in-memory isolated BGM samples during God speech [6.0..10.0s] must be strictly 0.0"
    );

    // 10.0-13.0s: next non-God shot -> BGM resumes smoothly after 10.0s and reaches full level
    let (_, rms_fade_in_early) = window_stats(&bgm_mono, sr, 10.0, 10.15);
    let (_, rms_post_god_steady) = window_stats(&bgm_mono, sr, 10.7, 12.6);
    assert!(
        rms_fade_in_early < rms_post_god_steady * 0.35,
        "post-God fade-in should start softly: early={rms_fade_in_early:.5}, steady={rms_post_god_steady:.5}"
    );
    assert!(
        rms_post_god_steady > rms_full_bgm * 0.85,
        "10-13s post-God BGM must recover to full level: post={rms_post_god_steady:.5}, full={rms_full_bgm:.5}"
    );

    // Verify ZERO silent gaps across every 200ms slice outside the mute window (including 4s loop seams!)
    for &(seg_start, seg_end) in &[(0.3, 5.6), (10.6, 12.7)] {
        let mut t = seg_start;
        while t + 0.2 <= seg_end {
            let (_, block_rms) = window_stats(&bgm_mono, sr, t, t + 0.2);
            assert!(
                block_rms > 0.015,
                "unexpected silent gap in BGM loop at [{t:.2}s..{:.2}s]: rms={block_rms:.6}",
                t + 0.2
            );
            t += 0.2;
        }
    }

    // 2. Run full master mix 3 times on identical inputs -> exact byte-for-byte SHA-256 identity
    let mut hashes = Vec::new();
    for run in 0..3 {
        let out_path = work.join(format!("chapter_master_run_{run}.wav"));
        let mixed = build_chapter_audio_mix_wav(13.0, sr, &voices, &bgms, &out_path)
            .expect("build chapter master wav");
        assert_eq!(mixed.frame_count(), (sr as usize) * 13);
        let sha = sha256_file(&out_path).expect("sha256 master wav");
        hashes.push(sha);
    }
    assert_eq!(
        hashes[0], hashes[1],
        "run 0 and run 1 master WAV SHA-256 must be byte-identical"
    );
    assert_eq!(
        hashes[1], hashes[2],
        "run 1 and run 2 master WAV SHA-256 must be byte-identical"
    );

    // Verify master mix during 6.0-9.5s still contains God's voice (not silenced!)
    let master_reloaded = read_wav_file(&work.join("chapter_master_run_0.wav")).unwrap();
    let master_mono = master_reloaded.to_mono_f64();
    let (_, master_god_rms) = window_stats(&master_mono, sr, 6.5, 9.0);
    assert!(
        master_god_rms > 0.20,
        "God's voice must remain clear in master mix during BGM silence: rms={master_god_rms:.4}"
    );

    let _ = fs::remove_dir_all(&work);
}

#[test]
fn ffmpeg_ducking_plan_pads_both_inputs_and_trims_cleanly() {
    let plan = build_bgm_ducking_plan(
        "bgm.wav",
        "voice.wav",
        "out.wav",
        &DuckingConfig::default(),
        &[SilenceMuteWindow {
            start_sec: 6.0,
            end_sec: 10.0,
            why: "God speech".to_string(),
        }],
    )
    .expect("ducking plan");
    assert_eq!(
        plan.filter_complex.matches("apad=pad_dur=10").count(),
        2,
        "both BGM and sidechain voice inputs must be padded +10s: {}",
        plan.filter_complex
    );
    assert!(
        plan.filter_complex.contains("duration=shortest"),
        "amix must trim padded sidechain back to unpadded duration: {}",
        plan.filter_complex
    );

    let plan_timed = build_bgm_ducking_plan_with_duration(
        "bgm.wav",
        "voice.wav",
        "out.wav",
        &DuckingConfig::default(),
        &[],
        Some(13.0),
    )
    .expect("timed ducking plan");
    assert!(plan_timed.filter_complex.contains("atrim=0:13.000"));
    assert!(plan_timed.filter_complex.contains("asetpts=PTS-STARTPTS"));
}
