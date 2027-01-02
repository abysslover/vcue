//! V10 Wave 2A Native GUI Watch UX end-to-end verification:
//! 1. Waveform drag-range sets `ReviewLoopMode::Range`, submits remark capturing
//!    `range_start_frame`/`range_end_frame`/`range_start_global`/`range_end_global`/`video_path`,
//!    sends via mock `VCUE_LICO_BIN`, and background reply hot-reloads via `poll_external_disk_changes()`.
//! 2. External CLI `import_take_for_shot` updates `vcue_project.json` + sets `fixed_watch_again = true`,
//!    `poll_external_disk_changes()` hot-reloads new take while preserving `(shot_id, playhead_frame)`,
//!    and clicking `Action::WatchRemarkRange(0)` jumps straight to the remark's shot & range!
//! 3. Offscreen PNG render of V0 Watch with cyan range highlight + Remarks drawer
//!    (`Fixed - Watch again` / `고침, 다시 보기` button visible) stays `<= 100 MiB` RSS.

use cosmic_text::SwashCache;
use std::env;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::RwLockWriteGuard;
use std::thread;
use std::time::{Duration, Instant};
use vcue_audio::wav::{write_wav_file, WavAudio, WavFormat};
use vcue_core::{
    get_remarks_lico_session, import_take_for_shot, load_remarks, reply_remark,
    save_v4_workspace_pair, ReviewLoopMode,
};
use vcue_gui::{render_frame_to_png, render_to_buffer, WorkbenchState, WorkbenchTab};
use vcue_gui_primitives::controls::{Action, Controls, TextInputTarget};
use vcue_model::{
    BgmCandidate, Chapter, FileRef, ProjectHistoryV4, ProjectV4, QualityTier, RemarkStatus,
    ScriptEntry, Shot, Take, TakeOrigin, SCHEMA_PROJECT_V4,
};
use vcue_splice::{synthesize_shot_mp4, SynthTierStyle, SynthVisualSpec};

static NEXT_ID: AtomicU64 = AtomicU64::new(1);
fn env_lock() -> RwLockWriteGuard<'static, ()> {
    crate::common::env_guard()
}

struct LicoBinEnvGuard {
    prev: Option<String>,
}

impl LicoBinEnvGuard {
    fn set(val: &str) -> Self {
        let prev = env::var("VCUE_LICO_BIN").ok();
        env::set_var("VCUE_LICO_BIN", val);
        Self { prev }
    }
}

impl Drop for LicoBinEnvGuard {
    fn drop(&mut self) {
        match &self.prev {
            Some(v) => env::set_var("VCUE_LICO_BIN", v),
            None => env::remove_var("VCUE_LICO_BIN"),
        }
    }
}

fn temp_ws(tag: &str) -> PathBuf {
    let n = NEXT_ID.fetch_add(1, Ordering::Relaxed);
    let base = env::var_os("TMPDIR")
        .map(PathBuf::from)
        .unwrap_or_else(env::temp_dir);
    let dir = base.join(format!("vcue_v10_gui_{tag}_{}_{n}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).expect("mkdir temp_ws");
    dir
}

fn write_executable(path: &Path, content: &str) {
    fs::write(path, content).expect("write executable");
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mut perms = fs::metadata(path).expect("metadata").permissions();
        perms.set_mode(0o755);
        fs::set_permissions(path, perms).expect("chmod +x");
    }
}

fn make_mp4(path: &Path, frames: u32, seed: u64, title: &str) {
    if let Some(p) = path.parent() {
        fs::create_dir_all(p).expect("mkdir mp4 parent");
    }
    let spec = SynthVisualSpec::new(320, 180, 24, frames, seed, SynthTierStyle::Standard, title);
    synthesize_shot_mp4(path, &spec).expect("synthesize_shot_mp4");
}

fn write_tone_wav(path: &Path, freq_hz: f32, dur_sec: f32) -> FileRef {
    if let Some(p) = path.parent() {
        fs::create_dir_all(p).expect("mkdir wav parent");
    }
    let sr = 48_000u32;
    let total = (sr as f32 * dur_sec).round() as usize;
    let mut samples = Vec::with_capacity(total * 2);
    for i in 0..total {
        let t = (i as f32) / (sr as f32);
        let s = (std::f32::consts::TAU * freq_hz * t).sin() * 0.35;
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
    .expect("write wav");
    let rel = format!(
        "audio/{}",
        path.file_name()
            .and_then(|s| s.to_str())
            .unwrap_or("bgm.wav")
    );
    FileRef::from_file(path, rel).expect("hash wav")
}

fn build_v10_watch_workspace(tag: &str) -> PathBuf {
    let ws = temp_ws(tag);
    let mp4_s1 = ws.join("media/takes/sh_01_base.mp4");
    let mp4_s2 = ws.join("media/takes/sh_02_base.mp4");
    let mp4_s3 = ws.join("media/takes/sh_03_base.mp4");
    make_mp4(&mp4_s1, 48, 11, "sh_01");
    make_mp4(&mp4_s2, 72, 22, "sh_02");
    make_mp4(&mp4_s3, 48, 33, "sh_03");

    let ref_s1 = FileRef::from_file(&mp4_s1, "media/takes/sh_01_base.mp4").expect("ref s1");
    let ref_s2 = FileRef::from_file(&mp4_s2, "media/takes/sh_02_base.mp4").expect("ref s2");
    let ref_s3 = FileRef::from_file(&mp4_s3, "media/takes/sh_03_base.mp4").expect("ref s3");
    let bgm_ref = write_tone_wav(&ws.join("audio/bgm_main.wav"), 220.0, 8.0);

    let proj = ProjectV4 {
        schema: SCHEMA_PROJECT_V4.to_string(),
        chapter: Chapter {
            schema: "vcue.chapter/v4".to_string(),
            id: "ch_v10_watch".to_string(),
            title: "V10 Watch UX E2E Chapter".to_string(),
            fps: 24,
            width: 320,
            height: 180,
            shot_ids: vec!["sh_01".into(), "sh_02".into(), "sh_03".into()],
            bgm_regions: Vec::new(),
            bgm_candidates: vec![BgmCandidate {
                id: "bgm_main".into(),
                label: "Main Theme".into(),
                audio: bgm_ref,
                duration_sec: 8,
                seed: 7,
                prompt: "Warm acoustic theme".into(),
                structure: "A-B".into(),
                recipe: None,
            }],
            selected_bgm_candidate_id: Some("bgm_main".into()),
            script: vec![
                ScriptEntry {
                    id: "v1".into(),
                    verse: Some("1".into()),
                    speaker: "Narrator".into(),
                    say: "voice".into(),
                    text: "Opening vista across the valley.".into(),
                    shot_id: Some("sh_01".into()),
                    adapted: false,
                    part_label: None, act_label: Some("Act 1".into()),
                },
                ScriptEntry {
                    id: "v2".into(),
                    verse: Some("2".into()),
                    speaker: "Noah".into(),
                    say: "voice".into(),
                    text: "Sunlight breaks through the clouds.".into(),
                    shot_id: Some("sh_02".into()),
                    adapted: false,
                    part_label: None, act_label: Some("Act 1".into()),
                },
                ScriptEntry {
                    id: "v3".into(),
                    verse: Some("3".into()),
                    speaker: "Narrator".into(),
                    say: "voice".into(),
                    text: "The hills settle into quiet dusk.".into(),
                    shot_id: Some("sh_03".into()),
                    adapted: false,
                    part_label: None, act_label: Some("Act 2".into()),
                },
            ],
            bgm_mix: None,
            bgm_dips: Vec::new(),
        },
        sheets: Vec::new(),
        lines: Vec::new(),
        shots: vec![
            Shot {
                id: "sh_01".into(),
                title: "Valley Opening".into(),
                direction: "Slow establishing pan".into(),
                duration_frames: 48,
                lines: Vec::new(),
                sheet_ids: Vec::new(),
                selected_take_id: Some("tk_s1_base".into()),
                approved_take_id: None,
                quality_tier: QualityTier::Standard,
                blocking: None,
                first_frames: Vec::new(),
                selected_first_frame_id: None,
                approved_first_frame_id: None,
                no_first_frame: true,
                part_label: None, act_label: Some("Act 1".into()),
            },
            Shot {
                id: "sh_02".into(),
                title: "Cloud Break".into(),
                direction: "Warm shafts of golden sunlight".into(),
                duration_frames: 72,
                lines: Vec::new(),
                sheet_ids: Vec::new(),
                selected_take_id: Some("tk_s2_base".into()),
                approved_take_id: None,
                quality_tier: QualityTier::Standard,
                blocking: None,
                first_frames: Vec::new(),
                selected_first_frame_id: None,
                approved_first_frame_id: None,
                no_first_frame: true,
                part_label: None, act_label: Some("Act 1".into()),
            },
            Shot {
                id: "sh_03".into(),
                title: "Quiet Dusk".into(),
                direction: "Calm wide horizon".into(),
                duration_frames: 48,
                lines: Vec::new(),
                sheet_ids: Vec::new(),
                selected_take_id: Some("tk_s3_base".into()),
                approved_take_id: None,
                quality_tier: QualityTier::Standard,
                blocking: None,
                first_frames: Vec::new(),
                selected_first_frame_id: None,
                approved_first_frame_id: None,
                no_first_frame: true,
                part_label: None, act_label: Some("Act 2".into()),
            },
        ],
        takes: vec![
            Take {
                id: "tk_s1_base".into(),
                shot_id: "sh_01".into(),
                origin: TakeOrigin::Imported,
                video: ref_s1,
                in_frame: 0,
                frame_count: 48,
                parent_take_id: None,
                repair_id: None,
                recipe: None,
                quality_tier: Some(QualityTier::Standard),
                first_frame_sha256: None,
            },
            Take {
                id: "tk_s2_base".into(),
                shot_id: "sh_02".into(),
                origin: TakeOrigin::Imported,
                video: ref_s2,
                in_frame: 0,
                frame_count: 72,
                parent_take_id: None,
                repair_id: None,
                recipe: None,
                quality_tier: Some(QualityTier::Standard),
                first_frame_sha256: None,
            },
            Take {
                id: "tk_s3_base".into(),
                shot_id: "sh_03".into(),
                origin: TakeOrigin::Imported,
                video: ref_s3,
                in_frame: 0,
                frame_count: 48,
                parent_take_id: None,
                repair_id: None,
                recipe: None,
                quality_tier: Some(QualityTier::Standard),
                first_frame_sha256: None,
            },
        ],
        repairs: Vec::new(),
        sets: Vec::new(),
        objects: Vec::new(),
    };
    let hist = ProjectHistoryV4::new();
    save_v4_workspace_pair(&ws, &proj, &hist).expect("save workspace");
    ws
}

#[test]
fn v10_waveform_drag_range_remark_and_live_lico_reply_hot_reload() {
    let _guard = env_lock();
    let ws = build_v10_watch_workspace("drag_lico");

    // Mock Lico executable script (never contacts real Lico or live GPU)
    let captured_stdin = ws.join("mock_lico_stdin.txt");
    let mock_lico = ws.join("mock_lico.sh");
    let script = format!(
        "#!/bin/sh\ncat > '{}'\nprintf '{{\"request_id\":\"rem_0001\",\"answer\":\"Fixed sunlight warmth on sh_02\"}}\\n'\n",
        captured_stdin.display()
    );
    write_executable(&mock_lico, &script);
    let _env_guard = LicoBinEnvGuard::set(mock_lico.to_str().expect("mock path utf8"));

    let mut state = WorkbenchState::load_workspace_with_lang(Some(&ws), Some("en"));
    state.use_null_audio_backend();
    assert_eq!(state.active_tab, WorkbenchTab::Main);

    // Configure Lico session via bottom bar LicoSessionInput + Blur (saves to vcue_remarks.json)
    state.apply_action(Action::FocusTextInput(TextInputTarget::LicoSessionInput));
    state.apply_action(Action::CommitText("mock-director-agent".to_string()));
    state.apply_action(Action::BlurTextInput);
    state.wait_for_background_jobs();
    assert_eq!(
        state.remarks.lico_session.as_deref(),
        Some("mock-director-agent")
    );
    assert_eq!(
        get_remarks_lico_session(&ws).expect("get_remarks_lico_session"),
        Some("mock-director-agent".to_string())
    );

    // Drag across waveform on sh_02 (global 60..95 == sh_02 local 12..47; pass reversed to test ordering)
    state.apply_action(Action::SetReviewGlobalRange(95, 60));
    assert_eq!(
        state.review.review_loop_mode,
        ReviewLoopMode::Range {
            start_global: 60,
            end_global: 95,
        }
    );
    assert_eq!(state.review.review_range_start, Some(60));
    assert_eq!(state.review.review_range_end, Some(95));
    assert_eq!(state.selected_shot, 1);
    assert_eq!(state.playhead_frame, 12);
    assert_eq!(state.current_global_frame(), 60);

    // Submit remark -> saved locally first with full range + video_path, then async Lico send
    state.apply_action(Action::FocusTextInput(TextInputTarget::RemarkInput));
    state.apply_action(Action::CommitText(
        "Boost golden rim light across this cloud break".to_string(),
    ));
    state.apply_action(Action::SubmitRemark);
    assert!(state.remarks.input_text.is_empty());

    // Immediately verify local persistence of range & video_path context
    let store_now = load_remarks(&ws).expect("load remarks immediately");
    assert_eq!(store_now.remarks.len(), 1);
    let r0 = &store_now.remarks[0];
    assert_eq!(r0.context.shot_id.as_deref(), Some("sh_02"));
    assert_eq!(r0.context.range_start_frame, Some(12));
    assert_eq!(r0.context.range_end_frame, Some(47));
    assert_eq!(r0.context.range_start_global, Some(60));
    assert_eq!(r0.context.range_end_global, Some(95));
    assert_eq!(
        r0.context.video_path.as_deref(),
        Some("media/takes/sh_02_base.mp4")
    );
    assert_eq!(r0.context.chapter_time_sec, Some(2.5));

    // Wait for background Lico thread reply to hot-reload automatically via poll_external_disk_changes()
    let deadline = Instant::now() + Duration::from_secs(5);
    let mut got_reply = false;
    while Instant::now() < deadline {
        if state.poll_external_disk_changes() {
            if state
                .remarks
                .items
                .first()
                .and_then(|r| r.reply.as_deref())
                == Some("Fixed sunlight warmth on sh_02")
            {
                got_reply = true;
                break;
            }
        }
        thread::sleep(Duration::from_millis(25));
    }
    assert!(
        got_reply,
        "expected background Lico reply via poll_external_disk_changes(); items={:?}",
        state.remarks.items
    );
    assert_eq!(
        state.remarks.items[0].lico_status.as_deref(),
        Some("replied")
    );

    let sent_body = fs::read_to_string(&captured_stdin).expect("read captured lico stdin");
    assert!(sent_body.contains("Shot: sh_02"), "stdin missing shot: {sent_body}");
    assert!(
        sent_body.contains("Frame Range: f12..f47"),
        "stdin missing range: {sent_body}"
    );
    assert!(
        sent_body.contains("Video: media/takes/sh_02_base.mp4"),
        "stdin missing video_path: {sent_body}"
    );

    // Internal save should update recorded stamp so next poll does NOT self-reload
    state.apply_action(Action::SaveTimeline);
    assert!(
        !state.poll_external_disk_changes(),
        "internal save should not trigger external hot-reload"
    );
}

#[test]
fn v10_external_import_take_hot_reload_preserves_position_and_watch_again_jumps() {
    let _env_read = crate::common::env_read_guard();
    let ws = build_v10_watch_workspace("import_reload");
    let mut state = WorkbenchState::load_workspace_with_lang(Some(&ws), Some("en"));
    state.use_null_audio_backend();

    // 1. Select range on sh_02 (global 58..92 -> sh_02 local 10..44) and submit remark
    state.apply_action(Action::SetReviewGlobalRange(58, 92));
    state.apply_action(Action::FocusTextInput(TextInputTarget::RemarkInput));
    state.apply_action(Action::CommitText("Smooth camera drift in f10~f44".to_string()));
    state.apply_action(Action::SubmitRemark);
    assert_eq!(state.remarks.items.len(), 1);

    // 2. User moves on to watch sh_03 at local frame 22
    state.apply_action(Action::ClearReviewRange);
    state.apply_action(Action::SelectShot(2));
    state.apply_action(Action::ScrubFrame(22));
    assert_eq!(state.current_shot().map(|s| s.id.as_str()), Some("sh_03"));
    assert_eq!(state.playhead_frame, 22);

    // 3. External CLI imports a replacement take for sh_02 -> updates vcue_project.json (V16 #5: does NOT auto-set fixed_watch_again)
    let new_take_src = ws.join("external_sh_02_fixed.mp4");
    make_mp4(&new_take_src, 72, 99, "sh_02_fixed");
    let import_item =
        import_take_for_shot(&ws, "sh_02", &new_take_src, true).expect("import_take_for_shot");
    assert_eq!(import_item.shot_id, "sh_02");
    assert_eq!(import_item.remarks_marked_fixed, 0);

    // 4. Zero-refresh hot-reload picks up new take while preserving current (sh_03, frame 22)
    let reloaded = state.poll_external_disk_changes();
    assert!(reloaded, "poll_external_disk_changes must detect external import-take");
    assert_eq!(
        state.project.shot("sh_02").and_then(|s| s.selected_take_id.as_deref()),
        Some(import_item.take_id.as_str())
    );
    assert_eq!(
        state.current_shot().map(|s| s.id.as_str()),
        Some("sh_03"),
        "hot-reload must preserve current shot_id"
    );
    assert_eq!(
        state.playhead_frame, 22,
        "hot-reload must preserve current playhead_frame"
    );
    assert_eq!(state.active_tab, WorkbenchTab::Main);
    assert_eq!(state.remarks.items[0].fixed_watch_again, None);
    assert!(
        state.status_line.contains("sh_03"),
        "expected v0.reloaded_external status mentioning kept shot, got: {}",
        state.status_line
    );

    // 5. Switch away to Plan tab, open Remarks drawer -> old take remark moved to Prior Version filter (5)
    state.apply_action(Action::SelectTab(WorkbenchTab::Chapter as usize));
    state.apply_action(Action::ToggleRemarksDrawer);
    assert!(state.remarks.show_drawer);
    state.apply_action(Action::SetRemarksBoardFilter(5));

    let mut controls = Controls::default();
    let mut fs_ctx = crate::common::font_system();
    let mut swash = SwashCache::new();
    let mut buf = vec![0u32; 1280 * 760];
    render_to_buffer(&state, &mut controls, &mut fs_ctx, &mut swash, &mut buf, 1280, 760);
    assert!(
        controls
            .hits
            .iter()
            .any(|h| h.action == Action::WatchRemarkRange(0)),
        "expected clickable WatchRemarkRange(0) button in Remarks drawer"
    );

    // 6. Click "Fixed - Watch again" -> jumps directly to 0. Watch, sh_02, range 58..92, closes drawer!
    state.apply_action(Action::WatchRemarkRange(0));
    assert_eq!(state.active_tab, WorkbenchTab::Main);
    assert!(!state.remarks.show_drawer);
    assert_eq!(state.current_shot().map(|s| s.id.as_str()), Some("sh_02"));
    assert_eq!(
        state.review.review_loop_mode,
        ReviewLoopMode::Range {
            start_global: 58,
            end_global: 92,
        }
    );
    assert_eq!(state.current_global_frame(), 58);
    assert_eq!(state.playhead_frame, 10);
}

#[test]
fn v10_watch_range_highlight_and_fixed_drawer_png_under_100_mib() {
    let _guard = env_lock();
    let ws = build_v10_watch_workspace("render_rss");
    let mut state = WorkbenchState::load_workspace_with_lang(Some(&ws), Some("en"));
    state.use_null_audio_backend();

    // Drag range on sh_01 (global 10..42) and add a remark that has reply + fixed_watch_again = true
    state.apply_action(Action::SetReviewGlobalRange(10, 42));
    state.apply_action(Action::FocusTextInput(TextInputTarget::RemarkInput));
    state.apply_action(Action::CommitText("Brighten horizon mist in f10~f42".to_string()));
    state.apply_action(Action::SubmitRemark);

    reply_remark(
        &ws,
        "rem_0001",
        "Re-rendered sh_01 with warmer mist pass",
        RemarkStatus::Done,
    )
    .expect("reply_remark");
    assert!(state.poll_external_disk_changes());
    assert_eq!(state.remarks.items[0].fixed_watch_again, Some(true));

    // Verify LicoSessionInput + cyan waveform highlight render cleanly on V0 Watch
    let mut controls = Controls::default();
    let mut fs_ctx = crate::common::font_system();
    let mut swash = SwashCache::new();
    let mut buf = vec![0u32; 1280 * 760];
    render_to_buffer(&state, &mut controls, &mut fs_ctx, &mut swash, &mut buf, 1280, 760);
    assert!(controls
        .hits
        .iter()
        .any(|h| h.action == Action::FocusTextInput(TextInputTarget::LicoSessionInput)));
    let has_cyan_edge = buf.iter().any(|&px| px == 0xFF38_BDF8);
    assert!(has_cyan_edge, "expected translucent cyan/blue range border on V0 waveform");

    let watch_png = ws.join("v10_watch_range_en.png");
    let rep_watch = render_frame_to_png(&mut state, 1280, 760, &watch_png)
        .expect("render V0 watch with range highlight");
    assert!(watch_png.is_file());
    assert!(
        rep_watch.rss_mib <= 100.0,
        "V0 Watch range RSS {:.2} MiB > 100 MiB",
        rep_watch.rss_mib
    );

    // Open Remarks drawer and render EN + KO offscreen PNGs with "Fixed - Watch again" visible
    state.apply_action(Action::ToggleRemarksDrawer);
    assert!(state.remarks.show_drawer);
    render_to_buffer(&state, &mut controls, &mut fs_ctx, &mut swash, &mut buf, 1280, 760);
    assert!(
        controls
            .hits
            .iter()
            .any(|h| h.action == Action::WatchRemarkRange(0)),
        "expected Fixed - Watch again button in open drawer"
    );

    let drawer_en = ws.join("v10_watch_drawer_en.png");
    let rep_en = render_frame_to_png(&mut state, 1280, 760, &drawer_en)
        .expect("render EN remarks drawer");
    assert!(drawer_en.is_file());
    assert!(
        rep_en.rss_mib <= 100.0,
        "EN Remarks drawer RSS {:.2} MiB > 100 MiB",
        rep_en.rss_mib
    );

    state.apply_action(Action::CycleLanguage);
    let drawer_ko = ws.join("v10_watch_drawer_ko.png");
    let rep_ko = render_frame_to_png(&mut state, 1280, 760, &drawer_ko)
        .expect("render KO remarks drawer");
    assert!(drawer_ko.is_file());
    assert!(
        rep_ko.rss_mib <= 100.0,
        "KO Remarks drawer RSS {:.2} MiB > 100 MiB",
        rep_ko.rss_mib
    );
}
