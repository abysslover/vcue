//! V12 Wave 1 verification tests:
//! 1. Smooth God-speech ducking (`under_god_db: Some(-12.0)`), gap merging (`min_gap_to_raise_ms`),
//!    long-gap recovery, and 2-second moving-RMS quiet-passage lift (`quiet_lift_max_db: 9.0`).
//! 2. Explicit `BgmDip` (`-19 dB`) attenuation + `vcue import-bgm-plan` CLI parsing of
//!    `under_god_db` + `dips` with Undo/Redo support.
//! 3. Separate pre-mix stems (`work/export_voice.wav`, `work/export_bgm.wav`, `work/export_master.wav`),
//!    per-track gain preview (`build_chapter_audio_mix_with_gains`), and separated Voice/Music
//!    dB-scale (`-56..-10 dB`) waveform summary where soft `-32 dB` ducked music stays clearly visible.

use std::f64::consts::PI;
use std::fs;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};
use vcue_audio::{
    build_chapter_audio_mix_with_gains, read_wav_file, render_bgm_track_only_wav, write_wav_pcm16,
    BgmMixSpan, VoiceMixSpan, WavAudio,
};
use vcue_core::{
    compute_bgm_duck_and_dip_windows, compute_chapter_waveform_summary, dispatch,
    export_v4_chapter_with_mode, import_chapter_bgm_candidate, load_v4_workspace, redo_v4,
    resolve_bgm_regions_to_mix_spans, save_v4_workspace_pair, undo_v4, DispatchOptions, ExportMode,
};
use vcue_model::{
    sha256_bytes, BgmDip, BgmMixConfig, BgmRegion, Chapter, FileRef, Line, ProjectHistoryV4,
    ProjectV4, QualityTier, Shot, ShotAnchor, ShotLineRef, SCHEMA_PROJECT_V4,
};

fn scratch_dir(tag: &str) -> PathBuf {
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_nanos();
    let dir = crate::base_temp_dir().join(format!(
        "vcue_v12_{tag}_{}_{}",
        std::process::id(),
        nanos
    ));
    fs::create_dir_all(&dir).expect("create scratch dir");
    dir
}

fn synth_mono_sine_wav(path: &Path, sr: u32, sec: f64, freq_hz: f64, amp: f32) {
    if let Some(p) = path.parent() {
        fs::create_dir_all(p).unwrap();
    }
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

fn synth_stereo_sine_wav(path: &Path, sr: u32, sec: f64, freq_hz: f64, amp: f32) {
    if let Some(p) = path.parent() {
        fs::create_dir_all(p).unwrap();
    }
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

/// Writes a stereo sine WAV whose amplitude is `loud_amp` for `[0..quiet_start_sec)`
/// and drops to `quiet_amp` for `[quiet_start_sec..total_sec)`.
fn synth_loud_then_quiet_stereo_wav(
    path: &Path,
    sr: u32,
    total_sec: f64,
    quiet_start_sec: f64,
    freq_hz: f64,
    loud_amp: f32,
    quiet_amp: f32,
) {
    if let Some(p) = path.parent() {
        fs::create_dir_all(p).unwrap();
    }
    let frames = (sr as f64 * total_sec).round() as usize;
    let q_frame = (sr as f64 * quiet_start_sec).round() as usize;
    let mut samples = Vec::with_capacity(frames * 2);
    for i in 0..frames {
        let t = (i as f64) / (sr as f64);
        let amp = if i < q_frame { loud_amp } else { quiet_amp };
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
    .expect("write loud-then-quiet stereo wav");
}

fn window_rms(mono: &[f64], sr: u32, s0: f64, s1: f64) -> f64 {
    let a = ((s0 * sr as f64).round() as usize).min(mono.len());
    let b = ((s1 * sr as f64).round() as usize).min(mono.len());
    assert!(b > a, "invalid window [{s0}, {s1}]");
    let sum_sq: f64 = mono[a..b].iter().map(|&x| x * x).sum();
    (sum_sq / ((b - a) as f64)).sqrt()
}

fn mk_shot(id: &str, duration_frames: u32, lines: Vec<ShotLineRef>) -> Shot {
    Shot {
        id: id.to_string(),
        title: format!("Shot {id}"),
        direction: format!("Direction for {id}"),
        duration_frames,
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
        part_label: None,
        act_label: None,
    }
}

fn mk_line(id: &str, speaker: &str, text: &str, audio: FileRef) -> Line {
    Line {
        id: id.to_string(),
        speaker: speaker.to_string(),
        text: text.to_string(),
        tts_text: None,
        voice_id: format!("v_{id}"),
        audio: Some(audio),
        audio_text_sha256: Some(sha256_bytes(text.as_bytes())),
        subtitle_only: false,
    }
}

#[test]
fn test_1_smooth_god_ducking_gap_merge_long_recovery_and_quiet_lift() {
    let ws = scratch_dir("god_duck_quiet_lift");
    let sr = 48_000_u32;
    let fps = 24_u32;

    // 30s chapter (720f @ 24fps):
    // - s1 (0..4s, 96f): no speech (loud BGM reference)
    // - s2 (4..6s, 48f): God line 1 (2.0s -> 4..6s)
    // - s3 (6..9s, 72f): 3.0s gap (< 6.0s min_gap_to_raise_ms -> stays ducked!)
    // - s4 (9..11s, 48f): God line 2 (2.0s -> 9..11s)
    // - s5 (11..19s, 192f): 8.0s gap (> 6.0s -> recovers after 3s fade_up by 14s!)
    // - s6 (19..27s, 192f): God line 3 (6.0s -> 19..25s) over QUIET BGM passage (amp 0.025 -> ~ -35 dBFS -> +9 dB lift!)
    // - s7 (27..30s, 72f): outro
    let bgm_rel = "audio/bgm/bed_30s.wav";
    let bgm_abs = ws.join(bgm_rel);
    // Loud amp 0.45 (~ -10 dBFS, lift=0) for 0..18.5s; quiet amp 0.025 (~ -35 dBFS, lift=+9 dB) for 18.5..30s
    synth_loud_then_quiet_stereo_wav(&bgm_abs, sr, 30.0, 18.5, 440.0, 0.45, 0.025);
    let bgm_ref = FileRef::from_file(&bgm_abs, bgm_rel).unwrap();

    let g1_rel = "audio/voices/god1.wav";
    let g2_rel = "audio/voices/god2.wav";
    let g3_rel = "audio/voices/god3.wav";
    synth_mono_sine_wav(&ws.join(g1_rel), sr, 2.0, 110.0, 0.38);
    synth_mono_sine_wav(&ws.join(g2_rel), sr, 2.0, 110.0, 0.38);
    synth_mono_sine_wav(&ws.join(g3_rel), sr, 6.0, 110.0, 0.38);
    let g1_ref = FileRef::from_file(ws.join(g1_rel), g1_rel).unwrap();
    let g2_ref = FileRef::from_file(ws.join(g2_rel), g2_rel).unwrap();
    let g3_ref = FileRef::from_file(ws.join(g3_rel), g3_rel).unwrap();

    let project = ProjectV4 {
        schema: SCHEMA_PROJECT_V4.to_string(),
        chapter: Chapter {
            schema: "vcue.chapter/v4".to_string(),
            id: "ch_v12_duck".to_string(),
            title: "V12 Smooth God Duck Test".to_string(),
            fps,
            width: 320,
            height: 180,
            shot_ids: vec![
                "s1".into(),
                "s2".into(),
                "s3".into(),
                "s4".into(),
                "s5".into(),
                "s6".into(),
                "s7".into(),
            ],
            bgm_regions: vec![BgmRegion {
                id: "bed".into(),
                audio: bgm_ref,
                start: ShotAnchor {
                    shot_id: "s1".into(),
                    offset_frames: 0,
                },
                end: ShotAnchor {
                    shot_id: "s7".into(),
                    offset_frames: 72,
                },
                source_in_ms: 0,
                source_out_ms: None,
                candidate_id: None,
                gain_db: 0.0,
                duck_db: -9.0,
                fade_in_ms: 100,
                fade_out_ms: 100,
            }],
            bgm_candidates: Vec::new(),
            selected_bgm_candidate_id: None,
            script: Vec::new(),
            bgm_mix: Some(BgmMixConfig {
                under_god_db: Some(-12.0),
                under_talk_db: -9.0,
                god_fade_down_ms: 2000,
                god_fade_up_ms: 3000,
                min_gap_to_raise_ms: 6000,
                quiet_lift_max_db: 9.0,
            }),
            bgm_dips: Vec::new(),
        },
        lines: vec![
            mk_line("l_g1", "하나님", "내가 내 언약을 세우리니", g1_ref),
            mk_line("l_g2", "하나님", "무지개가 구름 속에 있으리라", g2_ref),
            mk_line("l_g3", "하나님", "영원한 언약을 기억하리라", g3_ref),
        ],
        shots: vec![
            mk_shot("s1", 96, vec![]),
            mk_shot(
                "s2",
                48,
                vec![ShotLineRef {
                    line_id: "l_g1".into(),
                    offset_frames: 0,
                }],
            ),
            mk_shot("s3", 72, vec![]),
            mk_shot(
                "s4",
                48,
                vec![ShotLineRef {
                    line_id: "l_g2".into(),
                    offset_frames: 0,
                }],
            ),
            mk_shot("s5", 192, vec![]),
            mk_shot(
                "s6",
                192,
                vec![ShotLineRef {
                    line_id: "l_g3".into(),
                    offset_frames: 0,
                }],
            ),
            mk_shot("s7", 72, vec![]),
        ],
        takes: Vec::new(),
        repairs: Vec::new(),
        sheets: Vec::new(),
        sets: Vec::new(),
        objects: Vec::new(),
    };
    project.validate().expect("valid project");

    let spans: Vec<(String, u32, u32)> = project
        .computed_shot_spans()
        .into_iter()
        .map(|s| (s.shot_id, s.start_frame, s.end_frame))
        .collect();
    let windows = compute_bgm_duck_and_dip_windows(Some(&ws), &project, &spans, fps);

    // 3s gap between god1 (4..6s) and god2 (9..11s) merges into ONE window [4000..11000];
    // 8s gap before god3 (19..25s) stays a SEPARATE window [19000..25000]!
    assert_eq!(windows.len(), 2, "expected 2 merged God duck windows, got {windows:?}");
    assert_eq!(windows[0].start_ms, 4_000);
    assert_eq!(windows[0].end_ms, 11_000);
    assert_eq!(windows[0].target_gain_db, Some(-12.0));
    assert_eq!(windows[0].fade_out_ms, 2_000);
    assert_eq!(windows[0].fade_in_ms, 3_000);
    assert_eq!(windows[0].quiet_lift_max_db, 9.0);
    assert_eq!(windows[1].start_ms, 19_000);
    assert_eq!(windows[1].end_ms, 25_000);

    let voices = vec![
        VoiceMixSpan {
            audio_path: ws.join(g1_rel),
            start_sec: 4.0,
        },
        VoiceMixSpan {
            audio_path: ws.join(g2_rel),
            start_sec: 9.0,
        },
        VoiceMixSpan {
            audio_path: ws.join(g3_rel),
            start_sec: 19.0,
        },
    ];
    let bgm_spans =
        resolve_bgm_regions_to_mix_spans(&ws, &project, &spans, fps, &windows).unwrap();

    let bgm_out = ws.join("bgm_smooth_duck.wav");
    render_bgm_track_only_wav(30.0, sr, &voices, &bgm_spans, &bgm_out).unwrap();
    let mono = read_wav_file(&bgm_out).unwrap().to_mono_f64();

    // Reference full BGM at [0.4..1.8s] (before 2.0s fade-down starts at 2.0s)
    let rms_full = window_rms(&mono, sr, 0.4, 1.8);
    assert!(rms_full > 0.25, "expected full BGM RMS > 0.25, got {rms_full}");

    // Under God line 1 [4.2..5.8s]: stays audible (> 0.0) at ~ -12.0 dB relative to full BGM
    let rms_god1 = window_rms(&mono, sr, 4.2, 5.8);
    assert!(rms_god1 > 0.05, "BGM must stay audible under God speech, got {rms_god1}");
    let god1_rel_db = 20.0 * (rms_god1 / rms_full).log10();
    assert!(
        (god1_rel_db - (-12.0)).abs() <= 0.8,
        "BGM under God1 should be ~ -12.0 dB, got {god1_rel_db:.2} dB"
    );

    // Across 3s gap [6.5..8.5s] (< 6s min_gap_to_raise_ms): MUST stay lowered at ~ -12.0 dB!
    let rms_short_gap = window_rms(&mono, sr, 6.5, 8.5);
    let short_gap_db = 20.0 * (rms_short_gap / rms_full).log10();
    assert!(
        (short_gap_db - (-12.0)).abs() <= 0.8,
        "BGM across 3s gap (< 6s) must stay lowered at ~ -12.0 dB, got {short_gap_db:.2} dB"
    );

    // Across 8s gap [14.5..16.5s] (after 3s fade_up finishes at 14.0s, before 2s fade_down at 17.0s):
    // MUST recover to full BGM level (~ 0.0 dB relative)!
    let rms_long_gap = window_rms(&mono, sr, 14.5, 16.5);
    let long_gap_db = 20.0 * (rms_long_gap / rms_full).log10();
    assert!(
        long_gap_db.abs() <= 0.8,
        "BGM across 8s gap (> 6s) must recover to ~0.0 dB, got {long_gap_db:.2} dB"
    );

    // Inside quiet passage under God line 3 [21.0..24.0s]:
    // Un-ducked quiet RMS = 0.025 / sqrt(2) = 0.017678 (~ -35.05 dBFS -> +9.0 dB lift -> effective -3.0 dB!)
    let rms_quiet_unducked = 0.025_f64 / std::f64::consts::SQRT_2;
    let rms_quiet_god = window_rms(&mono, sr, 21.0, 24.0);
    let quiet_rel_db = 20.0 * (rms_quiet_god / rms_quiet_unducked).log10();
    assert!(
        (quiet_rel_db - (-3.0)).abs() <= 1.0,
        "quiet passage under God with +9 dB lift should be ~ -3.0 dB relative to quiet input, got {quiet_rel_db:.2} dB"
    );

    let _ = fs::remove_dir_all(&ws);
}

#[test]
fn test_2_explicit_bgm_dip_and_cli_import_bgm_plan_with_undo() {
    let ws = scratch_dir("dip_and_cli");
    let sr = 48_000_u32;
    let fps = 24_u32;

    let bgm_src = ws.join("src_bgm.wav");
    synth_stereo_sine_wav(&bgm_src, sr, 15.0, 330.0, 0.45);

    let mut project = ProjectV4 {
        schema: SCHEMA_PROJECT_V4.to_string(),
        chapter: Chapter {
            schema: "vcue.chapter/v4".to_string(),
            id: "ch_v12_dip".to_string(),
            title: "V12 Dip & CLI Plan Test".to_string(),
            fps,
            width: 320,
            height: 180,
            shot_ids: vec!["s1".into(), "s2".into(), "s3".into()],
            bgm_regions: Vec::new(),
            bgm_candidates: Vec::new(),
            selected_bgm_candidate_id: None,
            script: Vec::new(),
            bgm_mix: None,
            bgm_dips: Vec::new(),
        },
        lines: Vec::new(),
        shots: vec![
            mk_shot("s1", 120, vec![]), // 0..5s
            mk_shot("s2", 120, vec![]), // 5..10s
            mk_shot("s3", 120, vec![]), // 10..15s
        ],
        takes: Vec::new(),
        repairs: Vec::new(),
        sheets: Vec::new(),
        sets: Vec::new(),
        objects: Vec::new(),
    };
    let mut history = ProjectHistoryV4::new();
    let cand = import_chapter_bgm_candidate(
        &ws,
        &mut project,
        &mut history,
        &bgm_src,
        "Main Bed",
        42,
        "warm strings",
        "steady",
        15,
    )
    .unwrap();
    save_v4_workspace_pair(&ws, &project, &history).unwrap();

    // Write BGM plan JSON using cues.json-compatible `from`/`to` (`shot`/`frame`) + `why_ko` + `under_god_db` + `dips`
    let plan_path = ws.join("bgm_plan.json");
    let plan_json = serde_json::json!({
        "main_candidate_id": cand.id,
        "under_god_db": -12.0,
        "under_talk_db": -9.0,
        "god_fade_down_ms": 2000,
        "god_fade_up_ms": 3000,
        "min_gap_to_raise_ms": 6000,
        "quiet_lift_max_db": 9.0,
        "regions": [
            {
                "id": "m1",
                "candidate_id": cand.id,
                "start": { "shot_id": "s1", "offset_frames": 0 },
                "end": { "shot_id": "s3", "offset_frames": 120 },
                "source_in_ms": 0,
                "fade_in_ms": 100,
                "fade_out_ms": 100,
                "gain_db": 0.0,
                "duck_db": -9.0
            }
        ],
        "dips": [
            {
                "from": { "shot": "s2", "frame": 0 },
                "to": { "shot": "s2", "frame": 72 },
                "db": -19.0,
                "fade_down_ms": 1200,
                "fade_up_ms": 2000,
                "why_ko": "그릇 소리와 숨죽인 순간"
            }
        ]
    });
    fs::write(&plan_path, serde_json::to_string_pretty(&plan_json).unwrap()).unwrap();

    // Import via CLI `vcue import-bgm-plan`
    let out = dispatch(
        "import-bgm-plan",
        &serde_json::json!({
            "plan": plan_path.to_string_lossy(),
        }),
        &DispatchOptions {
            root: Some(ws.clone()),
            json: true,
            dry_run: false,
        },
    );
    assert!(out.ok, "import-bgm-plan failed: {}", out.human_text);
    assert_eq!(out.data["bgm_mix"]["under_god_db"], -12.0);
    assert_eq!(out.data["bgm_dips"][0]["id"], "dip_01");
    assert_eq!(out.data["bgm_dips"][0]["db"], -19.0);

    let (mut loaded_proj, mut loaded_hist) = load_v4_workspace(&ws).unwrap();
    let mix_cfg = loaded_proj.chapter.bgm_mix.clone().expect("bgm_mix persisted");
    assert_eq!(mix_cfg.under_god_db, Some(-12.0));
    assert_eq!(mix_cfg.under_talk_db, -9.0);
    assert_eq!(loaded_proj.chapter.bgm_dips.len(), 1);
    assert_eq!(loaded_proj.chapter.bgm_dips[0].db, -19.0);
    assert_eq!(
        loaded_proj.chapter.bgm_dips[0].reason.as_deref(),
        Some("그릇 소리와 숨죽인 순간")
    );

    // Render BGM track and verify the -19 dB dip at [5.0..8.0s] and full recovery at [11.0..14.0s]
    let spans: Vec<(String, u32, u32)> = loaded_proj
        .computed_shot_spans()
        .into_iter()
        .map(|s| (s.shot_id, s.start_frame, s.end_frame))
        .collect();
    let windows = compute_bgm_duck_and_dip_windows(Some(&ws), &loaded_proj, &spans, fps);
    assert_eq!(windows.len(), 1);
    assert_eq!(windows[0].start_ms, 5_000);
    assert_eq!(windows[0].end_ms, 8_000);
    assert_eq!(windows[0].target_gain_db, Some(-19.0));

    let bgm_spans =
        resolve_bgm_regions_to_mix_spans(&ws, &loaded_proj, &spans, fps, &windows).unwrap();
    let dip_wav = ws.join("dip_bgm.wav");
    render_bgm_track_only_wav(15.0, sr, &[], &bgm_spans, &dip_wav).unwrap();
    let mono = read_wav_file(&dip_wav).unwrap().to_mono_f64();

    let rms_before = window_rms(&mono, sr, 0.5, 3.0);
    let rms_dip = window_rms(&mono, sr, 5.2, 7.8);
    let rms_after = window_rms(&mono, sr, 11.0, 14.0);
    let dip_rel_db = 20.0 * (rms_dip / rms_before).log10();
    let after_rel_db = 20.0 * (rms_after / rms_before).log10();
    assert!(
        (dip_rel_db - (-19.0)).abs() <= 0.8,
        "dip window should attenuate by ~ -19.0 dB, got {dip_rel_db:.2} dB"
    );
    assert!(
        after_rel_db.abs() <= 0.8,
        "post-dip recovery should return to ~ 0.0 dB, got {after_rel_db:.2} dB"
    );

    // Verify Undo restores pre-plan state (bgm_mix: None, bgm_dips empty) and Redo restores it
    undo_v4(&ws, &mut loaded_proj, &mut loaded_hist).expect("undo plan");
    assert!(loaded_proj.chapter.bgm_mix.is_none());
    assert!(loaded_proj.chapter.bgm_dips.is_empty());
    redo_v4(&ws, &mut loaded_proj, &mut loaded_hist).expect("redo plan");
    assert_eq!(
        loaded_proj.chapter.bgm_mix.as_ref().and_then(|m| m.under_god_db),
        Some(-12.0)
    );
    assert_eq!(loaded_proj.chapter.bgm_dips.len(), 1);

    let _ = fs::remove_dir_all(&ws);
}

#[test]
fn test_3_export_separate_stems_and_dual_db_scale_waveform() {
    let ws = scratch_dir("stems_and_wave");
    let sr = 48_000_u32;
    let fps = 24_u32;

    // 16s chapter (384f @ 24fps):
    // - s1 (0..4s, 96f): BGM only (no voice)
    // - s2 (4..8s, 96f): God speaks (4.0..7.0s) over smooth -12 dB ducked BGM (BGM at -20 dBFS -> ducked to ~ -32 dBFS!)
    // - s3 (8..12s, 96f): BGM with explicit -19 dB dip across [9.0..11.0s] (no voice)
    // - s4 (12..16s, 96f): Narrator speaks (12.5..15.0s), NO BGM region (proves export_bgm.wav has 0 voice bleed!)
    let bgm_rel = "audio/bgm/soft_bed.wav";
    // Amp 0.1414 -> peak -17 dBFS (with -3 dB gain_db -> -20 dBFS; under -12 dB God duck -> -32 dBFS!)
    synth_stereo_sine_wav(&ws.join(bgm_rel), sr, 12.0, 440.0, 0.1414);
    let bgm_ref = FileRef::from_file(ws.join(bgm_rel), bgm_rel).unwrap();

    let god_rel = "audio/voices/god.wav";
    let narr_rel = "audio/voices/narr.wav";
    synth_mono_sine_wav(&ws.join(god_rel), sr, 3.0, 120.0, 0.35);
    synth_mono_sine_wav(&ws.join(narr_rel), sr, 2.5, 220.0, 0.35);
    let god_ref = FileRef::from_file(ws.join(god_rel), god_rel).unwrap();
    let narr_ref = FileRef::from_file(ws.join(narr_rel), narr_rel).unwrap();

    let project = ProjectV4 {
        schema: SCHEMA_PROJECT_V4.to_string(),
        chapter: Chapter {
            schema: "vcue.chapter/v4".to_string(),
            id: "ch_v12_stems".to_string(),
            title: "V12 Separate Stems & Dual dB Waveform".to_string(),
            fps,
            width: 320,
            height: 180,
            shot_ids: vec!["s1".into(), "s2".into(), "s3".into(), "s4".into()],
            bgm_regions: vec![BgmRegion {
                id: "m1".into(),
                audio: bgm_ref,
                start: ShotAnchor {
                    shot_id: "s1".into(),
                    offset_frames: 0,
                },
                end: ShotAnchor {
                    shot_id: "s3".into(),
                    offset_frames: 96,
                },
                source_in_ms: 0,
                source_out_ms: None,
                candidate_id: None,
                gain_db: -3.0,
                duck_db: -9.0,
                fade_in_ms: 100,
                fade_out_ms: 100,
            }],
            bgm_candidates: Vec::new(),
            selected_bgm_candidate_id: None,
            script: Vec::new(),
            bgm_mix: Some(BgmMixConfig {
                under_god_db: Some(-12.0),
                under_talk_db: -9.0,
                god_fade_down_ms: 1000,
                god_fade_up_ms: 1000,
                min_gap_to_raise_ms: 6000,
                quiet_lift_max_db: 0.0,
            }),
            bgm_dips: vec![BgmDip {
                id: "dip_hush".into(),
                start: ShotAnchor {
                    shot_id: "s3".into(),
                    offset_frames: 24, // 9.0s
                },
                end: ShotAnchor {
                    shot_id: "s3".into(),
                    offset_frames: 72, // 11.0s
                },
                db: -19.0,
                fade_down_ms: 300,
                fade_up_ms: 300,
                reason: Some("hush".into()),
            }],
        },
        lines: vec![
            mk_line("l_god", "하나님", "보라 내가 언약을 세우노라", god_ref),
            mk_line("l_narr", "노아", "무지개가 구름 사이에 나타났도다", narr_ref),
        ],
        shots: vec![
            mk_shot("s1", 96, vec![]),
            mk_shot(
                "s2",
                96,
                vec![ShotLineRef {
                    line_id: "l_god".into(),
                    offset_frames: 0,
                }],
            ),
            mk_shot("s3", 96, vec![]),
            mk_shot(
                "s4",
                96,
                vec![ShotLineRef {
                    line_id: "l_narr".into(),
                    offset_frames: 12,
                }],
            ),
        ],
        takes: Vec::new(),
        repairs: Vec::new(),
        sheets: Vec::new(),
        sets: Vec::new(),
        objects: Vec::new(),
    };
    project.validate().expect("valid project");

    // 1. Export chapter in DraftPreview mode -> verifies work/export_voice.wav, work/export_bgm.wav, work/export_master.wav
    let out_mp4 = ws.join("exports").join("chapter_v12.mp4");
    let report = export_v4_chapter_with_mode(&ws, &project, &out_mp4, ExportMode::DraftPreview, None)
        .expect("export chapter draft");
    assert!(report.verified_ok);
    assert!(report.master_wav.is_file());
    let voice_stem_path = report
        .voice_stem_wav
        .as_ref()
        .expect("voice_stem_wav populated");
    let bgm_stem_path = report.bgm_stem_wav.as_ref().expect("bgm_stem_wav populated");
    assert!(voice_stem_path.ends_with("work/export_voice.wav"));
    assert!(bgm_stem_path.ends_with("work/export_bgm.wav"));
    assert!(voice_stem_path.is_file());
    assert!(bgm_stem_path.is_file());

    let voice_mono = read_wav_file(voice_stem_path).unwrap().to_mono_f64();
    let bgm_mono = read_wav_file(bgm_stem_path).unwrap().to_mono_f64();
    let master_mono = read_wav_file(&report.master_wav).unwrap().to_mono_f64();

    // Voice stem: exact 0.0 during BGM-only s1 [0.5..3.5s], strong during s2 God [4.5..6.5s] and s4 Narrator [13.0..14.5s]
    assert_eq!(
        window_rms(&voice_mono, sr, 0.5, 3.5),
        0.0,
        "export_voice.wav must have 0 BGM bleed in s1"
    );
    assert!(window_rms(&voice_mono, sr, 4.5, 6.5) > 0.20);
    assert!(window_rms(&voice_mono, sr, 13.0, 14.5) > 0.20);

    // BGM stem: strong during s1 [0.5..2.5s], smoothly ducked (> 0) during God s2 [4.5..6.5s],
    // exact 0.0 during voice-only s4 [13.0..14.5s] (0 voice bleed!)
    let bgm_s1 = window_rms(&bgm_mono, sr, 0.5, 2.5);
    let bgm_s2 = window_rms(&bgm_mono, sr, 4.5, 6.5);
    assert!(bgm_s1 > 0.05);
    assert!(bgm_s2 > 0.01 && bgm_s2 < bgm_s1 * 0.35);
    assert_eq!(
        window_rms(&bgm_mono, sr, 13.0, 14.5),
        0.0,
        "export_bgm.wav must have 0 voice bleed in s4"
    );

    // Master contains both BGM in s1 and voice in s4
    assert!(window_rms(&master_mono, sr, 0.5, 2.5) > 0.05);
    assert!(window_rms(&master_mono, sr, 13.0, 14.5) > 0.20);

    // Also verify build_chapter_audio_mix_with_gains (music muted -> voice only; voice muted -> BGM only)
    let spans: Vec<(String, u32, u32)> = project
        .computed_shot_spans()
        .into_iter()
        .map(|s| (s.shot_id, s.start_frame, s.end_frame))
        .collect();
    let wins = compute_bgm_duck_and_dip_windows(Some(&ws), &project, &spans, fps);
    let bgm_mix_spans: Vec<BgmMixSpan> =
        resolve_bgm_regions_to_mix_spans(&ws, &project, &spans, fps, &wins).unwrap();
    let voice_mix_spans = vec![
        VoiceMixSpan {
            audio_path: ws.join(god_rel),
            start_sec: 4.0,
        },
        VoiceMixSpan {
            audio_path: ws.join(narr_rel),
            start_sec: 12.5,
        },
    ];
    let bgm_muted_out = ws.join("work").join("preview_voice_only.wav");
    build_chapter_audio_mix_with_gains(16.0, sr, &voice_mix_spans, &bgm_mix_spans, 1.0, 0.0, &bgm_muted_out)
        .unwrap();
    let v_only = read_wav_file(&bgm_muted_out).unwrap().to_mono_f64();
    assert_eq!(window_rms(&v_only, sr, 0.5, 2.5), 0.0);
    assert!(window_rms(&v_only, sr, 4.5, 6.5) > 0.20);

    // 2. Dual dB-scale (-56..-10 dB) waveform summary
    let wf = compute_chapter_waveform_summary(&ws, &project, 320);
    assert_eq!(wf.god_duck_db, Some(-12.0));
    assert_eq!(wf.dip_windows.len(), 1);
    assert!((wf.dip_windows[0].2 - (-19.0)).abs() < 1e-4);
    assert_eq!(wf.voice_peaks_db.len(), 320);
    assert_eq!(wf.music_peaks_db.len(), 320);

    // Bucket index helper: 320 buckets over 16s -> 20 buckets/sec
    let slice_max = |arr: &[f32], s0: f64, s1: f64| -> f32 {
        let a = ((s0 / 16.0) * 320.0).round() as usize;
        let b = ((s1 / 16.0) * 320.0).round() as usize;
        arr[a..b].iter().copied().fold(0.0_f32, f32::max)
    };

    // Voice lane: 0.0 during BGM-only s1 [0.5..3.5s], high during God s2 [4.5..6.5s] and Narrator s4 [13.0..14.5s]
    assert_eq!(slice_max(&wf.voice_peaks_db, 0.5, 3.5), 0.0);
    assert!(slice_max(&wf.voice_peaks_db, 4.5, 6.5) > 0.80);
    assert!(slice_max(&wf.voice_peaks_db, 13.0, 14.5) > 0.80);

    // Music lane: full ~ -20 dB in s1 [0.5..2.5s] (~ 0.78 on -56..-10 dB scale),
    // ducked ~ -32 dB under God in s2 [4.5..6.5s] (~ 0.52 -> clearly visible > 0.2!),
    // dipped ~ -39 dB in s3 dip [9.4..10.6s] (lower than s2 God duck, still > 0.2),
    // exact 0.0 in voice-only s4 [13.0..14.5s]!
    let m_s1 = slice_max(&wf.music_peaks_db, 0.5, 2.5);
    let m_god = slice_max(&wf.music_peaks_db, 4.5, 6.5);
    let m_dip = slice_max(&wf.music_peaks_db, 9.4, 10.6);
    let m_s4 = slice_max(&wf.music_peaks_db, 13.0, 14.5);
    assert!(m_s1 > 0.65, "s1 full music_peaks_db should be > 0.65, got {m_s1:.3}");
    assert!(
        m_god > 0.20 && m_god < m_s1 - 0.10,
        "soft -32 dB ducked music under God must be clearly visible (> 0.2) and below full BGM: m_god={m_god:.3}, m_s1={m_s1:.3}"
    );
    assert!(
        m_dip > 0.20 && m_dip < m_god,
        "explicit -19 dB dip ({m_dip:.3}) must be visibly lower than -12 dB God duck ({m_god:.3}) while staying > 0.2"
    );
    assert_eq!(m_s4, 0.0, "music_peaks_db must be 0.0 during voice-only s4");

    // In smooth God-ducking mode, active_music_at still reports the active music span under God's speech!
    assert!(wf.active_music_at(5.5 / 16.0).is_some());

    let _ = fs::remove_dir_all(&ws);
}
