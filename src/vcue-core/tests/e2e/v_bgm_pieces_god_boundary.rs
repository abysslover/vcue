//! V-BGM2 piece-boundary + God-speech silence + gap-preservation + 4-crossing loudness tests:
//! 1. Explicit piece starting INSIDE a God-speech shot AFTER God's words (`m2`/`m4` pattern)
//!    wins over extending mute to the next non-God shot, while God's words stay exact `0.0`.
//! 2. Explicit piece ending INSIDE a God-speech shot BEFORE God's first word (`m3` pattern)
//!    plays unobstructed while God's words (with 350 ms pre-fade) stay exact `0.0`.
//! 3. Uncovered gaps between pieces stay strict `0.0` (no loop, no fill).
//! 4. Four equal-power crossings (`m4/m5`, `m5/m6`, `m6/m7`, `m7/m8`) keep steady RMS without
//!    loudness dip or jump, and repeated renders are byte-identical.

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use vcue_audio::{
    read_wav_file, render_bgm_track_only_wav, write_wav_pcm16, VoiceMixSpan, WavAudio,
};
use vcue_core::{
    apply_bgm_plan_to_project, compute_god_bgm_mute_windows_with_root,
    import_chapter_bgm_candidate, resolve_bgm_regions_to_mix_spans, BgmPieceInput, BgmPlanFile,
};
use vcue_model::{
    sha256_file, Chapter, FileRef, Line, ProjectHistoryV4, ProjectV4, QualityTier, Shot,
    ShotAnchor, ShotLineRef, SCHEMA_PROJECT_V4,
};

static NEXT_ID: AtomicU64 = AtomicU64::new(1);

fn temp_dir(tag: &str) -> PathBuf {
    let n = NEXT_ID.fetch_add(1, Ordering::Relaxed);
    let d = crate::base_temp_dir().join(format!("vcue_bgm_god_bound_{tag}_{}_{n}", std::process::id()));
    let _ = fs::remove_dir_all(&d);
    fs::create_dir_all(&d).expect("mkdir temp_dir");
    d
}

fn write_stereo_tone(path: &Path, freq_hz: f32, dur_sec: f32, amp: f32) {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).unwrap();
    }
    let sr = 48_000u32;
    let frames = (sr as f32 * dur_sec).round() as usize;
    let mut samples = Vec::with_capacity(frames * 2);
    for i in 0..frames {
        let t = (i as f32) / (sr as f32);
        let l = (std::f32::consts::TAU * freq_hz * t).sin() * amp;
        let r = (std::f32::consts::TAU * (freq_hz * 1.007) * t + 0.4).sin() * amp;
        samples.push(l);
        samples.push(r);
    }
    write_wav_pcm16(
        path,
        &WavAudio {
            sample_rate: sr,
            channels: 2,
            samples,
        },
    )
    .expect("write stereo tone");
}

fn rms_slice(mono: &[f64], start_sec: f64, end_sec: f64, sr: usize) -> f64 {
    let a = ((start_sec * sr as f64).round() as usize).min(mono.len());
    let b = ((end_sec * sr as f64).round() as usize).min(mono.len());
    if b <= a {
        return 0.0;
    }
    let sum_sq: f64 = mono[a..b].iter().map(|&x| x * x).sum();
    (sum_sq / ((b - a) as f64)).sqrt()
}

fn max_abs_slice(mono: &[f64], start_sec: f64, end_sec: f64, sr: usize) -> f64 {
    let a = ((start_sec * sr as f64).round() as usize).min(mono.len());
    let b = ((end_sec * sr as f64).round() as usize).min(mono.len());
    mono[a..b].iter().map(|x| x.abs()).fold(0.0_f64, f64::max)
}

#[test]
fn bgm_pieces_inside_god_shots_gaps_and_four_equal_power_crossings() {
    let ws = temp_dir("pieces");
    let src_dir = ws.join("src_bgm");

    // 4 distinct uncorrelated frequencies for equal-power crossing stability check
    let src_a = src_dir.join("cand_a.wav");
    let src_b = src_dir.join("cand_b.wav");
    let src_c = src_dir.join("cand_c.wav");
    let src_d = src_dir.join("cand_d.wav");
    write_stereo_tone(&src_a, 196.0, 12.0, 0.40);
    write_stereo_tone(&src_b, 277.0, 12.0, 0.40);
    write_stereo_tone(&src_c, 370.0, 12.0, 0.40);
    write_stereo_tone(&src_d, 494.0, 12.0, 0.40);

    // God voice WAVs (each 2.0s = 48 frames @ 24fps)
    let god1_wav = ws.join("audio/voices/god1.wav");
    let god2_wav = ws.join("audio/voices/god2.wav");
    write_stereo_tone(&god1_wav, 110.0, 2.0, 0.35);
    write_stereo_tone(&god2_wav, 115.0, 2.0, 0.35);
    let god1_ref = FileRef::from_file(&god1_wav, "audio/voices/god1.wav").unwrap();
    let god2_ref = FileRef::from_file(&god2_wav, "audio/voices/god2.wav").unwrap();

    // Timeline @ 24fps:
    // s1 (0..120f = 0..5s): God speaks at frame 24..72 (1.0..3.0s). Piece m2 starts at frame 76 (3.167s)!
    // s2 (120..240f = 5..10s): Silent gap after m2 ends at s2+24 (6.0s), then m3 starts at s2+72 (8.0s).
    // s3 (240..360f = 10..15s): m3 ends at s3+24 (11.0s), BEFORE God speaks at s3+36..84 (11.5..13.5s).
    // s4..s7 (360..840f = 15..35s, 120f each): 4 pieces m4/m5/m6/m7/m8 with 4 overlapping 2.0s crossings!
    let make_shot = |id: &str, dur: u32, lines: Vec<ShotLineRef>| Shot {
        id: id.to_string(),
        title: id.to_string(),
        direction: "test".to_string(),
        duration_frames: dur,
        lines,
        sheet_ids: Vec::new(),
        selected_take_id: None,
        approved_take_id: None,
        quality_tier: QualityTier::Standard,
        blocking: None,
        first_frames: Vec::new(),
        selected_first_frame_id: None,
        approved_first_frame_id: None,
        no_first_frame: true,
        part_label: None, act_label: None,
    };

    let mut project = ProjectV4 {
        schema: SCHEMA_PROJECT_V4.to_string(),
        chapter: Chapter {
            schema: "vcue.chapter/v4".to_string(),
            id: "ch_bgm_bound".to_string(),
            title: "BGM God Boundary".to_string(),
            fps: 24,
            width: 1280,
            height: 720,
            shot_ids: vec![
                "s1".into(),
                "s2".into(),
                "s3".into(),
                "s4".into(),
                "s5".into(),
                "s6".into(),
                "s7".into(),
            ],
            bgm_regions: Vec::new(),
            bgm_candidates: Vec::new(),
            selected_bgm_candidate_id: None,
            script: Vec::new(),
            bgm_mix: None,
            bgm_dips: Vec::new(),
        },
        lines: vec![
            Line {
                id: "l_god1".into(),
                speaker: "하나님".into(),
                text: "하나님 말씀 1".into(),
                tts_text: None,
                voice_id: "voice_god".into(),
                audio: Some(god1_ref),
                audio_text_sha256: None,
                subtitle_only: false,
            },
            Line {
                id: "l_god2".into(),
                speaker: "하나님".into(),
                text: "하나님 말씀 2".into(),
                tts_text: None,
                voice_id: "voice_god".into(),
                audio: Some(god2_ref),
                audio_text_sha256: None,
                subtitle_only: false,
            },
        ],
        shots: vec![
            make_shot(
                "s1",
                120,
                vec![ShotLineRef {
                    line_id: "l_god1".into(),
                    offset_frames: 24,
                }],
            ),
            make_shot("s2", 120, Vec::new()),
            make_shot(
                "s3",
                120,
                vec![ShotLineRef {
                    line_id: "l_god2".into(),
                    offset_frames: 36,
                }],
            ),
            make_shot("s4", 120, Vec::new()),
            make_shot("s5", 120, Vec::new()),
            make_shot("s6", 120, Vec::new()),
            make_shot("s7", 120, Vec::new()),
        ],
        takes: Vec::new(),
        repairs: Vec::new(),
        sheets: Vec::new(),
        sets: Vec::new(),
        objects: Vec::new(),
    };
    let mut history = ProjectHistoryV4::new();

    let c1 = import_chapter_bgm_candidate(&ws, &mut project, &mut history, &src_a, "A", 1, "", "", 12).unwrap();
    let c2 = import_chapter_bgm_candidate(&ws, &mut project, &mut history, &src_b, "B", 2, "", "", 12).unwrap();
    let c3 = import_chapter_bgm_candidate(&ws, &mut project, &mut history, &src_c, "C", 3, "", "", 12).unwrap();
    let c4 = import_chapter_bgm_candidate(&ws, &mut project, &mut history, &src_d, "D", 4, "", "", 12).unwrap();

    let plan = BgmPlanFile::PlanObject {
        main_candidate_id: Some(c1.id.clone()),
        regions: vec![
            // m2: starts inside God shot s1 at frame 76 (3.167s), AFTER God's words (1.0..3.0s)
            BgmPieceInput {
                id: "m2".into(),
                candidate_id: Some(c1.id.clone()),
                audio_path: None,
                start: ShotAnchor { shot_id: "s1".into(), offset_frames: 76 },
                end: Some(ShotAnchor { shot_id: "s2".into(), offset_frames: 24 }),
                source_in_ms: 0,
                source_out_ms: Some(3_000),
                fade_in_ms: 200,
                fade_out_ms: 200,
                gain_db: 0.0,
                duck_db: -9.0,
            },
            // Gap at s2 frames 24..72 (6.0..8.0s): MUST be exact 0.0!
            // m3: ends inside God shot s3 at frame 24 (11.0s), BEFORE God's words (11.5..13.5s)
            BgmPieceInput {
                id: "m3".into(),
                candidate_id: Some(c1.id.clone()),
                audio_path: None,
                start: ShotAnchor { shot_id: "s2".into(), offset_frames: 72 },
                end: Some(ShotAnchor { shot_id: "s3".into(), offset_frames: 24 }),
                source_in_ms: 0,
                source_out_ms: Some(3_000),
                fade_in_ms: 200,
                fade_out_ms: 200,
                gain_db: 0.0,
                duck_db: -9.0,
            },
            // 4 crossings: m4/m5 (18..20s), m5/m6 (22..24s), m6/m7 (26..28s), m7/m8 (30..32s)
            BgmPieceInput {
                id: "m4".into(),
                candidate_id: Some(c1.id.clone()),
                audio_path: None,
                start: ShotAnchor { shot_id: "s4".into(), offset_frames: 0 }, // 15s
                end: Some(ShotAnchor { shot_id: "s5".into(), offset_frames: 0 }), // 20s
                source_in_ms: 0,
                source_out_ms: Some(5_000),
                fade_in_ms: 200,
                fade_out_ms: 2000,
                gain_db: 0.0,
                duck_db: -9.0,
            },
            BgmPieceInput {
                id: "m5".into(),
                candidate_id: Some(c4.id.clone()),
                audio_path: None,
                start: ShotAnchor { shot_id: "s4".into(), offset_frames: 72 }, // 18s
                end: Some(ShotAnchor { shot_id: "s5".into(), offset_frames: 96 }), // 24s
                source_in_ms: 0,
                source_out_ms: Some(6_000),
                fade_in_ms: 2000,
                fade_out_ms: 2000,
                gain_db: 0.0,
                duck_db: -9.0,
            },
            BgmPieceInput {
                id: "m6".into(),
                candidate_id: Some(c2.id.clone()),
                audio_path: None,
                start: ShotAnchor { shot_id: "s5".into(), offset_frames: 48 }, // 22s
                end: Some(ShotAnchor { shot_id: "s6".into(), offset_frames: 72 }), // 28s
                source_in_ms: 0,
                source_out_ms: Some(6_000),
                fade_in_ms: 2000,
                fade_out_ms: 2000,
                gain_db: 0.0,
                duck_db: -9.0,
            },
            BgmPieceInput {
                id: "m7".into(),
                candidate_id: Some(c3.id.clone()),
                audio_path: None,
                start: ShotAnchor { shot_id: "s6".into(), offset_frames: 24 }, // 26s
                end: Some(ShotAnchor { shot_id: "s7".into(), offset_frames: 48 }), // 32s
                source_in_ms: 0,
                source_out_ms: Some(6_000),
                fade_in_ms: 2000,
                fade_out_ms: 2000,
                gain_db: 0.0,
                duck_db: -9.0,
            },
            BgmPieceInput {
                id: "m8".into(),
                candidate_id: Some(c1.id.clone()),
                audio_path: None,
                start: ShotAnchor { shot_id: "s7".into(), offset_frames: 0 }, // 30s
                end: None, // 5s -> 35s
                source_in_ms: 0,
                source_out_ms: Some(5_000),
                fade_in_ms: 2000,
                fade_out_ms: 50,
                gain_db: 0.0,
                duck_db: -9.0,
            },
        ],
        under_god_db: None,
        under_talk_db: None,
        god_fade_down_ms: None,
        god_fade_up_ms: None,
        min_gap_to_raise_ms: None,
        quiet_lift_max_db: None,
        dips: Vec::new(),
    };

    assert_eq!(apply_bgm_plan_to_project(&ws, &mut project, &mut history, &plan).unwrap(), 7);

    let spans: Vec<(String, u32, u32)> = project
        .computed_shot_spans()
        .into_iter()
        .map(|s| (s.shot_id, s.start_frame, s.end_frame))
        .collect();
    let mutes = compute_god_bgm_mute_windows_with_root(Some(&ws), &project, &spans, 24);
    assert_eq!(mutes.len(), 2);
    // s1 mute ends cleanly at God's word end (3000ms <= m2 start 3167ms) with fade_in_ms == 0
    assert_eq!(mutes[0].start_ms, 1000);
    assert!(mutes[0].end_ms <= 3167);
    assert_eq!(mutes[0].fade_in_ms, 0);
    // s3 mute starts at God's first word (11500ms), after m3 ends (11000ms)
    assert_eq!(mutes[1].start_ms, 11500);
    assert_eq!(mutes[1].end_ms, 15000);

    let mix_spans = resolve_bgm_regions_to_mix_spans(&ws, &project, &spans, 24, &mutes).unwrap();
    let voices = vec![
        VoiceMixSpan { audio_path: god1_wav, start_sec: 1.0 },
        VoiceMixSpan { audio_path: god2_wav, start_sec: 11.5 },
    ];

    let out1 = ws.join("work/bgm_iso_1.wav");
    let out2 = ws.join("work/bgm_iso_2.wav");
    fs::create_dir_all(out1.parent().unwrap()).unwrap();
    render_bgm_track_only_wav(35.0, 48_000, &voices, &mix_spans, &out1).unwrap();
    render_bgm_track_only_wav(35.0, 48_000, &voices, &mix_spans, &out2).unwrap();
    assert_eq!(sha256_file(&out1).unwrap(), sha256_file(&out2).unwrap(), "deterministic mix");

    let mono = read_wav_file(&out1).unwrap().to_mono_f64();

    // 1. God's words are strictly 0.0 digital silence
    assert_eq!(max_abs_slice(&mono, 1.0, 3.0, 48_000), 0.0, "God 1 words must be exact 0.0");
    assert_eq!(max_abs_slice(&mono, 11.5, 13.5, 48_000), 0.0, "God 2 words must be exact 0.0");

    // 2. m2 inside s1 (3.4..4.9s, still inside God shot s1!) MUST be audible (piece wins!)
    let m2_in_s1_rms = rms_slice(&mono, 3.4, 4.9, 48_000);
    assert!(m2_in_s1_rms > 0.15, "m2 inside s1 after God's words must play (rms={m2_in_s1_rms})");

    // 3. m3 inside s3 before God's words (10.1..10.7s) MUST be audible
    let m3_in_s3_rms = rms_slice(&mono, 10.1, 10.7, 48_000);
    assert!(m3_in_s3_rms > 0.15, "m3 inside s3 before God's words must play (rms={m3_in_s3_rms})");

    // 4. Gaps between pieces MUST be strict 0.0 (no loop, no fill)
    assert_eq!(max_abs_slice(&mono, 0.0, 1.0, 48_000), 0.0, "pre-m2 gap must be exact 0.0");
    assert_eq!(max_abs_slice(&mono, 6.05, 7.95, 48_000), 0.0, "gap between m2 & m3 must be exact 0.0");
    assert_eq!(max_abs_slice(&mono, 13.55, 14.95, 48_000), 0.0, "gap before m4 must be exact 0.0");

    // 5. All 4 equal-power crossings (m4/m5, m5/m6, m6/m7, m7/m8) maintain steady RMS within +/-1.0 dB
    let steady_rms = rms_slice(&mono, 16.0, 17.5, 48_000);
    for (label, x_start, x_end) in [
        ("m4/m5", 18.2, 19.8),
        ("m5/m6", 22.2, 23.8),
        ("m6/m7", 26.2, 27.8),
        ("m7/m8", 30.2, 31.8),
    ] {
        let mid_rms = rms_slice(&mono, x_start, x_end, 48_000);
        let diff_db = 20.0 * (mid_rms / steady_rms).log10();
        assert!(
            diff_db.abs() < 1.0,
            "crossing {label} loudness drift {diff_db:.2} dB exceeded +/-1.0 dB (steady={steady_rms:.4}, mid={mid_rms:.4})"
        );
    }

    let _ = fs::remove_dir_all(&ws);
}
