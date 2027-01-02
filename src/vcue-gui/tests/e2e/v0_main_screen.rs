//! V0 Unified Main Screen (`0. Watch / 보기`) comprehensive end-to-end verification:
//! - Default startup on `WorkbenchTab::Main` with 0 clicks (shot 0 visual + Verse 1 + waveform)
//! - 4-tier visual fallback including V5b blocking layout PNG (`viewport_png`)
//! - Whole-chapter Bible script (`reading[]` + `adapted[]` + `acts[]`) + click Verse 23 jump
//! - Lightweight waveform (`<= 960` buckets, `< 4 KiB`, `< 100 ms`, exact `0.0` in God windows)
//! - 483.7s (11,609 frames @ 24fps) Audio + Video + Script sync (`<= 2 frames` drift at 0/100/250/400/483s)
//! - Writing a remark from V0 -> immediately readable via `vcue remarks --json` with exact frame/shot/BGM pos
//! - Offscreen EN & KO PNG renders strictly `<= 100 MiB` RSS.

use serde_json::json;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::RwLockWriteGuard;
use std::time::Instant;
use vcue_audio::wav::{write_wav_file, WavAudio, WavFormat};
use vcue_core::{
    compute_chapter_waveform_summary, dispatch, effective_chapter_script, import_director_to_v4,
    list_remarks, save_v4_workspace_pair, DispatchOptions,
};
use vcue_gui::{render_frame_to_png, render_to_buffer, WorkbenchState, WorkbenchTab};
use vcue_gui_primitives::controls::{Action, Controls, TextInputTarget};
use vcue_model::{
    BgmCandidate, BgmRegion, BlockingPassOutputs, Chapter, FileRef, GuidanceMode, Line,
    ProjectHistoryV4, ProjectV4, QualityTier, ScriptEntry, Shot, ShotAnchor, ShotBlocking,
    ShotLineRef, SCHEMA_PROJECT_V4,
};
use vcue_splice::{synthesize_keyframe_png, SynthTierStyle};

static NEXT_ID: AtomicU64 = AtomicU64::new(1);
fn serial_guard() -> RwLockWriteGuard<'static, ()> {
    crate::common::env_guard()
}

fn temp_dir(tag: &str) -> PathBuf {
    let n = NEXT_ID.fetch_add(1, Ordering::Relaxed);
    let d = std::env::temp_dir().join(format!("vcue_v0_main_{tag}_{}_{n}", std::process::id()));
    let _ = fs::remove_dir_all(&d);
    fs::create_dir_all(&d).expect("mkdir temp_dir");
    d
}

fn write_tone_wav(path: &Path, freq_hz: f32, dur_sec: f32, amp: f32) -> FileRef {
    if let Some(p) = path.parent() {
        fs::create_dir_all(p).expect("mkdir wav parent");
    }
    let sr = 48_000u32;
    let total = (sr as f32 * dur_sec).round() as usize;
    let mut samples = Vec::with_capacity(total * 2);
    for i in 0..total {
        let t = (i as f32) / (sr as f32);
        let s = (std::f32::consts::TAU * freq_hz * t).sin() * amp;
        samples.push(s);
        samples.push(s);
    }
    write_wav_file(
        path,
        &WavAudio {
            sample_rate: sr,
            channels: 2,
            samples,
        },
        WavFormat::Pcm16,
    )
    .expect("write tone wav");
    let rel = path
        .file_name()
        .and_then(|s| s.to_str())
        .map(|n| format!("audio/{n}"))
        .unwrap_or_else(|| "audio/tone.wav".to_string());
    FileRef::from_file(path, rel).expect("hash wav")
}

fn verify_png(path: &Path, w: u32, h: u32) {
    let f = fs::File::open(path).expect("open png");
    let dec = png::Decoder::new(std::io::BufReader::new(f));
    let reader = dec.read_info().expect("read png info");
    assert_eq!(reader.info().width, w);
    assert_eq!(reader.info().height, h);
}

fn build_synthetic_v0_workspace(dir: &Path) {
    // 1. V5b blocking viewport PNG for shot 0
    let blk_png = dir.join("blocking/s0_viewport.png");
    synthesize_keyframe_png(&blk_png, 320, 180, 77, SynthTierStyle::Draft)
        .expect("synth blocking viewport png");
    let blk_ref =
        FileRef::from_file(&blk_png, "blocking/s0_viewport.png").expect("hash blocking png");

    // 2. Real BGM WAVs for two pieces (A & B)
    let bgm_a = write_tone_wav(&dir.join("audio/bgm_a.wav"), 220.0, 10.0, 0.55);
    let bgm_b = write_tone_wav(&dir.join("audio/bgm_b.wav"), 330.0, 10.0, 0.45);
    let voice_1 = write_tone_wav(&dir.join("audio/v1.wav"), 180.0, 1.5, 0.40);

    // 4 shots across 3 Acts:
    // s0 (Act 1, 72f = 3s, Narrator v.1, has V5b blocking PNG)
    // s1 (Act 1, 96f = 4s, God v.2, God silence window!)
    // s2 (Act 2, 72f = 3s, Noah adapted line)
    // s3 (Act 4, 96f = 4s, Shem & Japheth v.23)
    let mut blk_s0 = ShotBlocking::default();
    blk_s0.mode = GuidanceMode::Blender3D;
    blk_s0.passes = BlockingPassOutputs {
        viewport_png: Some(blk_ref),
        ..Default::default()
    };

    let proj = ProjectV4 {
        schema: SCHEMA_PROJECT_V4.to_string(),
        chapter: Chapter {
            schema: "vcue.chapter/v4".to_string(),
            id: "ch_v0_test".to_string(),
            title: "Genesis Chapter 9 V0 Test".to_string(),
            fps: 24,
            width: 1280,
            height: 720,
            shot_ids: vec![
                "gen09.a1.01".to_string(),
                "gen09.a1.02".to_string(),
                "gen09.a2.11".to_string(),
                "gen09.a4.03a".to_string(),
            ],
            bgm_candidates: vec![
                BgmCandidate {
                    id: "cand_a".to_string(),
                    label: "A Daegeum".to_string(),
                    audio: bgm_a.clone(),
                    seed: 101,
                    prompt: "calm flute".to_string(),
                    structure: "A-B".to_string(),
                    duration_sec: 10,
                    recipe: None,
                },
                BgmCandidate {
                    id: "cand_b".to_string(),
                    label: "B Haegeum".to_string(),
                    audio: bgm_b.clone(),
                    seed: 202,
                    prompt: "warm strings".to_string(),
                    structure: "A-B".to_string(),
                    duration_sec: 10,
                    recipe: None,
                },
            ],
            selected_bgm_candidate_id: Some("cand_a".to_string()),
            bgm_regions: vec![
                BgmRegion {
                    id: "reg_a".to_string(),
                    audio: bgm_a,
                    start: ShotAnchor {
                        shot_id: "gen09.a1.01".to_string(),
                        offset_frames: 0,
                    },
                    end: ShotAnchor {
                        shot_id: "gen09.a2.11".to_string(),
                        offset_frames: 72,
                    },
                    source_in_ms: 0,
                    source_out_ms: None,
                    candidate_id: Some("cand_a".to_string()),
                    gain_db: 0.0,
                    duck_db: -10.0,
                    fade_in_ms: 100,
                    fade_out_ms: 100,
                },
                BgmRegion {
                    id: "reg_b".to_string(),
                    audio: bgm_b,
                    start: ShotAnchor {
                        shot_id: "gen09.a4.03a".to_string(),
                        offset_frames: 0,
                    },
                    end: ShotAnchor {
                        shot_id: "gen09.a4.03a".to_string(),
                        offset_frames: 96,
                    },
                    source_in_ms: 500,
                    source_out_ms: None,
                    candidate_id: Some("cand_b".to_string()),
                    gain_db: 0.0,
                    duck_db: -10.0,
                    fade_in_ms: 100,
                    fade_out_ms: 100,
                },
            ],
            script: vec![
                ScriptEntry {
                    id: "9:1a".to_string(),
                    verse: Some("9:1".to_string()),
                    speaker: "narrator".to_string(),
                    say: "voice".to_string(),
                    shot_id: Some("gen09.a1.01".to_string()),
                    text: "하나님이 노아와 그 아들들에게 복을 주시며".to_string(),
                    part_label: None, act_label: Some("1막: 복과 명령".to_string()),
                    adapted: false,
                },
                ScriptEntry {
                    id: "9:1b".to_string(),
                    verse: Some("9:1".to_string()),
                    speaker: "god".to_string(),
                    say: "voice".to_string(),
                    shot_id: Some("gen09.a1.02".to_string()),
                    text: "생육하고 번성하여 땅에 충만하라".to_string(),
                    part_label: None, act_label: Some("1막: 복과 명령".to_string()),
                    adapted: false,
                },
                ScriptEntry {
                    id: "adapt_a2_11".to_string(),
                    verse: None,
                    speaker: "chr_era1_noah".to_string(),
                    say: "voice".to_string(),
                    shot_id: Some("gen09.a2.11".to_string()),
                    text: "셈아, 저 구름 사이의 무지개를 잊지 말아라.".to_string(),
                    part_label: None, act_label: Some("2막: 언약과 무지개".to_string()),
                    adapted: true,
                },
                ScriptEntry {
                    id: "9:23".to_string(),
                    verse: Some("9:23".to_string()),
                    speaker: "narrator".to_string(),
                    say: "voice".to_string(),
                    shot_id: Some("gen09.a4.03a".to_string()),
                    text: "셈과 야벳이 옷을 취하여 자기들의 어깨에 메고 뒷걸음쳐 들어가서".to_string(),
                    part_label: None, act_label: Some("4막: 뒷걸음".to_string()),
                    adapted: false,
                },
            ],
            bgm_mix: None,
            bgm_dips: Vec::new(),
        },
        lines: vec![
            Line {
                id: "l1".to_string(),
                speaker: "내레이터".to_string(),
                text: "하나님이 노아와 그 아들들에게 복을 주시며".to_string(),
                tts_text: None,
                voice_id: "voice_narrator".to_string(),
                audio: Some(voice_1),
                audio_text_sha256: None,
                subtitle_only: false,
            },
            Line {
                id: "l2".to_string(),
                speaker: "하나님".to_string(),
                text: "생육하고 번성하여 땅에 충만하라".to_string(),
                tts_text: None,
                voice_id: "voice_god".to_string(),
                audio: None,
                audio_text_sha256: None,
                subtitle_only: false,
            },
            Line {
                id: "l3".to_string(),
                speaker: "노아".to_string(),
                text: "셈아, 저 구름 사이의 무지개를 잊지 말아라.".to_string(),
                tts_text: None,
                voice_id: "voice_noah".to_string(),
                audio: None,
                audio_text_sha256: None,
                subtitle_only: false,
            },
            Line {
                id: "l4".to_string(),
                speaker: "내레이터".to_string(),
                text: "셈과 야벳이 옷을 취하여 자기들의 어깨에 메고 뒷걸음쳐 들어가서".to_string(),
                tts_text: None,
                voice_id: "voice_narrator".to_string(),
                audio: None,
                audio_text_sha256: None,
                subtitle_only: false,
            },
        ],
        shots: vec![
            Shot {
                id: "gen09.a1.01".to_string(),
                title: "Altar Dawn".to_string(),
                direction: "Wide shot of valley stone altar at dawn".to_string(),
                duration_frames: 72,
                lines: vec![ShotLineRef {
                    line_id: "l1".to_string(),
                    offset_frames: 6,
                }],
                sheet_ids: Vec::new(),
                selected_take_id: None,
                approved_take_id: None,
                quality_tier: QualityTier::Standard,
                blocking: Some(blk_s0),
                first_frames: Vec::new(),
                selected_first_frame_id: None,
                approved_first_frame_id: None,
                no_first_frame: false,
                part_label: None, act_label: Some("1막: 복과 명령".to_string()),
            },
            Shot {
                id: "gen09.a1.02".to_string(),
                title: "God Speaks".to_string(),
                direction: "Skyward gaze during God's blessing".to_string(),
                duration_frames: 96,
                lines: vec![ShotLineRef {
                    line_id: "l2".to_string(),
                    offset_frames: 0,
                }],
                sheet_ids: Vec::new(),
                selected_take_id: None,
                approved_take_id: None,
                quality_tier: QualityTier::Highlight,
                blocking: None,
                first_frames: Vec::new(),
                selected_first_frame_id: None,
                approved_first_frame_id: None,
                no_first_frame: false,
                part_label: None, act_label: Some("1막: 복과 명령".to_string()),
            },
            Shot {
                id: "gen09.a2.11".to_string(),
                title: "Noah Speaks to Shem".to_string(),
                direction: "Noah points toward the rainbow arch".to_string(),
                duration_frames: 72,
                lines: vec![ShotLineRef {
                    line_id: "l3".to_string(),
                    offset_frames: 4,
                }],
                sheet_ids: Vec::new(),
                selected_take_id: None,
                approved_take_id: None,
                quality_tier: QualityTier::Standard,
                blocking: None,
                first_frames: Vec::new(),
                selected_first_frame_id: None,
                approved_first_frame_id: None,
                no_first_frame: false,
                part_label: None, act_label: Some("2막: 언약과 무지개".to_string()),
            },
            Shot {
                id: "gen09.a4.03a".to_string(),
                title: "Walking Backward".to_string(),
                direction: "Shem and Japheth walk backward holding hemp cloak".to_string(),
                duration_frames: 96,
                lines: vec![ShotLineRef {
                    line_id: "l4".to_string(),
                    offset_frames: 8,
                }],
                sheet_ids: Vec::new(),
                selected_take_id: None,
                approved_take_id: None,
                quality_tier: QualityTier::Highlight,
                blocking: None,
                first_frames: Vec::new(),
                selected_first_frame_id: None,
                approved_first_frame_id: None,
                no_first_frame: false,
                part_label: None, act_label: Some("4막: 뒷걸음".to_string()),
            },
        ],
        takes: Vec::new(),
        repairs: Vec::new(),
        sheets: Vec::new(),
        sets: Vec::new(),
        objects: Vec::new(),
    };
    let hist = ProjectHistoryV4::new();
    save_v4_workspace_pair(dir, &proj, &hist).expect("save v0 workspace");
}

#[test]
fn v0_opens_default_main_screen_clicks_verse23_writes_remark_and_renders_en_ko() {
    let _guard = serial_guard();
    let dir = temp_dir("e2e");
    build_synthetic_v0_workspace(&dir);

    // 1. Open workspace -> starts directly on V0 Main Screen with 0 clicks
    let t0 = Instant::now();
    let mut state = WorkbenchState::load_workspace_with_lang(Some(&dir), Some("ko"));
    state.use_null_audio_backend();
    let load_elapsed = t0.elapsed();
    assert!(
        load_elapsed.as_secs_f64() < 2.0,
        "V0 open took {:.3}s",
        load_elapsed.as_secs_f64()
    );
    assert!(state.project_loaded);
    assert_eq!(state.active_tab, WorkbenchTab::Main);
    assert_eq!(state.selected_shot, 0);
    assert_eq!(state.playhead_frame, 0);
    assert!(
        state.current_v0_fallback_blocking_frame().is_some(),
        "shot 0 V5b blocking PNG must be loaded as tier-3 fallback"
    );
    assert!(state.current_shot_subtitle_text().contains("복을 주시며"));

    // 2. Waveform summary invariants: <= 960 buckets (< 4 KiB), < 100ms, exact 0.0 in God window
    let wt0 = Instant::now();
    let wf = compute_chapter_waveform_summary(&dir, &state.project, 640);
    assert!(wt0.elapsed().as_millis() < 100, "waveform took {:?}", wt0.elapsed());
    assert!(wf.peaks.len() <= 960);
    assert!(std::mem::size_of_val(wf.peaks.as_slice()) < 4096);
    assert_eq!(wf.music_spans.len(), 2);
    assert_eq!(wf.god_windows.len(), 1);
    assert_eq!(wf.act_borders.len(), 3);
    // Verify non-zero music peak in shot 0 (0..72/336) and exact 0.0 inside God window (72..168/336)
    let s0_peak = wf.peaks[..100].iter().copied().fold(0.0_f32, f32::max);
    assert!(s0_peak > 0.1, "expected audible music peak in shot 0, got {s0_peak}");
    let (gs, ge) = wf.god_windows[0];
    for (i, &p) in wf.peaks.iter().enumerate() {
        let mid = (i as f32 + 0.5) / (wf.peaks.len() as f32);
        if mid >= gs && mid < ge {
            assert_eq!(p, 0.0, "God speech window bucket {i} must have exact 0.0 peak");
        }
    }

    // 3. Render V0 Main Screen into Controls and click Verse 23 hit target directly!
    let mut controls = Controls::default();
    let mut fs = crate::common::font_system();
    let mut swash = cosmic_text::SwashCache::new();
    let mut buf = vec![0u32; 1366 * 840];
    render_to_buffer(&state, &mut controls, &mut fs, &mut swash, &mut buf, 1366, 840);

    let v23_hit = controls
        .hits
        .iter()
        .find(|h| h.action == Action::JumpToScriptShot(3))
        .expect("Verse 23 script entry must have clickable JumpToScriptShot(3) hit rect")
        .clone();
    let cx = (v23_hit.rect[0] + v23_hit.rect[2]) * 0.5;
    let cy = (v23_hit.rect[1] + v23_hit.rect[3]) * 0.5;
    let resolved = controls.hit_at(cx, cy).expect("hit at Verse 23");
    assert_eq!(resolved, Action::JumpToScriptShot(3));
    state.apply_action(resolved);

    assert_eq!(state.selected_shot, 3);
    assert_eq!(state.playhead_frame, 0);
    assert_eq!(state.current_global_frame(), 72 + 96 + 72);
    assert!(state.current_shot_subtitle_text().contains("뒷걸음쳐"));

    // 4. Step 12 frames into Verse 23 and write a remark from V0 -> verify via `vcue remarks --json`!
    for _ in 0..12 {
        state.apply_action(Action::StepFrame(1));
    }
    assert_eq!(state.playhead_frame, 12);
    assert_eq!(state.current_global_frame(), 252);

    state.apply_action(Action::FocusTextInput(TextInputTarget::RemarkInput));
    state.apply_action(Action::CommitText("뒷걸음 옷자락 조명 조금만 밝게".to_string()));
    state.apply_action(Action::SubmitRemark);
    state.apply_action(Action::BlurTextInput);

    let stored = list_remarks(&dir, None, false).expect("list_remarks");
    assert_eq!(stored.len(), 1);
    assert_eq!(stored[0].context.tab, "watch");
    assert_eq!(stored[0].context.shot_id.as_deref(), Some("gen09.a4.03a"));
    assert_eq!(stored[0].context.local_frame, Some(12));
    assert_eq!(stored[0].context.global_frame, Some(252));
    assert_eq!(stored[0].context.bgm_candidate_id.as_deref(), Some("cand_b"));
    assert!(stored[0].context.bgm_pos_sec.is_some());

    // Also verify CLI `vcue remarks --root <dir> --json` returns the exact remark immediately
    let opts = DispatchOptions {
        json: true,
        dry_run: false,
        root: Some(dir.clone()),
    };
    let cli_out = dispatch("remarks", &json!({}), &opts);
    assert!(cli_out.ok, "vcue remarks --json failed: {}", cli_out.human_text);
    let remarks_arr = cli_out.data["remarks"].as_array().expect("remarks array");
    assert_eq!(remarks_arr.len(), 1);
    assert_eq!(remarks_arr[0]["context"]["shot_id"], "gen09.a4.03a");
    assert_eq!(remarks_arr[0]["context"]["local_frame"], 12);
    assert_eq!(remarks_arr[0]["context"]["global_frame"], 252);

    // 5. Offscreen PNG render KO & EN strictly <= 100 MiB RSS
    let ko_png = dir.join("v0_main_ko.png");
    let ko_rep = render_frame_to_png(&mut state, 1366, 840, &ko_png).expect("render KO");
    assert!(
        ko_rep.rss_mib <= 100.0,
        "V0 KO RSS {:.2} MiB exceeded 100 MiB",
        ko_rep.rss_mib
    );
    verify_png(&ko_png, 1366, 840);

    let mut en_state = WorkbenchState::load_workspace_with_lang(Some(&dir), Some("en"));
    en_state.use_null_audio_backend();
    let en_png = dir.join("v0_main_en.png");
    let en_rep = render_frame_to_png(&mut en_state, 1280, 720, &en_png).expect("render EN");
    assert!(
        en_rep.rss_mib <= 100.0,
        "V0 EN RSS {:.2} MiB exceeded 100 MiB",
        en_rep.rss_mib
    );
    verify_png(&en_png, 1280, 720);

    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn v0_full_chapter_483s_audio_video_script_sync_within_2_frames() {
    let _guard = serial_guard();
    let dir = temp_dir("sync_483s");

    // 71 shots totaling exactly 11,609 frames (483.7083s @ 24fps)
    let mut shot_ids = Vec::with_capacity(71);
    let mut shots = Vec::with_capacity(71);
    let mut script = Vec::with_capacity(71);
    let mut remaining = 11_609u32;
    for i in 0..71usize {
        let dur = if i == 70 { remaining } else { 163 };
        remaining = remaining.saturating_sub(dur);
        let sid = format!("gen09.s{:02}", i + 1);
        let act = format!("{}막", (i / 15) + 1);
        shot_ids.push(sid.clone());
        shots.push(Shot {
            id: sid.clone(),
            title: format!("Shot {}", i + 1),
            direction: format!("Direction for shot {}", i + 1),
            duration_frames: dur,
            lines: Vec::new(),
            sheet_ids: Vec::new(),
            selected_take_id: None,
            approved_take_id: None,
            quality_tier: QualityTier::Standard,
            blocking: None,
            first_frames: Vec::new(),
            selected_first_frame_id: None,
            approved_first_frame_id: None,
            no_first_frame: true,
            part_label: None, act_label: Some(act.clone()),
        });
        script.push(ScriptEntry {
            id: format!("v_{}", i + 1),
            verse: Some(format!("9:{}", (i % 29) + 1)),
            speaker: if i % 7 == 0 { "god" } else { "narrator" }.to_string(),
            say: "voice".to_string(),
            shot_id: Some(sid),
            text: format!("Script verse line #{}", i + 1),
            part_label: None, act_label: Some(act),
            adapted: false,
        });
    }

    let proj = ProjectV4 {
        schema: SCHEMA_PROJECT_V4.to_string(),
        chapter: Chapter {
            schema: "vcue.chapter/v4".to_string(),
            id: "ch_483s".to_string(),
            title: "483.7s Sync Test".to_string(),
            fps: 24,
            width: 1280,
            height: 720,
            shot_ids,
            bgm_regions: Vec::new(),
            bgm_candidates: Vec::new(),
            selected_bgm_candidate_id: None,
            script,
            bgm_mix: None,
            bgm_dips: Vec::new(),
        },
        lines: Vec::new(),
        shots,
        takes: Vec::new(),
        repairs: Vec::new(),
        sheets: Vec::new(),
        sets: Vec::new(),
        objects: Vec::new(),
    };
    save_v4_workspace_pair(&dir, &proj, &ProjectHistoryV4::new()).expect("save 483s project");

    let mut state = WorkbenchState::load_workspace_with_lang(Some(&dir), Some("en"));
    state.use_null_audio_backend();
    assert_eq!(state.chapter_timeline().total_frames(), 11_609);

    state.apply_action(Action::TogglePlay);
    assert!(state.playing);

    let full_script = effective_chapter_script(&state.project);
    let checkpoints_sec = [0.0_f64, 100.0, 250.0, 400.0, 483.0];
    let mut cur_sec = 0.0_f64;

    for target_sec in checkpoints_sec {
        while cur_sec + 1e-6 < target_sec {
            let step_ms = ((target_sec - cur_sec) * 1000.0).min(1000.0 / 24.0);
            state.tick_playback(step_ms);
            cur_sec += step_ms / 1000.0;
        }
        let expected_frame = (cur_sec * 24.0).floor() as u32;
        let actual_frame = state.current_global_frame();
        let frame_err = (actual_frame as i64 - expected_frame as i64).abs();
        let av_drift = state.sync_clock.current_drift_frames().abs();
        assert!(
            frame_err <= 1,
            "at {target_sec}s: global frame {actual_frame} drifted from {expected_frame}"
        );
        assert!(
            av_drift <= 2.0,
            "at {target_sec}s: AudioSyncClock drift {av_drift:.3} exceeded 2 frames"
        );
        let active_script_idx = state
            .active_script_entry_index(&full_script)
            .expect("active script entry");
        assert_eq!(
            full_script[active_script_idx].shot_id.as_deref(),
            state.current_shot().map(|s| s.id.as_str()),
            "at {target_sec}s: highlighted verse must match displayed shot"
        );
    }

    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn v4_import_merges_story_acts_reading_and_adapted_in_shot_order() {
    let _guard = serial_guard();
    let dir = temp_dir("import_script");
    let ep_dir = dir.join("episodes/ep_demo");
    fs::create_dir_all(ep_dir.join("scenes")).unwrap();
    fs::create_dir_all(ep_dir.join("shots")).unwrap();
    fs::create_dir_all(ep_dir.join("blocking")).unwrap();

    let story = json!({
        "id": "ep_demo",
        "book": "GEN",
        "chapter": 9,
        "title_ko": "테스트 장",
        "era_ko": "시대1",
        "canon": { "ko": "KRV", "en": "WEB" },
        "acts": [
            { "id": "act1", "label_ko": "1막: 복과 명령", "scenes": ["sc1"] },
            { "id": "act2", "label_ko": "2막: 언약", "scenes": ["sc2"] }
        ],
        "reading": [
            { "id": "9:1a", "verse": "9:1", "speaker": "narrator", "say": "voice", "shot": "s1", "text": "첫 번째 구절" },
            { "id": "9:1b", "verse": "9:1", "speaker": "god", "say": "voice", "shot": "s1", "text": "하나님 말씀" },
            { "id": "9:8", "verse": "9:8", "speaker": "narrator", "say": "subtitle_only", "shot": "s2", "text": "일러 가라사대" }
        ],
        "adapted": [
            { "id": "adapt_1", "shot": "s2", "speaker": "chr_era1_noah", "text": "저 무지개를 잊지 말아라.", "tag": "[각색]" }
        ]
    });
    fs::write(ep_dir.join("story.json"), serde_json::to_string_pretty(&story).unwrap()).unwrap();
    fs::write(
        ep_dir.join("scenes/sc1.json"),
        json!({ "id": "sc1", "shots": ["s1"] }).to_string(),
    )
    .unwrap();
    fs::write(
        ep_dir.join("scenes/sc2.json"),
        json!({ "id": "sc2", "shots": ["s2"] }).to_string(),
    )
    .unwrap();
    fs::write(
        ep_dir.join("shots/s1.json"),
        json!({ "id": "s1", "scene": "sc1", "frames": 72, "action_ko": "제단 앞" }).to_string(),
    )
    .unwrap();
    fs::write(
        ep_dir.join("shots/s2.json"),
        json!({ "id": "s2", "scene": "sc2", "frames": 96, "action_ko": "무지개" }).to_string(),
    )
    .unwrap();

    let out_dir = dir.join("out_v4");
    import_director_to_v4(&dir, "ep_demo", &out_dir).expect("import_director_to_v4");
    let proj = ProjectV4::load(out_dir.join("vcue_project.json")).expect("load imported project");

    assert_eq!(proj.shot("s1").unwrap().act_label.as_deref(), Some("1막: 복과 명령"));
    assert_eq!(proj.shot("s2").unwrap().act_label.as_deref(), Some("2막: 언약"));
    assert_eq!(proj.chapter.script.len(), 4);
    assert_eq!(proj.chapter.script[0].id, "9:1a");
    assert_eq!(proj.chapter.script[0].verse.as_deref(), Some("9:1"));
    assert!(!proj.chapter.script[0].adapted);
    assert_eq!(proj.chapter.script[2].say, "subtitle_only");
    assert_eq!(proj.chapter.script[3].id, "adapt_1");
    assert!(proj.chapter.script[3].adapted);
    assert_eq!(proj.chapter.script[3].verse, None);
    assert_eq!(proj.chapter.script[3].act_label.as_deref(), Some("2막: 언약"));

    // Verify effective_chapter_script fallback when chapter.script is empty
    let mut fallback_proj = proj.clone();
    fallback_proj.chapter.script.clear();
    let synth = effective_chapter_script(&fallback_proj);
    assert_eq!(synth.len(), 2);

    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn v9_subtitle_overlay_switches_at_frame_including_subtitle_only_and_renders() {
    let _guard = serial_guard();
    let dir = temp_dir("v9_at_frame");
    let mk_line = |id: &str, spk: &str, txt: &str, vid: &str, sub: bool| Line {
        id: id.into(),
        speaker: spk.into(),
        text: txt.into(),
        tts_text: None,
        voice_id: vid.into(),
        audio: None,
        audio_text_sha256: None,
        subtitle_only: sub,
    };

    let proj = ProjectV4 {
        schema: SCHEMA_PROJECT_V4.to_string(),
        chapter: Chapter {
            schema: "vcue.chapter/v4".to_string(),
            id: "ch_v9_sub".to_string(),
            title: "V9 At-Frame Subtitle Test".to_string(),
            fps: 24,
            width: 1280,
            height: 720,
            shot_ids: vec!["s_multi".to_string()],
            bgm_regions: Vec::new(),
            bgm_candidates: Vec::new(),
            selected_bgm_candidate_id: None,
            script: Vec::new(),
            bgm_mix: None,
            bgm_dips: Vec::new(),
        },
        lines: vec![
            mk_line("l_open", "야벳", "첫 번째 음성 대사", "voice_japheth", false),
            mk_line("l_mid_sub", "내레이터", "중간 자막 전용 캡션", "", true),
            mk_line("l_close_a", "내레이터", "마지막 질문 첫줄", "", true),
            mk_line("l_close_b", "내레이터", "마지막 질문 둘째줄", "", true),
        ],
        shots: vec![Shot {
            id: "s_multi".to_string(),
            title: "Multi-Caption Shot".to_string(),
            direction: "Test at_frame switching".to_string(),
            duration_frames: 96,
            lines: vec![
                ShotLineRef { line_id: "l_mid_sub".to_string(), offset_frames: 36 },
                ShotLineRef { line_id: "l_open".to_string(), offset_frames: 12 },
                ShotLineRef { line_id: "l_close_a".to_string(), offset_frames: 72 },
                ShotLineRef { line_id: "l_close_b".to_string(), offset_frames: 72 },
            ],
            sheet_ids: Vec::new(),
            selected_take_id: None,
            approved_take_id: None,
            quality_tier: QualityTier::Standard,
            blocking: None,
            first_frames: Vec::new(),
            selected_first_frame_id: None,
            approved_first_frame_id: None,
            no_first_frame: true,
            part_label: None, act_label: Some("5막".to_string()),
        }],
        takes: Vec::new(),
        repairs: Vec::new(),
        sheets: Vec::new(),
        sets: Vec::new(),
        objects: Vec::new(),
    };
    save_v4_workspace_pair(&dir, &proj, &ProjectHistoryV4::new()).expect("save v9 workspace");

    let mut state = WorkbenchState::load_workspace_with_lang(Some(&dir), Some("ko"));
    state.use_null_audio_backend();
    // Frame 0 < earliest offset (12): immediately shows earliest opening caption
    assert_eq!(state.playhead_frame, 0);
    assert_eq!(state.current_shot_subtitle_text(), "첫 번째 음성 대사");

    state.playhead_frame = 35;
    assert_eq!(state.current_shot_subtitle_text(), "첫 번째 음성 대사");

    // Frame 36: switches cleanly to subtitle_only caption
    state.playhead_frame = 36;
    assert_eq!(state.current_shot_subtitle_text(), "중간 자막 전용 캡션");

    // Frame 72: joins multiple lines sharing offset_frames == 72 in stable order
    state.playhead_frame = 72;
    assert_eq!(
        state.current_shot_subtitle_text(),
        "마지막 질문 첫줄 마지막 질문 둘째줄"
    );

    // Renders both Watch (V0) and Audio (Tab 3 with Subtitle Only pill) cleanly <= 100 MiB
    let png_v0 = dir.join("v9_watch.png");
    let rep_v0 = render_frame_to_png(&mut state, 1280, 720, &png_v0).expect("render V0");
    assert!(rep_v0.rss_mib <= 100.0);
    verify_png(&png_v0, 1280, 720);

    state.active_tab = WorkbenchTab::Sound;
    let png_snd = dir.join("v9_sound.png");
    let rep_snd = render_frame_to_png(&mut state, 1280, 720, &png_snd).expect("render Sound");
    assert!(rep_snd.rss_mib <= 100.0);
    verify_png(&png_snd, 1280, 720);

    let _ = fs::remove_dir_all(&dir);
}
