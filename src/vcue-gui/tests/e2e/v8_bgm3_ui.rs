//! Verification suite for:
//! 1. Start Screen Recent Projects readability fix (5 projects sharing a long identical prefix)
//! 2. V-BGM3 Native GUI `4. Audio` interactive BGM candidate player + colored `bgm_regions` strip
//!    with God-speech mute windows + click-to-play voices+BGM + offscreen PNG EN/KO `<= 100 MiB` RSS
//! 3. V8 Always-visible Remarks bar across tabs + auto-context capture on Video & Audio tabs +
//!    CLI agent reply reload & Remarks drawer overlay rendering `<= 100 MiB` RSS.

use cosmic_text::SwashCache;
use std::collections::BTreeSet;
use std::f32::consts::TAU;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use vcue_audio::{write_wav_file, WavAudio, WavFormat};
use vcue_core::{
    apply_bgm_plan_to_project, import_chapter_bgm_candidate, load_remarks, reply_remark,
    save_v4_workspace_pair, BgmPieceInput, BgmPlanFile,
};
use vcue_gui::{
    format_recent_project_label, render_frame_to_png, render_to_buffer, WorkbenchState,
    WorkbenchTab,
};
use vcue_gui_primitives::controls::{Action, Controls, RatioZoneKind, TextInputTarget};
use vcue_model::{
    Chapter, FileRef, Line, ProjectHistoryV4, ProjectV4, QualityTier, RemarkStatus, Shot,
    ShotAnchor, ShotLineRef, SCHEMA_PROJECT_V4,
};

static NEXT_ID: AtomicU64 = AtomicU64::new(1);

fn temp_dir(tag: &str) -> PathBuf {
    let n = NEXT_ID.fetch_add(1, Ordering::Relaxed);
    let base = std::env::var_os("TMPDIR")
        .map(PathBuf::from)
        .unwrap_or_else(std::env::temp_dir);
    let d = base.join(format!("vcue_v8_bgm3_ui_{tag}_{}_{n}", std::process::id()));
    let _ = fs::remove_dir_all(&d);
    fs::create_dir_all(&d).expect("mkdir temp_dir");
    d
}

fn write_tone_wav(path: &Path, freq_hz: f32, dur_sec: f32, channels: u16) {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).expect("mkdir wav parent");
    }
    let sr = 48_000u32;
    let frames = (sr as f32 * dur_sec).round().max(1.0) as usize;
    let mut samples = vec![0.0_f32; frames * (channels as usize)];
    for f in 0..frames {
        let t = f as f32 / sr as f32;
        let s = 0.25 * (TAU * freq_hz * t).sin();
        for c in 0..(channels as usize) {
            samples[f * (channels as usize) + c] = s;
        }
    }
    write_wav_file(
        path,
        &WavAudio {
            sample_rate: sr,
            channels,
            samples,
        },
        WavFormat::Pcm16,
    )
    .expect("write_wav_file");
}

fn build_bgm3_remarks_workspace(tag: &str) -> PathBuf {
    let ws = temp_dir(tag);
    let voice1_rel = "audio/voices/line_01.wav";
    let voice2_rel = "audio/voices/line_02_god.wav";
    write_tone_wav(&ws.join(voice1_rel), 220.0, 1.0, 1);
    write_tone_wav(&ws.join(voice2_rel), 140.0, 1.0, 1);

    let v1_ref = FileRef::from_file(&ws.join(voice1_rel), voice1_rel).expect("hash v1");
    let v2_ref = FileRef::from_file(&ws.join(voice2_rel), voice2_rel).expect("hash v2");

    let mut project = ProjectV4 {
        schema: SCHEMA_PROJECT_V4.to_string(),
        chapter: Chapter {
            schema: SCHEMA_PROJECT_V4.to_string(),
            id: "ch_bgm3".to_string(),
            title: "Genesis Ch09 Audio & Remarks".to_string(),
            fps: 24,
            width: 1280,
            height: 720,
            shot_ids: vec!["sh_01".into(), "sh_02".into(), "sh_03".into()],
            bgm_regions: Vec::new(),
            bgm_candidates: Vec::new(),
            selected_bgm_candidate_id: None,
            script: Vec::new(),
            bgm_mix: None,
            bgm_dips: Vec::new(),
        },
        sheets: Vec::new(),
        lines: vec![
            Line {
                id: "line_01".to_string(),
                speaker: "Narrator".to_string(),
                text: "Noah looked out across the quiet waters.".to_string(),
                tts_text: None,
                voice_id: "narrator_default".to_string(),
                audio: Some(v1_ref),
                audio_text_sha256: None,
                subtitle_only: false,
            },
            Line {
                id: "line_02".to_string(),
                speaker: "God".to_string(),
                text: "I establish my covenant with you.".to_string(),
                tts_text: None,
                voice_id: "god_default".to_string(),
                audio: Some(v2_ref),
                audio_text_sha256: None,
                subtitle_only: false,
            },
        ],
        shots: vec![
            Shot {
                id: "sh_01".to_string(),
                title: "Shot 01 Dawn".to_string(),
                direction: "Wide shot of wet valley at dawn".to_string(),
                duration_frames: 72,
                quality_tier: QualityTier::Standard,
                lines: vec![ShotLineRef {
                    line_id: "line_01".to_string(),
                    offset_frames: 6,
                }],
                sheet_ids: Vec::new(),
                selected_take_id: None,
                approved_take_id: None,
                blocking: None,
                first_frames: Vec::new(),
                selected_first_frame_id: None,
                approved_first_frame_id: None,
                no_first_frame: true,
                part_label: None, act_label: None,
            },
            Shot {
                id: "sh_02".to_string(),
                title: "Shot 02 Covenant Voice".to_string(),
                direction: "Clouds parting over stone altar".to_string(),
                duration_frames: 72,
                quality_tier: QualityTier::Highlight,
                lines: vec![ShotLineRef {
                    line_id: "line_02".to_string(),
                    offset_frames: 8,
                }],
                sheet_ids: Vec::new(),
                selected_take_id: None,
                approved_take_id: None,
                blocking: None,
                first_frames: Vec::new(),
                selected_first_frame_id: None,
                approved_first_frame_id: None,
                no_first_frame: true,
                part_label: None, act_label: None,
            },
            Shot {
                id: "sh_03".to_string(),
                title: "Shot 03 Rainbow Arc".to_string(),
                direction: "42 degree rainbow over the hills".to_string(),
                duration_frames: 72,
                quality_tier: QualityTier::Standard,
                lines: Vec::new(),
                sheet_ids: Vec::new(),
                selected_take_id: None,
                approved_take_id: None,
                blocking: None,
                first_frames: Vec::new(),
                selected_first_frame_id: None,
                approved_first_frame_id: None,
                no_first_frame: true,
                part_label: None, act_label: None,
            },
        ],
        takes: Vec::new(),
        repairs: Vec::new(),
        sets: Vec::new(),
        objects: Vec::new(),
    };
    let mut history = ProjectHistoryV4::new();

    // Import 4 distinct Chapter BGM candidates
    let src_dir = ws.join("src_bgm");
    let specs = [
        ("Dawn Harp A", 101u64, 220.0f32, 3.0f32),
        ("Warm Strings B", 202, 277.0, 3.0),
        ("Solemn Cello C", 303, 330.0, 3.0),
        ("Covenant Finale D", 404, 392.0, 3.0),
    ];
    let mut cand_ids = Vec::new();
    for (idx, (label, seed, freq, dur)) in specs.iter().enumerate() {
        let wav_p = src_dir.join(format!("cand_{idx}.wav"));
        write_tone_wav(&wav_p, *freq, *dur, 2);
        let cand = import_chapter_bgm_candidate(
            &ws,
            &mut project,
            &mut history,
            &wav_p,
            label,
            *seed,
            "orchestral biblical dawn",
            "intro-theme",
            *dur as u32,
        )
        .expect("import bgm candidate");
        cand_ids.push(cand.id);
    }

    // Apply a 2-piece shot-anchored BGM plan across sh_01..sh_03
    let plan = BgmPlanFile::PlanObject {
        main_candidate_id: Some(cand_ids[0].clone()),
        regions: vec![
            BgmPieceInput {
                id: "piece_opening".to_string(),
                candidate_id: Some(cand_ids[0].clone()),
                audio_path: None,
                start: ShotAnchor {
                    shot_id: "sh_01".to_string(),
                    offset_frames: 0,
                },
                end: Some(ShotAnchor {
                    shot_id: "sh_02".to_string(),
                    offset_frames: 48,
                }),
                source_in_ms: 0,
                source_out_ms: Some(2500),
                fade_in_ms: 300,
                fade_out_ms: 400,
                gain_db: -6.0,
                duck_db: -12.0,
            },
            BgmPieceInput {
                id: "piece_finale".to_string(),
                candidate_id: Some(cand_ids[3].clone()),
                audio_path: None,
                start: ShotAnchor {
                    shot_id: "sh_02".to_string(),
                    offset_frames: 36,
                },
                end: Some(ShotAnchor {
                    shot_id: "sh_03".to_string(),
                    offset_frames: 72,
                }),
                source_in_ms: 0,
                source_out_ms: Some(2500),
                fade_in_ms: 400,
                fade_out_ms: 500,
                gain_db: -5.0,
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
    apply_bgm_plan_to_project(&ws, &mut project, &mut history, &plan).expect("apply bgm plan");
    save_v4_workspace_pair(&ws, &project, &history).expect("save workspace");
    ws
}

#[test]
fn start_screen_recent_projects_shows_distinct_titles_and_trailing_folders() {
    let _guard = crate::common::env_guard();
    let base = temp_dir("recent_prefix")
        .join("very_long_shared_studio_root_prefix_alpha")
        .join("season_01_genesis_production_archive")
        .join("episodes_workspace_directory");

    let mut dirs = Vec::new();
    let entries = [
        ("ep01_creation", "Genesis Ch01 Creation"),
        ("ep02_eden", "Genesis Ch02 Garden"),
        ("ep03_fall", "Genesis Ch03 The Fall"),
        ("ep06_ark", "Genesis Ch06 The Ark"),
        ("ep09_covenant", "ep09_covenant"),
    ];
    for (folder, title) in entries {
        let d = base.join(folder);
        fs::create_dir_all(&d).expect("mkdir recent project");
        let proj = ProjectV4 {
            schema: SCHEMA_PROJECT_V4.to_string(),
            chapter: Chapter {
                schema: SCHEMA_PROJECT_V4.to_string(),
                id: folder.to_string(),
                title: title.to_string(),
                fps: 24,
                width: 1280,
                height: 720,
                shot_ids: Vec::new(),
                bgm_regions: Vec::new(),
                bgm_candidates: Vec::new(),
                selected_bgm_candidate_id: None,
                script: Vec::new(),
                bgm_mix: None,
                bgm_dips: Vec::new(),
            },
            sheets: Vec::new(),
            lines: Vec::new(),
            shots: Vec::new(),
            takes: Vec::new(),
            repairs: Vec::new(),
            sets: Vec::new(),
            objects: Vec::new(),
        };
        let hist = ProjectHistoryV4::new();
        save_v4_workspace_pair(&d, &proj, &hist).expect("save recent proj");
        dirs.push(d);
    }

    let labels: Vec<String> = dirs
        .iter()
        .map(|d| format_recent_project_label(&d.to_string_lossy()))
        .collect();

    // All 5 labels must be strictly distinct, never start with the shared absolute root prefix,
    // and preserve chapter title + end folder path!
    let unique: BTreeSet<&str> = labels.iter().map(String::as_str).collect();
    assert_eq!(unique.len(), 5, "all 5 recent labels must be distinct: {labels:?}");
    for lbl in &labels {
        assert!(
            !lbl.contains("very_long_shared_studio_root_prefix_alpha"),
            "label must not clip on shared prefix: {lbl}"
        );
        assert!(
            !lbl.contains('\u{00B7}'),
            "label must not contain U+00B7: {lbl}"
        );
    }
    assert!(labels[0].contains("Genesis Ch01 Creation"));
    assert!(labels[0].contains("ep01_creation"));
    assert!(labels[4].contains("ep09_covenant"));
    assert!(labels[4].contains("episodes_workspace_directory"));

    // Render Start Screen offscreen with these 5 recent projects and verify <= 100 MiB RSS
    let empty_ws = temp_dir("empty_welcome");
    let mut state = WorkbenchState::load_workspace_with_lang(Some(&empty_ws), Some("en"));
    state.use_null_audio_backend();
    state.prefs.recent_projects = dirs
        .iter()
        .map(|d| d.to_string_lossy().to_string())
        .collect();
    let png = empty_ws.join("welcome_recent.png");
    let rep = render_frame_to_png(&mut state, 1280, 760, &png).expect("render welcome");
    eprintln!("RSS welcome_recent.png = {:.2} MiB ({})", rep.rss_mib, png.display());
    assert!(png.is_file());
    assert!(rep.rss_mib <= 100.0, "welcome RSS {:.2} MiB > 100", rep.rss_mib);
}

#[test]
fn v_bgm3_audio_tab_candidate_player_and_colored_strip_work_and_render_under_100_mib() {
    let _guard = crate::common::env_guard();
    let ws = build_bgm3_remarks_workspace("bgm3");
    let mut state = WorkbenchState::load_workspace_with_lang(Some(&ws), Some("en"));
    state.use_null_audio_backend();
    state.apply_action(Action::SelectTab(WorkbenchTab::Sound as usize));
    assert_eq!(state.project.chapter.bgm_candidates.len(), 4);
    assert_eq!(state.project.chapter.bgm_regions.len(), 2);

    // 1. Render Audio tab to buffer and confirm interactive BGM candidate controls + ratio zones exist
    let mut controls = Controls::default();
    let mut fs_ctx = crate::common::font_system();
    let mut swash = SwashCache::new();
    let mut buf = vec![0u32; 1366 * 840];
    render_to_buffer(&state, &mut controls, &mut fs_ctx, &mut swash, &mut buf, 1366, 840);

    let play_hits = controls
        .hits
        .iter()
        .filter(|h| matches!(h.action, Action::TogglePlayBgmCandidate(_)))
        .count();
    let main_hits = controls
        .hits
        .iter()
        .filter(|h| matches!(h.action, Action::SelectMainBgmCandidate(_)))
        .count();
    let seek_zones = controls
        .ratio_zones
        .iter()
        .filter(|z| matches!(z.kind, RatioZoneKind::BgmCandidateSeek(_)))
        .count();
    let strip_zones = controls
        .ratio_zones
        .iter()
        .filter(|z| matches!(z.kind, RatioZoneKind::ChapterBgmStrip))
        .count();
    assert!(play_hits >= 3, "expected candidate Play buttons, got {play_hits}");
    assert!(main_hits >= 3, "expected candidate Main buttons, got {main_hits}");
    assert!(seek_zones >= 3, "expected candidate scrub bars, got {seek_zones}");
    assert_eq!(strip_zones, 1, "expected 1 colored chapter BGM strip ratio zone");

    // 2. Select Main Track -> candidate #2 (never deletes any unselected candidate!)
    let cand2_id = state.project.chapter.bgm_candidates[2].id.clone();
    state.apply_action(Action::SelectMainBgmCandidate(2));
    assert_eq!(
        state.project.chapter.selected_bgm_candidate_id.as_deref(),
        Some(cand2_id.as_str())
    );
    assert_eq!(state.project.chapter.bgm_candidates.len(), 4);

    // 3. Play candidate #1, Seek to 50%, then toggle Stop
    let cand1_id = state.project.chapter.bgm_candidates[1].id.clone();
    state.apply_action(Action::TogglePlayBgmCandidate(1));
    assert!(state.bgm_preview_playing);
    assert_eq!(state.bgm_preview_candidate_id.as_deref(), Some(cand1_id.as_str()));
    assert!(state.bgm_preview_dur_sec >= 2.5);

    state.apply_action(Action::SeekBgmCandidate(1, 0.5));
    assert!(
        (state.bgm_preview_pos_sec - state.bgm_preview_dur_sec * 0.5).abs() < 0.25,
        "expected seek near 50%, got {:.2} / {:.2}",
        state.bgm_preview_pos_sec,
        state.bgm_preview_dur_sec
    );

    state.apply_action(Action::TogglePlayBgmCandidate(1));
    assert!(!state.bgm_preview_playing);

    // 4. Click colored chapter strip at 75% (inside piece_finale) -> mixes voices + BGM and plays!
    let cand3_id = state.project.chapter.bgm_candidates[3].id.clone();
    state.apply_action(Action::PlayChapterAudioAt(0.75));
    assert!(state.bgm_preview_playing);
    assert!(state.bgm_ui.is_chapter_mix);
    assert_eq!(state.bgm_preview_candidate_id.as_deref(), Some(cand3_id.as_str()));
    assert!(state.bgm_preview_pos_sec > 5.0);
    let mix_wav = state
        .bgm_ui
        .chapter_mix_path
        .clone()
        .expect("chapter voice+BGM preview WAV path should be set");
    assert!(mix_wav.is_file(), "chapter voice+BGM preview WAV should be cached on disk");
    assert!(
        mix_wav
            .file_name()
            .and_then(|s| s.to_str())
            .is_some_and(|n| n.starts_with("chapter_bgm_preview_mix_") && n.ends_with(".wav")),
        "expected keyed chapter mix filename, got: {}",
        mix_wav.display()
    );

    // 5. Render EN & KO offscreen PNGs and assert RSS <= 100 MiB
    let en_png = ws.join("audio_bgm3_en.png");
    let rep_en = render_frame_to_png(&mut state, 1366, 840, &en_png).expect("render EN audio");
    eprintln!("RSS audio_bgm3_en.png = {:.2} MiB ({})", rep_en.rss_mib, en_png.display());
    assert!(en_png.is_file());
    assert!(rep_en.rss_mib <= 100.0, "EN Audio RSS {:.2} MiB > 100", rep_en.rss_mib);

    state.apply_action(Action::CycleLanguage); // switch to KO
    let ko_png = ws.join("audio_bgm3_ko.png");
    let rep_ko = render_frame_to_png(&mut state, 1366, 840, &ko_png).expect("render KO audio");
    eprintln!("RSS audio_bgm3_ko.png = {:.2} MiB ({})", rep_ko.rss_mib, ko_png.display());
    assert!(ko_png.is_file());
    assert!(rep_ko.rss_mib <= 100.0, "KO Audio RSS {:.2} MiB > 100", rep_ko.rss_mib);
}

#[test]
fn v8_remarks_bar_auto_context_video_audio_and_agent_reply_drawer() {
    let _guard = crate::common::env_guard();
    let ws = build_bgm3_remarks_workspace("v8_remarks");
    let mut state = WorkbenchState::load_workspace_with_lang(Some(&ws), Some("en"));
    state.use_null_audio_backend();

    // Verify Remarks bar is present on EVERY tab
    let mut controls = Controls::default();
    let mut fs_ctx = crate::common::font_system();
    let mut swash = SwashCache::new();
    let mut buf = vec![0u32; 1280 * 760];
    for tab in WorkbenchTab::ALL {
        state.apply_action(Action::SelectTab(tab as usize));
        render_to_buffer(&state, &mut controls, &mut fs_ctx, &mut swash, &mut buf, 1280, 760);
        let has_input = controls
            .hits
            .iter()
            .any(|h| h.action == Action::FocusTextInput(TextInputTarget::RemarkInput));
        let has_send = controls.hits.iter().any(|h| h.action == Action::SubmitRemark);
        let has_drawer = controls
            .hits
            .iter()
            .any(|h| h.action == Action::ToggleRemarksDrawer);
        assert!(has_input && has_send && has_drawer, "Remarks bar missing on tab {:?}", tab);
    }

    // 1. Video tab: select shot 2 (sh_02, starts at global frame 72), scrub to local frame 25 -> global 97
    state.apply_action(Action::SelectTab(WorkbenchTab::Video as usize));
    state.apply_action(Action::SelectShot(1));
    state.apply_action(Action::ScrubFrame(25));
    state.apply_action(Action::FocusTextInput(TextInputTarget::RemarkInput));
    state.apply_action(Action::CommitText("Soften cloud rim light here".to_string()));
    state.apply_action(Action::SubmitRemark);
    assert!(state.remarks.input_text.is_empty());

    // 2. Audio tab while previewing BGM candidate #1 at 50% (~1.5s)
    state.apply_action(Action::SelectTab(WorkbenchTab::Sound as usize));
    let cand1_id = state.project.chapter.bgm_candidates[1].id.clone();
    state.apply_action(Action::TogglePlayBgmCandidate(1));
    state.apply_action(Action::SeekBgmCandidate(1, 0.5));
    let expected_sec = (state.bgm_preview_pos_sec * 100.0).round() / 100.0;
    state.apply_action(Action::FocusTextInput(TextInputTarget::RemarkInput));
    state.apply_action(Action::CommitText("Strings feel slightly loud here".to_string()));
    state.apply_action(Action::SubmitRemark);

    // Verify auto-captured contexts persisted in vcue_remarks.json
    let store = load_remarks(&ws).expect("load remarks");
    assert_eq!(store.remarks.len(), 2);

    let r_vid = &store.remarks[0];
    assert_eq!(r_vid.id, "rem_0001");
    assert_eq!(r_vid.context.tab, "video");
    assert_eq!(r_vid.context.shot_id.as_deref(), Some("sh_02"));
    assert_eq!(r_vid.context.local_frame, Some(25));
    assert_eq!(r_vid.context.global_frame, Some(97));

    let r_aud = &store.remarks[1];
    assert_eq!(r_aud.id, "rem_0002");
    assert_eq!(r_aud.context.tab, "audio");
    assert_eq!(r_aud.context.bgm_candidate_id.as_deref(), Some(cand1_id.as_str()));
    assert!(
        r_aud
            .context
            .bgm_pos_sec
            .is_some_and(|s| (s - expected_sec).abs() < 0.05),
        "expected bgm_pos_sec ~{expected_sec}, got {:?}",
        r_aud.context.bgm_pos_sec
    );

    // 3. External CLI agent writes a reply to rem_0001 in vcue_remarks.json
    reply_remark(&ws, "rem_0001", "Adjusted lighting in take 2", RemarkStatus::Done)
        .expect("reply_remark");

    // Toggle Remarks drawer open -> reloads vcue_remarks.json from disk and shows agent reply!
    state.apply_action(Action::ToggleRemarksDrawer);
    assert!(state.remarks.show_drawer);
    let reloaded = state
        .remarks
        .items
        .iter()
        .find(|r| r.id == "rem_0001")
        .expect("rem_0001 in drawer");
    assert_eq!(reloaded.status, RemarkStatus::Done);
    assert_eq!(reloaded.reply.as_deref(), Some("Adjusted lighting in take 2"));

    // Render offscreen PNG with Remarks drawer open and verify RSS <= 100 MiB
    let drawer_png = ws.join("remarks_drawer.png");
    let rep = render_frame_to_png(&mut state, 1280, 760, &drawer_png).expect("render remarks drawer");
    eprintln!("RSS remarks_drawer.png = {:.2} MiB ({})", rep.rss_mib, drawer_png.display());
    assert!(drawer_png.is_file());
    assert!(
        rep.rss_mib <= 100.0,
        "Remarks drawer RSS {:.2} MiB > 100",
        rep.rss_mib
    );
}
