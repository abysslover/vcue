//! End-to-end verification tests for V-BGM1 & V-BGM2 in `vcue-core`:
//! - V-BGM1: Non-destructive import of 4 Chapter BGM candidates, selection switching,
//!   Undo restoration, zero file deletion, and legacy ProjectV4 JSON serde compatibility.
//! - V-BGM2: Speaker-driven God-speech mute window computation (including consecutive
//!   God-speech shots), full DraftPreview & FinalMaster export with selected BGM candidate,
//!   exact digital silence during God's speech, deterministic master WAV output, and
//!   FinalMaster mock-provenance blocking.

use std::f64::consts::PI;
use std::fs;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};
use vcue_audio::{
    read_wav_file, render_bgm_track_only_wav, write_wav_pcm16, BgmMixSpan, VoiceMixSpan, WavAudio,
};
use vcue_core::{
    apply_bgm_plan_to_project, compute_god_bgm_mute_windows, dispatch, export_v4_chapter_with_mode,
    import_chapter_bgm_candidate, is_god_speaker, resolve_bgm_regions_to_mix_spans,
    save_v4_workspace_pair, select_chapter_bgm_candidate, undo_v4, BgmPieceInput, BgmPlanFile,
    DispatchOptions, ExportMode, GOD_BGM_FADE_IN_MS, GOD_BGM_FADE_OUT_MS,
};
use vcue_model::{
    sha256_bytes, sha256_file, Chapter, FileRef, Line, ProjectHistoryV4, ProjectV4, QualityTier,
    Shot, ShotAnchor, ShotLineRef, Take, TakeOrigin, SCHEMA_PROJECT_V4,
};
use vcue_splice::{synthesize_shot_mp4, SynthTierStyle, SynthVisualSpec};

fn scratch_dir(tag: &str) -> PathBuf {
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_nanos();
    let dir = crate::base_temp_dir().join(format!(
        "vcue_vbgm_e2e_{tag}_{}_{}",
        std::process::id(),
        nanos
    ));
    fs::create_dir_all(&dir).expect("create scratch dir");
    dir
}

fn write_tone_wav(path: &Path, sr: u32, sec: f64, freq_hz: f64, amp: f32, channels: u16) {
    if let Some(p) = path.parent() {
        fs::create_dir_all(p).unwrap();
    }
    let frames = (sr as f64 * sec).round() as usize;
    let mut samples = Vec::with_capacity(frames * (channels as usize));
    for i in 0..frames {
        let t = (i as f64) / (sr as f64);
        let s = ((2.0 * PI * freq_hz * t).sin() as f32) * amp;
        for _ in 0..channels {
            samples.push(s);
        }
    }
    write_wav_pcm16(
        path,
        &WavAudio {
            sample_rate: sr,
            channels,
            samples,
        },
    )
    .expect("write wav");
}

fn build_four_shot_project(ws: &Path) -> (ProjectV4, ProjectHistoryV4) {
    let fps = 24u32;
    let w = 160u32;
    let h = 90u32;

    // 4 real non-mock shot videos:
    // s1: 0..3s (72f, no speech)
    // s2: 3..6s (72f, narrator)
    // s3: 6..10s (96f, God)
    // s4: 10..13s (72f, post-God silent shot)
    let shot_specs = [
        ("s1", "Opening Valley", 72u32, 11u64),
        ("s2", "Narrator Line", 72u32, 22u64),
        ("s3", "God Covenant Speech", 96u32, 33u64),
        ("s4", "Rainbow Aftermath", 72u32, 44u64),
    ];

    let mut shots = Vec::new();
    let mut takes = Vec::new();
    for (sid, title, frames, seed) in shot_specs {
        let rel = format!("media/takes/real_{sid}.mp4");
        let abs = ws.join(&rel);
        fs::create_dir_all(abs.parent().unwrap()).unwrap();
        let spec = SynthVisualSpec::new(w, h, fps, frames, seed, SynthTierStyle::Standard, sid);
        synthesize_shot_mp4(&abs, &spec).expect("synth take mp4");
        let fref = FileRef::from_file(&abs, rel).unwrap();
        let tid = format!("take_{sid}");
        takes.push(Take {
            id: tid.clone(),
            shot_id: sid.to_string(),
            origin: TakeOrigin::Imported,
            video: fref,
            in_frame: 0,
            frame_count: frames,
            parent_take_id: None,
            repair_id: None,
            recipe: None,
            quality_tier: Some(QualityTier::Standard),
            first_frame_sha256: None,
        });
        shots.push(Shot {
            id: sid.to_string(),
            title: title.to_string(),
            direction: format!("Direction for {sid}"),
            duration_frames: frames,
            lines: Vec::new(),
            sheet_ids: Vec::new(),
            selected_take_id: Some(tid.clone()),
            approved_take_id: Some(tid),
            quality_tier: QualityTier::Standard,
            blocking: None,
            first_frames: Vec::new(),
            selected_first_frame_id: None,
            approved_first_frame_id: None,
            no_first_frame: true,
            part_label: None, act_label: None,
        });
    }

    // Real non-mock voice WAVs (fit cleanly inside shot durations)
    let narr_rel = "audio/voices/narrator_l1.wav";
    let god_rel = "audio/voices/god_l2.wav";
    write_tone_wav(&ws.join(narr_rel), 48_000, 2.0, 220.0, 0.35, 1);
    write_tone_wav(&ws.join(god_rel), 48_000, 3.0, 110.0, 0.40, 1);

    let narr_text = "And the rain ceased over the earth.";
    let god_text = "내가 내 무지개를 구름 속에 두었나니";

    let lines = vec![
        Line {
            id: "l_narr".to_string(),
            speaker: "Narrator".to_string(),
            text: narr_text.to_string(),
            tts_text: None,
            voice_id: "v_narr".to_string(),
            audio: Some(FileRef::from_file(&ws.join(narr_rel), narr_rel).unwrap()),
            audio_text_sha256: Some(sha256_bytes(narr_text.as_bytes())),
            subtitle_only: false,
        },
        Line {
            id: "l_god".to_string(),
            speaker: "하나님".to_string(),
            text: god_text.to_string(),
            tts_text: None,
            voice_id: "v_god".to_string(),
            audio: Some(FileRef::from_file(&ws.join(god_rel), god_rel).unwrap()),
            audio_text_sha256: Some(sha256_bytes(god_text.as_bytes())),
            subtitle_only: false,
        },
    ];

    shots[1].lines.push(ShotLineRef {
        line_id: "l_narr".to_string(),
        offset_frames: 0,
    });
    shots[2].lines.push(ShotLineRef {
        line_id: "l_god".to_string(),
        offset_frames: 0,
    });

    let project = ProjectV4 {
        schema: SCHEMA_PROJECT_V4.to_string(),
        chapter: Chapter {
            schema: "vcue.chapter/v4".to_string(),
            id: "ch_bgm_e2e".to_string(),
            title: "V-BGM E2E Test".to_string(),
            fps,
            width: w,
            height: h,
            shot_ids: vec![
                "s1".to_string(),
                "s2".to_string(),
                "s3".to_string(),
                "s4".to_string(),
            ],
            bgm_regions: Vec::new(),
            bgm_candidates: Vec::new(),
            selected_bgm_candidate_id: None,
            script: Vec::new(),
            bgm_mix: None,
            bgm_dips: Vec::new(),
        },
        lines,
        shots,
        takes,
        repairs: Vec::new(),
        sheets: Vec::new(),
        sets: Vec::new(),
        objects: Vec::new(),
    };
    project.validate().expect("valid seeded project");
    (project, ProjectHistoryV4::new())
}

#[test]
fn v_bgm1_four_candidates_non_destructive_select_undo_and_serde_compat() {
    let ws = scratch_dir("bgm1_ws");
    let ext = scratch_dir("bgm1_ext");
    let (mut project, mut history) = build_four_shot_project(&ws);

    // Reject invalid / empty / non-audio files
    let bad_empty = ext.join("empty.wav");
    fs::write(&bad_empty, b"").unwrap();
    assert!(import_chapter_bgm_candidate(
        &ws,
        &mut project,
        &mut history,
        &bad_empty,
        "Empty",
        1,
        "",
        "",
        0,
    )
    .is_err());

    let bad_txt = ext.join("not_audio.txt");
    fs::write(&bad_txt, b"hello world not a wav").unwrap();
    assert!(import_chapter_bgm_candidate(
        &ws,
        &mut project,
        &mut history,
        &bad_txt,
        "Text",
        2,
        "",
        "",
        0,
    )
    .is_err());

    // Import 4 distinct BGM candidates
    let mut imported = Vec::new();
    for i in 0..4u64 {
        let src = ext.join(format!("draft_{i}.wav"));
        write_tone_wav(&src, 48_000, 4.0, 330.0 + (i as f64) * 55.0, 0.35, 2);
        let cand = import_chapter_bgm_candidate(
            &ws,
            &mut project,
            &mut history,
            &src,
            &format!("Draft {}", i + 1),
            1000 + i,
            &format!("Warm orchestral bed #{i}"),
            "intro-verse-crescendo",
            4,
        )
        .expect("import bgm candidate");
        assert!(cand.audio.path.starts_with("audio/bgm/bgm_cand_"));
        assert!(cand.audio.path.ends_with(".wav"));
        assert!(ws.join(&cand.audio.path).is_file());
        imported.push(cand);
    }
    assert_eq!(project.chapter.bgm_candidates.len(), 4);
    assert_eq!(project.chapter.selected_bgm_candidate_id, None);

    // Select candidate #2
    select_chapter_bgm_candidate(&mut project, &mut history, &imported[1].id)
        .expect("select #2");
    assert_eq!(
        project.chapter.selected_bgm_candidate_id.as_deref(),
        Some(imported[1].id.as_str())
    );
    assert_eq!(
        project.chapter.selected_bgm_candidate().map(|c| c.id.as_str()),
        Some(imported[1].id.as_str())
    );

    // Switch to candidate #4 -> all 4 candidates and WAV files stay intact
    select_chapter_bgm_candidate(&mut project, &mut history, &imported[3].id)
        .expect("select #4");
    assert_eq!(
        project.chapter.selected_bgm_candidate_id.as_deref(),
        Some(imported[3].id.as_str())
    );
    assert_eq!(project.chapter.bgm_candidates.len(), 4);
    for c in &imported {
        assert!(ws.join(&c.audio.path).is_file(), "file must never be deleted");
    }

    // Undo restores selection back to #2, and all 4 files remain intact!
    let undo_label = undo_v4(&ws, &mut project, &mut history).expect("undo selection");
    assert!(undo_label.contains(&imported[3].id));
    assert_eq!(
        project.chapter.selected_bgm_candidate_id.as_deref(),
        Some(imported[1].id.as_str())
    );
    assert_eq!(project.chapter.bgm_candidates.len(), 4);
    for c in &imported {
        assert!(ws.join(&c.audio.path).is_file(), "file must never be deleted after undo");
    }

    // Serde backward compatibility: legacy JSON without bgm_candidates / selected_bgm_candidate_id
    let mut legacy_val = serde_json::to_value(&project).unwrap();
    let ch_obj = legacy_val["chapter"].as_object_mut().unwrap();
    ch_obj.remove("bgm_candidates");
    ch_obj.remove("selected_bgm_candidate_id");
    let legacy_json = serde_json::to_string(&legacy_val).unwrap();
    let parsed: ProjectV4 = serde_json::from_str(&legacy_json).expect("legacy json deserializes");
    assert!(parsed.chapter.bgm_candidates.is_empty());
    assert!(parsed.chapter.selected_bgm_candidate_id.is_none());

    let _ = fs::remove_dir_all(&ws);
    let _ = fs::remove_dir_all(&ext);
}

#[test]
fn v_bgm2_speaker_rules_consecutive_merge_and_full_export_e2e() {
    // 1. Speaker detection contract
    for yes in [
        "god",
        "God",
        "  GOD  ",
        "yahweh",
        "Jehovah",
        "lord",
        "The Lord",
        "god_voice",
        "God (voice)",
        "하나님",
        "하나님(목소리)",
        "여호와",
        "주님",
    ] {
        assert!(is_god_speaker(yes), "expected is_god_speaker('{yes}') == true");
    }
    for no in ["Narrator", "Noah", "Shem", "해설", "노아", "", "   "] {
        assert!(!is_god_speaker(no), "expected is_god_speaker('{no}') == false");
    }

    // 2. Full export E2E (DraftPreview + FinalMaster) with selected BGM candidate & God mute window
    let ws = scratch_dir("bgm2_ws");
    let ext = scratch_dir("bgm2_ext");
    let (mut project, mut history) = build_four_shot_project(&ws);

    let bgm_src = ext.join("covenant_theme_4s.wav");
    write_tone_wav(&bgm_src, 48_000, 4.0, 440.0, 0.45, 2);
    let cand = import_chapter_bgm_candidate(
        &ws,
        &mut project,
        &mut history,
        &bgm_src,
        "Covenant Theme",
        777,
        "Solemn orchestral strings",
        "loop",
        4,
    )
    .expect("import bgm");
    select_chapter_bgm_candidate(&mut project, &mut history, &cand.id).expect("select bgm");

    // Verify computed God mute windows directly
    let shot_spans = vec![
        ("s1".to_string(), 0u32, 72u32),
        ("s2".to_string(), 72u32, 144u32),
        ("s3".to_string(), 144u32, 240u32),
        ("s4".to_string(), 240u32, 312u32),
    ];
    let mute_windows = compute_god_bgm_mute_windows(&project, &shot_spans, 24);
    assert_eq!(mute_windows.len(), 1);
    assert_eq!(mute_windows[0].start_ms, 6_000);
    assert_eq!(mute_windows[0].end_ms, 10_000);
    assert_eq!(mute_windows[0].fade_out_ms, GOD_BGM_FADE_OUT_MS);
    assert_eq!(mute_windows[0].fade_in_ms, GOD_BGM_FADE_IN_MS);

    // Consecutive God shots merge seamlessly into a single window!
    let mut proj_consec = project.clone();
    proj_consec.shots[3].lines.push(ShotLineRef {
        line_id: "l_god".to_string(),
        offset_frames: 12,
    });
    let merged = compute_god_bgm_mute_windows(&proj_consec, &shot_spans, 24);
    assert_eq!(merged.len(), 1);
    assert_eq!(merged[0].start_ms, 6_000);
    assert_eq!(merged[0].end_ms, 13_000);

    // DraftPreview export succeeds
    let draft_mp4 = ws.join("exports").join("chapter_draft.mp4");
    let draft_rep = export_v4_chapter_with_mode(
        &ws,
        &project,
        &draft_mp4,
        ExportMode::DraftPreview,
        None,
    )
    .expect("DraftPreview export");
    assert!(draft_rep.verified_ok);
    assert_eq!(draft_rep.bgm_count, 1);
    assert_eq!(draft_rep.voice_count, 2);

    // FinalMaster export succeeds twice with byte-identical export_master.wav
    let final_mp4_1 = ws.join("exports").join("chapter_final_1.mp4");
    let rep1 = export_v4_chapter_with_mode(
        &ws,
        &project,
        &final_mp4_1,
        ExportMode::FinalMaster,
        None,
    )
    .expect("FinalMaster export #1");
    assert!(rep1.verified_ok);
    assert_eq!(rep1.total_frames, 312);
    assert_eq!(rep1.probed_frames, 312);
    assert_eq!(rep1.bgm_count, 1);
    let master_sha_1 = sha256_file(&rep1.master_wav).expect("sha master wav #1");

    let final_mp4_2 = ws.join("exports").join("chapter_final_2.mp4");
    let rep2 = export_v4_chapter_with_mode(
        &ws,
        &project,
        &final_mp4_2,
        ExportMode::FinalMaster,
        None,
    )
    .expect("FinalMaster export #2");
    let master_sha_2 = sha256_file(&rep2.master_wav).expect("sha master wav #2");
    assert_eq!(
        master_sha_1, master_sha_2,
        "repeated chapter exports must produce byte-identical master WAVs"
    );

    // Verify isolated BGM track for the same export spans has exact 0.0 during God shot (6..10s)
    let iso_wav = ws.join("work").join("iso_bgm.wav");
    let voices = vec![
        VoiceMixSpan {
            audio_path: ws.join("audio/voices/narrator_l1.wav"),
            start_sec: 3.0,
        },
        VoiceMixSpan {
            audio_path: ws.join("audio/voices/god_l2.wav"),
            start_sec: 6.0,
        },
    ];
    let bgms = vec![BgmMixSpan {
        audio_path: ws.join(&cand.audio.path),
        start_sec: 0.0,
        end_sec: 13.0,
        source_in_ms: 0,
        source_out_ms: None,
        gain_db: -6.0,
        duck_db: -12.0,
        fade_in_ms: 250,
        fade_out_ms: 500,
        loop_audio: true,
        mute_windows,
    }];
    render_bgm_track_only_wav(13.0, 48_000, &voices, &bgms, &iso_wav).expect("iso bgm");
    let iso = read_wav_file(&iso_wav).unwrap().to_mono_f64();
    let a = 6 * 48_000;
    let b = 10 * 48_000;
    let god_max_abs = iso[a..b].iter().map(|x| x.abs()).fold(0.0_f64, f64::max);
    assert_eq!(god_max_abs, 0.0, "God shot BGM must be exact digital silence");

    // Verify FinalMaster blocks mock-provenance selected BGM candidate while DraftPreview allows it
    let mock_rel = "mock/bgm_mock_bed.wav";
    write_tone_wav(&ws.join(mock_rel), 48_000, 4.0, 330.0, 0.3, 2);
    let mock_fref = FileRef::from_file(&ws.join(mock_rel), mock_rel).unwrap();
    let mut mock_proj = project.clone();
    mock_proj.chapter.bgm_candidates[0].audio = mock_fref;
    let err = export_v4_chapter_with_mode(
        &ws,
        &mock_proj,
        &ws.join("exports").join("blocked_final.mp4"),
        ExportMode::FinalMaster,
        None,
    )
    .expect_err("FinalMaster must block mock BGM candidate");
    assert!(err.contains("목업"), "unexpected error: {err}");

    let ok_draft = export_v4_chapter_with_mode(
        &ws,
        &mock_proj,
        &ws.join("exports").join("allowed_draft.mp4"),
        ExportMode::DraftPreview,
        None,
    )
    .expect("DraftPreview must allow mock BGM candidate");
    assert!(ok_draft.has_mock_assets);

    let _ = fs::remove_dir_all(&ws);
    let _ = fs::remove_dir_all(&ext);
}

#[test]
fn v_bgm_multi_piece_shot_anchor_moves_when_shot_duration_changes() {
    let ws = scratch_dir("bgm_multipiece_ws");
    let ext = scratch_dir("bgm_multipiece_ext");
    let (mut project, mut history) = build_four_shot_project(&ws);

    // Give shot s1 a 96-frame real video take while planned s1.duration_frames starts at 72f,
    // so extending s1.duration_frames from 72 -> 96 shifts both dynamic spans and full MP4 export!
    let s1_long_rel = "media/takes/real_s1_96f.mp4";
    let s1_long_abs = ws.join(s1_long_rel);
    let spec = SynthVisualSpec::new(160, 90, 24, 96, 99, SynthTierStyle::Standard, "s1_96f");
    synthesize_shot_mp4(&s1_long_abs, &spec).expect("synth 96f s1 take");
    project.takes[0].video = FileRef::from_file(&s1_long_abs, s1_long_rel).unwrap();
    project.takes[0].frame_count = 96;

    // Import 4 distinct BGM candidates (A, B, C, D)
    let mut cands = Vec::new();
    for (i, freq) in [330.0_f64, 440.0, 550.0, 660.0].iter().enumerate() {
        let wav = ext.join(format!("song_{i}.wav"));
        write_tone_wav(&wav, 48_000, 8.0, *freq, 0.40, 2);
        let c = import_chapter_bgm_candidate(
            &ws,
            &mut project,
            &mut history,
            &wav,
            &format!("Song {}", (b'A' + i as u8) as char),
            2000 + i as u64,
            &format!("Multi-piece track #{i}"),
            "verse-chorus",
            8,
        )
        .expect("import bgm candidate");
        cands.push(c);
    }
    assert_eq!(project.chapter.bgm_candidates.len(), 4);

    // Apply a 3-piece BgmPlanFile marking A as Main Track:
    // - piece_a anchored to s1+0 .. s2+48 (source [500..5500ms])
    // - piece_b anchored to s2+0, end omitted (auto-computed from [1000..5000ms] = 4s = 96f), overlapping piece_a!
    // - piece_c anchored to s4+0 .. s4+72 (source [0..3000ms])
    let plan = BgmPlanFile::PlanObject {
        main_candidate_id: Some(cands[0].id.clone()),
        regions: vec![
            BgmPieceInput {
                id: "piece_a".to_string(),
                candidate_id: Some(cands[0].id.clone()),
                audio_path: None,
                start: ShotAnchor {
                    shot_id: "s1".to_string(),
                    offset_frames: 0,
                },
                end: Some(ShotAnchor {
                    shot_id: "s2".to_string(),
                    offset_frames: 48,
                }),
                source_in_ms: 500,
                source_out_ms: Some(5_500),
                fade_in_ms: 500,
                fade_out_ms: 1_000,
                gain_db: -6.0,
                duck_db: -12.0,
            },
            BgmPieceInput {
                id: "piece_b".to_string(),
                candidate_id: Some(cands[1].id.clone()),
                audio_path: None,
                start: ShotAnchor {
                    shot_id: "s2".to_string(),
                    offset_frames: 0,
                },
                end: None,
                source_in_ms: 1_000,
                source_out_ms: Some(5_000),
                fade_in_ms: 1_000,
                fade_out_ms: 1_000,
                gain_db: -6.0,
                duck_db: -12.0,
            },
            BgmPieceInput {
                id: "piece_c".to_string(),
                candidate_id: Some(cands[2].id.clone()),
                audio_path: None,
                start: ShotAnchor {
                    shot_id: "s4".to_string(),
                    offset_frames: 0,
                },
                end: Some(ShotAnchor {
                    shot_id: "s4".to_string(),
                    offset_frames: 72,
                }),
                source_in_ms: 0,
                source_out_ms: Some(3_000),
                fade_in_ms: 500,
                fade_out_ms: 500,
                gain_db: -6.0,
                duck_db: -12.0,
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

    let applied = apply_bgm_plan_to_project(&ws, &mut project, &mut history, &plan)
        .expect("apply 3-piece bgm plan");
    assert_eq!(applied, 3);
    assert_eq!(
        project.chapter.selected_bgm_candidate_id.as_deref(),
        Some(cands[0].id.as_str())
    );
    // All 4 candidates remain intact on project and on disk!
    assert_eq!(project.chapter.bgm_candidates.len(), 4);
    for c in &cands {
        assert!(ws.join(&c.audio.path).is_file());
    }
    assert_eq!(project.chapter.bgm_regions.len(), 3);
    assert_eq!(
        project.chapter.bgm_regions[1].candidate_id.as_deref(),
        Some(cands[1].id.as_str())
    );
    assert_eq!(project.chapter.bgm_regions[1].source_out_ms, Some(5_000));

    // Resolve spans BEFORE changing s1.duration_frames (s1 = 72f -> s2 starts at 72f = 3.0s)
    let spans_before: Vec<(String, u32, u32)> = project
        .computed_shot_spans()
        .into_iter()
        .map(|s| (s.shot_id, s.start_frame, s.end_frame))
        .collect();
    let mute_before = compute_god_bgm_mute_windows(&project, &spans_before, 24);
    let mix_before =
        resolve_bgm_regions_to_mix_spans(&ws, &project, &spans_before, 24, &mute_before)
            .expect("resolve before");
    assert_eq!(mix_before.len(), 3);
    let piece_b_start_before_f = project
        .resolve_bgm_region_frames(&project.chapter.bgm_regions[1])
        .unwrap()
        .0;
    assert_eq!(piece_b_start_before_f, 72);
    assert!((mix_before[1].start_sec - 3.0).abs() < 1e-6);

    // Mutate s1.duration_frames from 72 -> 96 (+24 frames = +1.0s)
    let delta_frames = 24u32;
    project.shot_mut("s1").unwrap().duration_frames = 72 + delta_frames;

    // Verify s2-anchored piece B shifts by exact +24 frames!
    let piece_b_start_after_f = project
        .resolve_bgm_region_frames(&project.chapter.bgm_regions[1])
        .unwrap()
        .0;
    assert_eq!(
        piece_b_start_after_f,
        piece_b_start_before_f + delta_frames,
        "shot2-anchored piece B must move by exact +delta_frames"
    );

    let spans_after: Vec<(String, u32, u32)> = project
        .computed_shot_spans()
        .into_iter()
        .map(|s| (s.shot_id, s.start_frame, s.end_frame))
        .collect();
    let mute_after = compute_god_bgm_mute_windows(&project, &spans_after, 24);
    assert_eq!(mute_after.len(), 1);
    assert_eq!(mute_after[0].start_ms, 7_000);
    assert_eq!(mute_after[0].end_ms, 11_000);

    let mix_after =
        resolve_bgm_regions_to_mix_spans(&ws, &project, &spans_after, 24, &mute_after)
            .expect("resolve after");
    assert!((mix_after[1].start_sec - 4.0).abs() < 1e-6);
    assert!((mix_after[2].start_sec - 11.0).abs() < 1e-6);
    assert_eq!(mix_after[0].source_out_ms, Some(5_500));
    assert_eq!(mix_after[1].source_out_ms, Some(5_000));

    // Verify isolated BGM track during shifted God-speech shot (7.0..11.0s) is exact 0.0 silence
    let iso_wav = ws.join("work").join("multi_iso_bgm.wav");
    fs::create_dir_all(iso_wav.parent().unwrap()).unwrap();
    let voices = vec![
        VoiceMixSpan {
            audio_path: ws.join("audio/voices/narrator_l1.wav"),
            start_sec: 4.0,
        },
        VoiceMixSpan {
            audio_path: ws.join("audio/voices/god_l2.wav"),
            start_sec: 7.0,
        },
    ];
    render_bgm_track_only_wav(14.0, 48_000, &voices, &mix_after, &iso_wav)
        .expect("render multi-piece isolated bgm");
    let iso_mono = read_wav_file(&iso_wav).unwrap().to_mono_f64();
    let god_max_abs = iso_mono[(7 * 48_000)..(11 * 48_000)]
        .iter()
        .map(|x| x.abs())
        .fold(0.0_f64, f64::max);
    assert_eq!(
        god_max_abs, 0.0,
        "God-speech shot must remain exact 0.0 silence in multi-piece export"
    );

    // Full FinalMaster export runs deterministically twice with 3 BGM pieces (not 3+1 fallback!)
    let mp4_1 = ws.join("exports").join("multi_final_1.mp4");
    let rep_1 = export_v4_chapter_with_mode(&ws, &project, &mp4_1, ExportMode::FinalMaster, None)
        .expect("multi-piece FinalMaster export #1");
    assert!(rep_1.verified_ok);
    assert_eq!(rep_1.total_frames, 336);
    assert_eq!(rep_1.probed_frames, 336);
    assert_eq!(rep_1.bgm_count, 3);
    let sha_1 = sha256_file(&rep_1.master_wav).unwrap();

    let mp4_2 = ws.join("exports").join("multi_final_2.mp4");
    let rep_2 = export_v4_chapter_with_mode(&ws, &project, &mp4_2, ExportMode::FinalMaster, None)
        .expect("multi-piece FinalMaster export #2");
    let sha_2 = sha256_file(&rep_2.master_wav).unwrap();
    assert_eq!(sha_1, sha_2, "multi-piece chapter export must be deterministic");

    // Verify CLI `import-bgm-plan --root <dir> --plan <bgm_pieces.json>` (both array & object)
    save_v4_workspace_pair(&ws, &project, &history).expect("save workspace for CLI test");
    let plan_json_path = ext.join("bgm_pieces_array.json");
    let arr_plan = BgmPlanFile::RegionsArray(vec![BgmPieceInput {
        id: "cli_piece_1".to_string(),
        candidate_id: Some(cands[3].id.clone()),
        audio_path: None,
        start: ShotAnchor {
            shot_id: "s1".to_string(),
            offset_frames: 0,
        },
        end: None,
        source_in_ms: 0,
        source_out_ms: Some(4_000),
        fade_in_ms: 1_000,
        fade_out_ms: 1_000,
        gain_db: -4.0,
        duck_db: -12.0,
    }]);
    fs::write(
        &plan_json_path,
        serde_json::to_string_pretty(&arr_plan).unwrap(),
    )
    .unwrap();

    let cli_out = dispatch(
        "import-bgm-plan",
        &serde_json::json!({ "plan": plan_json_path.to_string_lossy() }),
        &DispatchOptions {
            json: true,
            dry_run: false,
            root: Some(ws.clone()),
        },
    );
    assert!(cli_out.ok, "CLI import-bgm-plan failed: {}", cli_out.human_text);
    assert_eq!(cli_out.data["region_count"], 1);
    assert_eq!(cli_out.data["bgm_regions"][0]["id"], "cli_piece_1");
    assert_eq!(
        cli_out.data["bgm_regions"][0]["candidate_id"],
        cands[3].id
    );
    assert_eq!(cli_out.data["bgm_regions"][0]["source_out_ms"], 4_000);

    let _ = fs::remove_dir_all(&ws);
    let _ = fs::remove_dir_all(&ext);
}
