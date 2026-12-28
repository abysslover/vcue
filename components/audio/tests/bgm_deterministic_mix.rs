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
        source_out_ms: None,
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

/// Write a stereo WAV that is silent everywhere except `[active_s0..active_s1]` where a pure
/// sine wave plays — proves `source_in_ms..source_out_ms` slices the exact requested excerpt.
fn synth_windowed_stereo_sine_wav(
    path: &PathBuf,
    sr: u32,
    total_sec: f64,
    active_s0: f64,
    active_s1: f64,
    freq_hz: f64,
    amp: f32,
) {
    let frames = (sr as f64 * total_sec).round() as usize;
    let a0 = (sr as f64 * active_s0).round() as usize;
    let a1 = (sr as f64 * active_s1).round() as usize;
    let mut samples = Vec::with_capacity(frames * 2);
    for i in 0..frames {
        let s = if i >= a0 && i < a1 {
            let t = (i as f64) / (sr as f64);
            ((2.0 * PI * freq_hz * t).sin() as f32) * amp
        } else {
            0.0_f32
        };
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
    .expect("write windowed stereo sine wav");
}

#[test]
fn multi_piece_equal_power_crossfade_source_trim_god_silence_and_determinism() {
    let work = scratch_dir("multi_piece_xfade");
    let sr = 48_000_u32;

    // Song A: 10s file, only [1000ms..6000ms] has 440Hz tone (outside is silent)
    let song_a = work.join("song_a_440.wav");
    synth_windowed_stereo_sine_wav(&song_a, sr, 10.0, 1.0, 6.0, 440.0, 0.45);

    // Song B: 10s file, only [2000ms..8000ms] has 660Hz tone (outside is silent)
    let song_b = work.join("song_b_660.wav");
    synth_windowed_stereo_sine_wav(&song_b, sr, 10.0, 2.0, 8.0, 660.0, 0.45);

    // Song C: 6s continuous 550Hz tone covering God mute window & post-God resume
    let song_c = work.join("song_c_550.wav");
    synth_stereo_sine_wav(&song_c, sr, 6.0, 550.0, 0.45);

    // Narrator voice at [5.5s..7.5s], God voice at [9.5s..11.5s]
    let narrator_wav = work.join("narrator.wav");
    synth_mono_sine_wav(&narrator_wav, sr, 2.0, 220.0, 0.35);
    let god_wav = work.join("god.wav");
    synth_mono_sine_wav(&god_wav, sr, 2.0, 110.0, 0.40);

    let voices = vec![
        VoiceMixSpan {
            audio_path: narrator_wav,
            start_sec: 5.5,
        },
        VoiceMixSpan {
            audio_path: god_wav,
            start_sec: 9.5,
        },
    ];

    let mute_windows = vec![BgmMuteWindow {
        start_ms: 9_500,
        end_ms: 12_000,
        fade_out_ms: 350,
        fade_in_ms: 500,
    }];

    // Piece A: [0.0s..5.0s] via omitted duration (end_sec == start_sec -> uses source_out - source_in = 5.0s)
    // Piece B: [3.0s..9.0s] (overlaps Piece A across [3.0s..5.0s] for 2.0s equal-power crossfade!)
    // Piece C: [8.5s..14.0s] (covers God mute window [9.5s..12.0s] and post-God recovery [12.0s..14.0s])
    let bgms = vec![
        BgmMixSpan {
            audio_path: song_a,
            start_sec: 0.0,
            end_sec: 0.0,
            source_in_ms: 1_000,
            source_out_ms: Some(6_000),
            gain_db: -6.0,
            duck_db: -12.0,
            fade_in_ms: 200,
            fade_out_ms: 1_000,
            loop_audio: false,
            mute_windows: mute_windows.clone(),
        },
        BgmMixSpan {
            audio_path: song_b,
            start_sec: 3.0,
            end_sec: 9.0,
            source_in_ms: 2_000,
            source_out_ms: Some(8_000),
            gain_db: -6.0,
            duck_db: -12.0,
            fade_in_ms: 1_000,
            fade_out_ms: 500,
            loop_audio: false,
            mute_windows: mute_windows.clone(),
        },
        BgmMixSpan {
            audio_path: song_c,
            start_sec: 8.5,
            end_sec: 14.0,
            source_in_ms: 0,
            source_out_ms: None,
            gain_db: -6.0,
            duck_db: -12.0,
            fade_in_ms: 500,
            fade_out_ms: 250,
            loop_audio: false,
            mute_windows,
        },
    ];

    let iso_path = work.join("multi_bgm_only.wav");
    let iso_mem = render_bgm_track_only_wav(14.0, sr, &voices, &bgms, &iso_path)
        .expect("render isolated multi-piece BGM");
    let iso_wav = read_wav_file(&iso_path).expect("reload isolated multi-piece BGM");
    let mono = iso_wav.to_mono_f64();

    // 1. Source trim verification: Song A [1..6s] plays strongly right from 0.5..2.5s
    let (_, rms_single_a) = window_stats(&mono, sr, 0.5, 2.5);
    assert!(
        rms_single_a > 0.12,
        "Song A trimmed excerpt [1000..6000ms] must play strongly, got rms={rms_single_a:.5}"
    );

    // 2. Equal-power crossfade energy across [3.0..5.0s]: RMS must match single-track RMS within +/- 1.5 dB
    let (ov_max_abs, rms_overlap) = window_stats(&mono, sr, 3.0, 5.0);
    let db_diff = 20.0 * (rms_overlap / rms_single_a).log10();
    assert!(
        db_diff.abs() <= 1.5,
        "equal-power crossfade RMS must stay within +/-1.5 dB of single-track RMS: diff={db_diff:.3} dB (ov={rms_overlap:.5}, single={rms_single_a:.5})"
    );
    assert!(
        ov_max_abs < 0.95,
        "equal-power crossfade must not clip: max_abs={ov_max_abs:.4}"
    );
    // Verify NO mid-crossfade dip across every 200ms slice of [3.1s..4.9s]
    let mut t = 3.1;
    while t + 0.2 <= 4.9 {
        let (_, slice_rms) = window_stats(&mono, sr, t, t + 0.2);
        let slice_db = 20.0 * (slice_rms / rms_single_a).log10();
        assert!(
            slice_db.abs() <= 1.5,
            "equal-power crossfade slice [{t:.2}..{:.2}s] drifted {slice_db:.3} dB (exceeds +/-1.5 dB)",
            t + 0.2
        );
        t += 0.2;
    }

    // 3. Narrator window [5.8..7.2s] cleanly ducked below full Song B RMS while remaining > 0
    let (_, rms_narr_duck) = window_stats(&mono, sr, 5.8, 7.2);
    let duck_ratio = rms_narr_duck / rms_single_a;
    assert!(
        rms_narr_duck > 0.01 && duck_ratio < 0.35 && duck_ratio > 0.15,
        "narrator window should duck BGM ~ -12 dB: ratio={duck_ratio:.3}"
    );

    // 4. God speech mute window [9.5..12.0s] has EXACT 0.0 RMS and max_abs == 0.0
    let (god_max_abs, god_rms) = window_stats(&mono, sr, 9.5, 12.0);
    assert_eq!(god_max_abs, 0.0, "God mute window max_abs must be exact 0.0");
    assert_eq!(god_rms, 0.0, "God mute window RMS must be exact 0.0");
    let raw_a = ((9.5 * sr as f64).round() as usize) * 2;
    let raw_b = (12 * sr as usize) * 2;
    assert!(
        iso_mem.samples[raw_a..raw_b].iter().all(|&s| s == 0.0),
        "in-memory BGM samples during God speech must be strictly 0.0"
    );

    // Post-God recovery [12.6..13.5s] returns to full BGM level
    let (_, rms_post_god) = window_stats(&mono, sr, 12.6, 13.5);
    assert!(
        rms_post_god > rms_single_a * 0.85,
        "post-God BGM should recover: post={rms_post_god:.5}, single={rms_single_a:.5}"
    );

    // 5. 3 identical master mixes -> byte-identical SHA-256
    let mut hashes = Vec::new();
    for run in 0..3 {
        let out_wav = work.join(format!("multi_master_run_{run}.wav"));
        build_chapter_audio_mix_wav(14.0, sr, &voices, &bgms, &out_wav)
            .expect("build multi-piece master wav");
        hashes.push(sha256_file(&out_wav).expect("sha256 master"));
    }
    assert_eq!(hashes[0], hashes[1]);
    assert_eq!(hashes[1], hashes[2]);

    let _ = fs::remove_dir_all(&work);
}
