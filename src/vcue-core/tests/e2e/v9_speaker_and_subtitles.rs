//! V9a + V9b integration tests:
//! - V9a: Line's own `reading`/`adapted` speaker wins over `shot.speaker` in both `v4_import`
//!   and `import_director`, with empty-speaker and bare `text_slice` fallbacks.
//! - V9b: `subtitle_only` lines (`reading` + `adapted`) are preserved at `at_frame`, produce
//!   zero TTS jobs / zero missing-audio warnings / zero stale counts / zero BGM mute or voice
//!   windows, pass `ExportMode::FinalMaster`, emit sibling deterministic UTF-8 `.srt`, and
//!   support standalone `vcue export-subtitles --root <dir> --out <file.srt>`.

use serde_json::json;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use vcue_audio::wav::{write_wav_file, WavAudio, WavFormat};
use vcue_core::{
    build_chapter_srt_string, compute_chapter_waveform_summary, compute_god_bgm_mute_windows,
    dispatch, effective_chapter_script, export_v4_chapter_with_options, export_v4_subtitles_srt,
    import_director_episode, import_director_to_v4, load_v4_workspace, run_chapter_prefilter,
    run_stage, save_v4_workspace_pair, DispatchOptions, ExportMode, StageRunRequest,
};
use vcue_job::{
    plan_production_phase, ModelBackendKind, ModelCatalog, ModelStage, ProductionPhase,
};
use vcue_model::{
    load_json, sha256_bytes, FileRef, Line, ProjectV4, QualityTier, Take, TakeOrigin, Timeline,
};
use vcue_splice::{synthesize_shot_mp4, SynthTierStyle, SynthVisualSpec};

static NEXT_ID: AtomicU64 = AtomicU64::new(1);

fn temp_dir(tag: &str) -> PathBuf {
    let n = NEXT_ID.fetch_add(1, Ordering::Relaxed);
    let d = crate::base_temp_dir().join(format!("vcue_v9_{tag}_{}_{n}", std::process::id()));
    let _ = fs::remove_dir_all(&d);
    fs::create_dir_all(&d).expect("mkdir temp_dir");
    d
}

fn write_real_voice_wav(path: &Path, dur_sec: f32) -> FileRef {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).expect("mkdir wav parent");
    }
    let sr = 48_000u32;
    let total = (sr as f32 * dur_sec).round() as usize;
    let mut samples = vec![0.0_f32; total];
    let lead = (sr as f32 * 0.15) as usize;
    let tail = (sr as f32 * 0.15) as usize;
    let end = total.saturating_sub(tail);
    for (i, slot) in samples.iter_mut().enumerate() {
        if i >= lead && i < end {
            let t = i as f32 / sr as f32;
            *slot = 0.25 * (std::f32::consts::TAU * 140.0 * t).sin();
        }
    }
    write_wav_file(
        path,
        &WavAudio {
            sample_rate: sr,
            channels: 1,
            samples,
        },
        WavFormat::Pcm16,
    )
    .expect("write real voice wav");
    let fname = path.file_name().unwrap().to_string_lossy();
    FileRef::from_file(path, format!("audio/voices/{fname}")).expect("hash voice wav")
}

fn write_json(path: &Path, val: &serde_json::Value) {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).expect("mkdir json parent");
    }
    fs::write(path, serde_json::to_string_pretty(val).unwrap()).expect("write json");
}

#[test]
fn v9a_line_speaker_wins_over_shot_speaker_in_v4_and_director_importers() {
    let dir = temp_dir("v9a_speakers");
    let ep_dir = dir.join("episodes/ep_v9a");
    fs::create_dir_all(ep_dir.join("blocking")).unwrap();

    let story = json!({
        "id": "ep_v9a",
        "book": "GEN",
        "chapter": 9,
        "title_ko": "V9a 화자 테스트",
        "era_ko": "시대1",
        "canon": { "ko": "KRV", "en": "WEB" },
        "acts": [
            { "id": "act4", "label_ko": "4막", "scenes": ["sc4"] },
            { "id": "act5", "label_ko": "5막", "scenes": ["sc5"] }
        ],
        "reading": [
            { "id": "r_nar_a4", "verse": "9:23", "speaker": "narrator", "say": "voice", "shot": "gen09.a4.02b", "text": "셈과 야벳이 겉옷을 취하여" },
            { "id": "r_noah_a5", "verse": "9:26", "speaker": "chr_era1_noah", "say": "voice", "shot": "gen09.a5.07b", "text": "셈의 하나님 여호와를 찬송하리로다" },
            { "id": "r_empty_spk", "verse": "9:27", "speaker": "   ", "say": "voice", "shot": "gen09.a5.fallback", "text": "화자가 비어 있으면 샷 화자 사용" }
        ],
        "adapted": [
            { "id": "a_japh_a4", "shot": "gen09.a4.02b", "speaker": "chr_era1_japheth", "text": "형님, 뒤돌아 들어갑시다." }
        ]
    });
    write_json(&ep_dir.join("story.json"), &story);
    write_json(
        &ep_dir.join("scenes/sc4.json"),
        &json!({ "id": "sc4", "shots": ["gen09.a4.02b"] }),
    );
    write_json(
        &ep_dir.join("scenes/sc5.json"),
        &json!({ "id": "sc5", "shots": ["gen09.a5.07b", "gen09.a5.fallback", "gen09.a5.bare_null"] }),
    );

    // a4.02b pattern: shot.speaker = chr_era1_japheth, line 1 adapted japheth, line 2 reading narrator
    write_json(
        &ep_dir.join("shots/gen09.a4.02b.json"),
        &json!({
            "id": "gen09.a4.02b",
            "scene": "sc4",
            "frames": 96,
            "speaker": "chr_era1_japheth",
            "lines": [
                { "adapted": "a_japh_a4", "at_frame": 6 },
                { "reading": "r_nar_a4", "at_frame": 48 }
            ]
        }),
    );
    // a5.07b pattern: shot.speaker = null, reading item speaker = chr_era1_noah
    write_json(
        &ep_dir.join("shots/gen09.a5.07b.json"),
        &json!({
            "id": "gen09.a5.07b",
            "scene": "sc5",
            "frames": 72,
            "speaker": null,
            "lines": [
                { "reading": "r_noah_a5", "at_frame": 12 }
            ]
        }),
    );
    // Empty item speaker + bare text_slice with shot.speaker = chr_era1_shem
    write_json(
        &ep_dir.join("shots/gen09.a5.fallback.json"),
        &json!({
            "id": "gen09.a5.fallback",
            "scene": "sc5",
            "frames": 72,
            "speaker": " chr_era1_shem ",
            "lines": [
                { "reading": "r_empty_spk", "at_frame": 0 },
                { "text_slice": "순수 텍스트 슬라이스 대사", "at_frame": 36 }
            ]
        }),
    );
    // Bare text_slice with shot.speaker = null -> falls back to narrator
    write_json(
        &ep_dir.join("shots/gen09.a5.bare_null.json"),
        &json!({
            "id": "gen09.a5.bare_null",
            "scene": "sc5",
            "frames": 48,
            "speaker": null,
            "lines": [
                { "text_slice": "무화자 텍스트 슬라이스", "at_frame": 4 }
            ]
        }),
    );

    // 1. Verify v4_import
    let out_v4 = dir.join("out_v4");
    import_director_to_v4(&dir, "ep_v9a", &out_v4).expect("import_director_to_v4");
    let proj = ProjectV4::load(out_v4.join("vcue_project.json")).expect("load v4 project");

    let s_a4 = proj.shot("gen09.a4.02b").unwrap();
    assert_eq!(s_a4.lines.len(), 2);
    let l_a4_1 = proj.line(&s_a4.lines[0].line_id).unwrap();
    let l_a4_2 = proj.line(&s_a4.lines[1].line_id).unwrap();
    assert_eq!(l_a4_1.speaker, "야벳");
    assert_eq!(l_a4_1.voice_id, "voice_japheth");
    assert_eq!(l_a4_2.speaker, "내레이터");
    assert_eq!(l_a4_2.voice_id, "voice_narrator");

    let s_a5 = proj.shot("gen09.a5.07b").unwrap();
    assert_eq!(s_a5.lines.len(), 1);
    let l_a5 = proj.line(&s_a5.lines[0].line_id).unwrap();
    assert_eq!(l_a5.speaker, "노아");
    assert_eq!(l_a5.voice_id, "voice_noah");

    let s_fb = proj.shot("gen09.a5.fallback").unwrap();
    assert_eq!(s_fb.lines.len(), 2);
    let l_fb_1 = proj.line(&s_fb.lines[0].line_id).unwrap();
    let l_fb_2 = proj.line(&s_fb.lines[1].line_id).unwrap();
    assert_eq!(l_fb_1.speaker, "셈");
    assert_eq!(l_fb_1.voice_id, "voice_shem");
    assert_eq!(l_fb_2.speaker, "셈");
    assert_eq!(l_fb_2.voice_id, "voice_shem");

    let s_null = proj.shot("gen09.a5.bare_null").unwrap();
    let l_null = proj.line(&s_null.lines[0].line_id).unwrap();
    assert_eq!(l_null.speaker, "내레이터");
    assert_eq!(l_null.voice_id, "voice_narrator");

    // 2. Verify import_director (legacy canon timeline importer)
    let out_dir_legacy = dir.join("out_legacy");
    import_director_episode(&dir, "ep_v9a", &out_dir_legacy).expect("import_director_episode");
    let tl: Timeline = load_json(out_dir_legacy.join("vcue_timeline.json")).expect("load tl");
    let speakers: Vec<&str> = tl.audio_cues.iter().map(|c| c.speaker.as_str()).collect();
    assert_eq!(
        speakers,
        vec![
            "chr_era1_japheth",
            "narrator",
            "chr_era1_noah",
            "chr_era1_shem",
            "chr_era1_shem",
            "narrator",
        ]
    );

    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn v9b_subtitle_only_zero_voice_jobs_final_master_and_srt_export() {
    let dir = temp_dir("v9b_subtitles");
    let ep_dir = dir.join("episodes/ep_v9b");
    fs::create_dir_all(ep_dir.join("blocking")).unwrap();

    let story = json!({
        "id": "ep_v9b",
        "book": "GEN",
        "chapter": 9,
        "title_ko": "V9b 자막 전용 테스트",
        "era_ko": "시대1",
        "canon": { "ko": "KRV", "en": "WEB" },
        "acts": [
            { "id": "act1", "label_ko": "1막", "scenes": ["sc1"] },
            { "id": "act5", "label_ko": "5막", "scenes": ["sc2"] }
        ],
        "reading": [
            {
                "id": "r_voiced",
                "verse": "9:1",
                "speaker": "narrator",
                "say": "voice",
                "shot": "s1",
                "text": "하나님이 노아와 그 아들들에게 복을 주시며",
                "tts_text": "하나님이 노아와, 그 아들들에게 복을 주시며"
            },
            {
                "id": "r_sub_only",
                "verse": "9:8",
                "speaker": "god",
                "say": "subtitle_only",
                "shot": "s1",
                "text": "성경 본문 자막 전용 구절(하나님 화자 표기)"
            }
        ],
        "adapted": [
            {
                "id": "a_closing_q",
                "shot": "s2",
                "speaker": "narrator",
                "text": "당신은 오늘 어떤 언약을 기억하고 있습니까?"
            }
        ]
    });
    write_json(&ep_dir.join("story.json"), &story);
    write_json(&ep_dir.join("scenes/sc1.json"), &json!({ "id": "sc1", "shots": ["s1"] }));
    write_json(&ep_dir.join("scenes/sc2.json"), &json!({ "id": "sc2", "shots": ["s2"] }));
    write_json(
        &ep_dir.join("shots/s1.json"),
        &json!({
            "id": "s1",
            "scene": "sc1",
            "frames": 72,
            "lines": [
                { "reading": "r_voiced", "at_frame": 6 },
                { "reading": "r_sub_only", "track": "subtitle_only", "at_frame": 36 }
            ]
        }),
    );
    write_json(
        &ep_dir.join("shots/s2.json"),
        &json!({
            "id": "s2",
            "scene": "sc2",
            "frames": 96,
            "lines": [
                { "adapted": "a_closing_q", "track": "subtitle_only", "at_frame": 48 }
            ]
        }),
    );

    // 1. Legacy import_director_episode keeps subtitle_only cues with wav_path: None
    let out_legacy = dir.join("out_legacy");
    import_director_episode(&dir, "ep_v9b", &out_legacy).expect("import_director_episode");
    let tl: Timeline = load_json(out_legacy.join("vcue_timeline.json")).expect("load tl");
    assert_eq!(tl.audio_cues.len(), 3);
    assert!(tl.audio_cues[0].wav_path.is_some());
    assert!(tl.audio_cues[1].wav_path.is_none());
    assert!(tl.audio_cues[2].wav_path.is_none());

    // 2. import_director_to_v4 preserves all 3 lines at exact at_frame offsets
    let out_v4 = dir.join("out_v4");
    import_director_to_v4(&dir, "ep_v9b", &out_v4).expect("import_director_to_v4");
    let (proj, _) = load_v4_workspace(&out_v4).expect("load v4 workspace");
    assert_eq!(proj.lines.len(), 3);

    let l0 = &proj.lines[0];
    let l1 = &proj.lines[1];
    let l2 = &proj.lines[2];
    assert!(!l0.subtitle_only && l0.needs_voice_audio());
    assert_eq!(l0.voice_id, "voice_narrator");
    assert!(l0.tts_text.is_some());

    assert!(l1.subtitle_only && !l1.needs_voice_audio());
    assert_eq!(l1.voice_id, "");
    assert!(l1.audio.is_none() && l1.tts_text.is_none());
    assert!(!l1.is_audio_stale_for_text() && !l1.is_audio_text_indeterminate());

    assert!(l2.subtitle_only && !l2.needs_voice_audio());
    assert_eq!(l2.voice_id, "");
    assert!(l2.audio.is_none() && l2.tts_text.is_none());
    assert_eq!(l2.text, "당신은 오늘 어떤 언약을 기억하고 있습니까?");

    // Verify offsets preserved
    assert_eq!(proj.shot("s1").unwrap().lines[0].offset_frames, 6);
    assert_eq!(proj.shot("s1").unwrap().lines[1].offset_frames, 36);
    assert_eq!(proj.shot("s2").unwrap().lines[0].offset_frames, 48);

    // Verify script panel entries mark both reading + adapted subtitle_only as say == "subtitle_only"
    assert_eq!(proj.chapter.script.len(), 3);
    assert_eq!(proj.chapter.script[0].say, "voice");
    assert_eq!(proj.chapter.script[1].say, "subtitle_only");
    assert_eq!(proj.chapter.script[2].say, "subtitle_only");
    assert!(proj.chapter.script[2].adapted);

    // Verify effective_chapter_script fallback preserves subtitle_only say tag
    let mut fallback = proj.clone();
    fallback.chapter.script.clear();
    let eff = effective_chapter_script(&fallback);
    assert_eq!(eff[0].say, "voice");
    assert_eq!(eff[1].say, "subtitle_only");
    assert_eq!(eff[2].say, "subtitle_only");

    // 3. Zero TTS jobs planned for subtitle_only across Draft / Standard / Highlight
    let catalog = ModelCatalog::default_pre_gpu();
    for phase in [
        ProductionPhase::DraftPass,
        ProductionPhase::StandardFillPass,
        ProductionPhase::HighlightHeroPass,
    ] {
        let plan = plan_production_phase(&proj, &catalog, phase);
        let tts_ids: Vec<&str> = plan
            .jobs
            .iter()
            .filter(|j| j.stage == ModelStage::TtsVoice)
            .filter_map(|j| j.line_id.as_deref())
            .collect();
        assert!(
            !tts_ids.contains(&l1.id.as_str()) && !tts_ids.contains(&l2.id.as_str()),
            "phase {phase:?} must never plan TTS for subtitle_only lines: {tts_ids:?}"
        );
        if phase != ProductionPhase::HighlightHeroPass {
            assert_eq!(tts_ids, vec![l0.id.as_str()]);
        }
    }

    // 4. ComfyUI & LocalFileDrop TTS stages emit 0 tickets / 0 warnings for subtitle_only
    let drop_rep = run_stage(
        &out_v4,
        &StageRunRequest {
            stage: ModelStage::TtsVoice,
            tier_override: Some(QualityTier::Standard),
            shot_id: None,
            backend_override: Some(ModelBackendKind::LocalFileDrop),
            max_items: None,
        },
    )
    .expect("run_stage LocalFileDrop");
    assert_eq!(drop_rep.skipped_count, 1, "only the 1 voiced line should be missing drop");
    assert_eq!(drop_rep.warnings.len(), 1);
    assert!(drop_rep.warnings[0].contains(&l0.id));

    let comfy_rep = run_stage(
        &out_v4,
        &StageRunRequest {
            stage: ModelStage::TtsVoice,
            tier_override: Some(QualityTier::Standard),
            shot_id: None,
            backend_override: Some(ModelBackendKind::ComfyUiWorkflow),
            max_items: None,
        },
    )
    .expect("run_stage ComfyUiWorkflow");
    assert_eq!(comfy_rep.executed_count, 1);
    assert_eq!(comfy_rep.tickets_emitted.len(), 1);
    assert_eq!(comfy_rep.items[0].target_id, l0.id);

    // 5. Prefilter missing_audio_lines NEVER contains subtitle_only lines
    let pf_before = run_chapter_prefilter(&out_v4, None).expect("prefilter before");
    assert_eq!(pf_before.missing_audio_lines, vec![l0.id.clone()]);

    // 6. God BGM mute windows and waveform voice_windows skip subtitle_only lines
    let mute_wins = compute_god_bgm_mute_windows(
        &proj,
        &[
            ("s1".to_string(), 0, 72),
            ("s2".to_string(), 72, 168),
        ],
        24,
    );
    assert!(
        mute_wins.is_empty(),
        "subtitle_only God line must not trigger BGM mute windows"
    );
    let wf = compute_chapter_waveform_summary(&out_v4, &proj, 128);
    assert_eq!(wf.voice_windows.len(), 1, "only voiced line contributes to voice_windows");

    // 7. MockSynthetic TtsVoice stage ONLY synthesizes the 1 voiced line
    let mock_dir = dir.join("out_v4_mock_tts");
    import_director_to_v4(&dir, "ep_v9b", &mock_dir).expect("import mock_dir");
    let tts_rep = run_stage(
        &mock_dir,
        &StageRunRequest {
            stage: ModelStage::TtsVoice,
            tier_override: Some(QualityTier::Standard),
            shot_id: None,
            backend_override: Some(ModelBackendKind::MockSynthetic),
            max_items: None,
        },
    )
    .expect("run_stage MockSynthetic");
    assert_eq!(tts_rep.executed_count, 1);
    assert_eq!(tts_rep.items[0].target_id, l0.id);
    let (mock_proj, _) = load_v4_workspace(&mock_dir).expect("reload mock_proj");
    assert!(mock_proj.lines[0].audio.is_some());
    assert!(mock_proj.lines[1].audio.is_none());
    assert!(mock_proj.lines[2].audio.is_none());

    // 8. Attach real (non-mock) voice WAV for l0 + real (non-mock) takes for s1 & s2
    //    and verify stale_line_count == 0, FinalMaster export succeeds, and sibling .srt matches!
    let (mut final_proj, hist) = load_v4_workspace(&out_v4).expect("reload out_v4");
    let real_wav = write_real_voice_wav(&out_v4.join("audio/voices/line_s1_01.wav"), 1.0);
    final_proj.lines[0].audio = Some(real_wav);
    final_proj.lines[0].audio_text_sha256 =
        Some(sha256_bytes(final_proj.lines[0].text.as_bytes()));

    let v1_abs = out_v4.join("media/takes/s1_t1.mp4");
    let v2_abs = out_v4.join("media/takes/s2_t1.mp4");
    fs::create_dir_all(out_v4.join("media/takes")).unwrap();
    synthesize_shot_mp4(
        &v1_abs,
        &SynthVisualSpec::new(320, 180, 24, 72, 101, SynthTierStyle::Standard, "s1"),
    )
    .expect("mp4 s1");
    synthesize_shot_mp4(
        &v2_abs,
        &SynthVisualSpec::new(320, 180, 24, 96, 202, SynthTierStyle::Standard, "s2"),
    )
    .expect("mp4 s2");
    let t1 = Take {
        id: "take_s1_01".to_string(),
        shot_id: "s1".to_string(),
        origin: TakeOrigin::Imported,
        video: FileRef::from_file(&v1_abs, "media/takes/s1_t1.mp4").unwrap(),
        in_frame: 0,
        frame_count: 72,
        parent_take_id: None,
        repair_id: None,
        recipe: None,
        quality_tier: Some(QualityTier::Standard),
        first_frame_sha256: Some("none".to_string()),
    };
    let t2 = Take {
        id: "take_s2_01".to_string(),
        shot_id: "s2".to_string(),
        origin: TakeOrigin::Imported,
        video: FileRef::from_file(&v2_abs, "media/takes/s2_t1.mp4").unwrap(),
        in_frame: 0,
        frame_count: 96,
        parent_take_id: None,
        repair_id: None,
        recipe: None,
        quality_tier: Some(QualityTier::Standard),
        first_frame_sha256: Some("none".to_string()),
    };
    final_proj.append_take(t1).unwrap();
    final_proj.append_take(t2).unwrap();
    for (sid, tid) in [("s1", "take_s1_01"), ("s2", "take_s2_01")] {
        let s = final_proj.shot_mut(sid).unwrap();
        s.no_first_frame = true;
        s.selected_take_id = Some(tid.to_string());
        s.approved_take_id = Some(tid.to_string());
    }
    save_v4_workspace_pair(&out_v4, &final_proj, &hist).expect("save ready workspace");

    let impact = final_proj.compute_change_impact_on_disk(&out_v4);
    assert_eq!(impact.stale_line_count, 0, "subtitle_only must not count as stale");
    assert_eq!(impact.stale_shot_count, 0);

    let pf_after = run_chapter_prefilter(&out_v4, None).expect("prefilter after");
    assert!(pf_after.missing_audio_lines.is_empty());

    let out_mp4 = out_v4.join("exports/v9_final.mp4");
    let exp_rep = export_v4_chapter_with_options(
        &out_v4,
        &final_proj,
        &out_mp4,
        ExportMode::FinalMaster,
        false,
        None,
    )
    .expect("FinalMaster export must succeed with subtitle_only lines");
    assert!(exp_rep.verified_ok);
    assert_eq!(exp_rep.voice_count, 1);
    assert!(exp_rep.missing_voice_lines.is_empty());

    let expected_srt = out_mp4.with_extension("srt");
    assert_eq!(exp_rep.output_srt.as_deref(), Some(expected_srt.as_path()));
    let srt_text = fs::read_to_string(&expected_srt).expect("read sibling .srt");

    // Verify exact timestamps & letter-by-letter text for all 3 cues:
    // Cue 1: s1 at_frame 6 (250ms) + 24f wav = 30f (1250ms)
    // Cue 2: s1 at_frame 36 (1500ms) .. shot_end 72f (3000ms)
    // Cue 3: s2 start 72f + at_frame 48 = 120f (5000ms) .. shot_end 168f (7000ms)
    let expected_full = concat!(
        "1\n00:00:00,250 --> 00:00:01,250\n하나님이 노아와 그 아들들에게 복을 주시며\n\n",
        "2\n00:00:01,500 --> 00:00:03,000\n성경 본문 자막 전용 구절(하나님 화자 표기)\n\n",
        "3\n00:00:05,000 --> 00:00:07,000\n당신은 오늘 어떤 언약을 기억하고 있습니까?\n\n"
    );
    assert_eq!(srt_text, expected_full);

    // 9. Direct build_chapter_srt_string + export_v4_subtitles_srt + CLI `export-subtitles`
    let direct = build_chapter_srt_string(
        &out_v4,
        &final_proj,
        &[("s1".to_string(), 0, 72), ("s2".to_string(), 72, 96)],
    );
    assert_eq!(direct, expected_full);

    let standalone_srt = out_v4.join("exports/standalone.srt");
    let cue_count =
        export_v4_subtitles_srt(&out_v4, &final_proj, &standalone_srt).expect("standalone srt");
    assert_eq!(cue_count, 3);
    assert_eq!(fs::read_to_string(&standalone_srt).unwrap(), expected_full);

    let cli_srt = out_v4.join("exports/cli_subtitles.srt");
    let cli_out = dispatch(
        "export-subtitles",
        &json!({ "out": cli_srt.display().to_string() }),
        &DispatchOptions {
            json: true,
            dry_run: false,
            root: Some(out_v4.clone()),
        },
    );
    assert!(cli_out.ok, "CLI export-subtitles failed: {}", cli_out.human_text);
    assert_eq!(cli_out.data["cue_count"], 3);
    assert_eq!(fs::read_to_string(&cli_srt).unwrap(), expected_full);

    // 10. Backward compatibility: Line JSON without `subtitle_only` deserializes cleanly
    let legacy_line_json = json!({
        "id": "legacy_1",
        "speaker": "노아",
        "text": "기존 JSON 호환",
        "tts_text": null,
        "voice_id": "voice_noah",
        "audio": null
    });
    let parsed: Line = serde_json::from_value(legacy_line_json).expect("deserialize legacy Line");
    assert!(!parsed.subtitle_only);
    let reserialized = serde_json::to_string(&parsed).expect("serialize Line");
    assert!(
        !reserialized.contains("subtitle_only"),
        "subtitle_only=false must be omitted when serializing"
    );

    let _ = fs::remove_dir_all(&dir);
}
