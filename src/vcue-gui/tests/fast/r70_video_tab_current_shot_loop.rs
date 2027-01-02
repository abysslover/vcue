//! R70 (VCUE v0.0.59) regression tests for Video Tab (`5. Video`) Current-Shot Loop by default:
//! 1. Switching from `0. Watch` (`ReviewLoopMode::Chapter`) to `5. Video` automatically activates
//!    `ReviewLoopMode::CurrentShot`; playing past the end of the shot wraps seamlessly back to
//!    frame 0 of the SAME shot across multiple full loop revolutions (`selected_shot` NEVER
//!    advances to the next shot).
//! 2. Switching back from `5. Video` to `0. Watch` restores `ReviewLoopMode::Chapter`, and
//!    preserves Watch's `ReviewLoopMode::Range` (including through intermediate non-video tabs).
//! 3. Launching directly on `5. Video` (`--tab 5`, both sync `load_workspace_with_lang` /
//!    `demo_with_lang` AND async `new_loading_workspace` -> `poll_background_tasks`) starts in
//!    `ReviewLoopMode::CurrentShot`; explicit `SetReviewLoopMode(0)` inside Video tab still works
//!    when requested, and re-entering Video tab defaults back to `CurrentShot`.
//! 4. Switching shots (`SelectShot`) or previewing/selecting another version (`PreviewShotTake` /
//!    `SelectTake`) in `5. Video` continues looping the newly selected shot without jumping to
//!    adjacent shots, and clearing a temporary Range in Video tab returns to `CurrentShot`.

use std::env;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::thread;
use std::time::{Duration, Instant};
use vcue_audio::{write_wav_pcm16, WavAudio};
use vcue_core::{save_v4_workspace_pair, ReviewLoopMode};
use vcue_gui::{render_frame_to_png, WorkbenchState, WorkbenchTab};
use vcue_gui_primitives::controls::Action;
use vcue_model::{
    Chapter, FileRef, Line, ProjectHistoryV4, ProjectV4, QualityTier, Shot, ShotLineRef, Take,
    TakeOrigin, SCHEMA_PROJECT_V4,
};

static NEXT_ID: AtomicU64 = AtomicU64::new(1);

fn temp_ws(tag: &str) -> PathBuf {
    let n = NEXT_ID.fetch_add(1, Ordering::Relaxed);
    let base = env::var_os("TMPDIR")
        .map(PathBuf::from)
        .unwrap_or_else(env::temp_dir);
    let dir = base.join(format!("vcue_r70_{tag}_{}_{n}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).expect("mkdir temp_ws");
    dir
}

fn build_multi_shot_workspace(ws: &Path, shot_durations: &[u32]) {
    let mut shot_ids = Vec::with_capacity(shot_durations.len());
    let mut shots = Vec::with_capacity(shot_durations.len());
    let mut takes = Vec::new();

    for (idx, &dur) in shot_durations.iter().enumerate() {
        let sid = format!("sh_{:02}", idx + 1);
        let t1 = format!("tk_{sid}_v1");
        let t2 = format!("tk_{sid}_v2");
        shot_ids.push(sid.clone());
        shots.push(Shot {
            id: sid.clone(),
            title: format!("Shot {}", idx + 1),
            direction: format!("Direction for {sid}"),
            duration_frames: dur,
            lines: Vec::new(),
            sheet_ids: Vec::new(),
            selected_take_id: Some(t1.clone()),
            approved_take_id: None,
            quality_tier: QualityTier::Standard,
            blocking: None,
            first_frames: Vec::new(),
            selected_first_frame_id: None,
            approved_first_frame_id: None,
            no_first_frame: true,
            part_label: None,
            act_label: None,
        });
        for tid in [t1, t2] {
            takes.push(Take {
                id: tid.clone(),
                shot_id: sid.clone(),
                origin: TakeOrigin::Generated,
                quality_tier: Some(QualityTier::Standard),
                video: FileRef {
                    path: format!("media/takes/{tid}.mp4"),
                    sha256: format!("sha_{tid}"),
                },
                in_frame: 0,
                frame_count: dur,
                parent_take_id: None,
                repair_id: None,
                recipe: None,
                first_frame_sha256: None,
            });
        }
    }

    let proj = ProjectV4 {
        schema: SCHEMA_PROJECT_V4.to_string(),
        chapter: Chapter {
            schema: "vcue.chapter/v4".to_string(),
            id: "ch_r70".to_string(),
            title: "R70 Video Tab Current-Shot Loop".to_string(),
            fps: 24,
            width: 1280,
            height: 720,
            shot_ids,
            bgm_regions: Vec::new(),
            bgm_candidates: Vec::new(),
            selected_bgm_candidate_id: None,
            script: Vec::new(),
            bgm_mix: None,
            bgm_dips: Vec::new(),
        },
        sheets: Vec::new(),
        sets: Vec::new(),
        objects: Vec::new(),
        lines: Vec::new(),
        shots,
        takes,
        repairs: Vec::new(),
    };
    let hist = ProjectHistoryV4::new();
    save_v4_workspace_pair(ws, &proj, &hist).expect("save r70 workspace");
}

fn wait_until_loaded(state: &mut WorkbenchState) {
    let deadline = Instant::now() + Duration::from_secs(5);
    while Instant::now() < deadline {
        state.poll_background_tasks();
        if !state.is_startup_loading() && state.project_loaded {
            return;
        }
        thread::sleep(Duration::from_millis(5));
    }
    panic!("workspace did not finish async startup load within 5s");
}

#[test]
fn r70_entering_video_tab_loops_current_shot_across_multiple_revolutions() {
    let _env_read = crate::common::env_read_guard();
    let ws = temp_ws("enter_video_loop");
    build_multi_shot_workspace(&ws, &[24, 30, 18]);

    let mut state = WorkbenchState::load_workspace_with_lang(Some(&ws), Some("ko"));
    state.use_null_audio_backend();
    assert_eq!(state.active_tab, WorkbenchTab::Main);
    assert_eq!(state.review.review_loop_mode, ReviewLoopMode::Chapter);

    // Move to middle shot (#1, 30 frames, global 24..53) in Watch, then enter 5. Video.
    state.apply_action(Action::SelectShot(1));
    assert_eq!(state.selected_shot, 1);
    state.apply_action(Action::SelectTab(WorkbenchTab::Video as usize));
    assert_eq!(state.active_tab, WorkbenchTab::Video);
    assert_eq!(
        state.review.review_loop_mode,
        ReviewLoopMode::CurrentShot,
        "entering 5. Video must automatically activate ReviewLoopMode::CurrentShot"
    );
    assert_eq!(state.review.watch_loop_mode, ReviewLoopMode::Chapter);
    assert!(!state.v0.chapter_audio_loaded);

    // Press Play and tick through 3.5 full revolutions of shot #1 (30f * 3.5 = 105 frames).
    state.apply_action(Action::TogglePlay);
    assert!(state.playing);

    let dt_ms = 1000.0 / 24.0;
    let mut prev_local = state.playhead_frame;
    let mut wraps = 0u32;
    let mut max_seen_local = 0u32;

    for tick in 0..105 {
        state.tick_playback(dt_ms);
        assert!(
            state.playing,
            "CurrentShot loop must keep playing continuously (stopped at tick {tick})"
        );
        assert_eq!(
            state.selected_shot, 1,
            "selected_shot MUST NEVER advance out of current shot in 5. Video (tick {tick})"
        );
        assert!(
            state.playhead_frame < 30,
            "local playhead {} must remain inside shot #1 (0..30)",
            state.playhead_frame
        );
        max_seen_local = max_seen_local.max(state.playhead_frame);
        if state.playhead_frame < prev_local {
            assert_eq!(
                state.playhead_frame, 0,
                "CurrentShot wrap must land cleanly on local frame 0"
            );
            wraps += 1;
        }
        prev_local = state.playhead_frame;
    }

    assert!(
        wraps >= 3,
        "expected >= 3 full CurrentShot loop revolutions in 105 ticks of 30f shot, got {wraps}"
    );
    assert_eq!(max_seen_local, 29, "loop must traverse up to last frame (dur - 1)");
    assert!(!state.v0.chapter_audio_loaded);

    let _ = fs::remove_dir_all(&ws);
}

#[test]
fn r70_returning_to_watch_restores_chapter_and_range_loop_modes() {
    let _env_read = crate::common::env_read_guard();
    let ws = temp_ws("restore_watch_mode");
    build_multi_shot_workspace(&ws, &[24, 24, 24]);

    let mut state = WorkbenchState::load_workspace_with_lang(Some(&ws), Some("ko"));
    state.use_null_audio_backend();
    assert_eq!(state.active_tab, WorkbenchTab::Main);
    assert_eq!(state.review.review_loop_mode, ReviewLoopMode::Chapter);

    // 1. Watch (Chapter) -> Video (CurrentShot) -> Watch (Chapter restored).
    state.apply_action(Action::SelectTab(WorkbenchTab::Video as usize));
    assert_eq!(state.review.review_loop_mode, ReviewLoopMode::CurrentShot);

    state.apply_action(Action::SelectTab(WorkbenchTab::Main as usize));
    assert_eq!(state.active_tab, WorkbenchTab::Main);
    assert_eq!(
        state.review.review_loop_mode,
        ReviewLoopMode::Chapter,
        "returning to 0. Watch must restore Chapter loop mode"
    );

    // Verify Watch in Chapter mode still advances across shots cleanly.
    state.apply_action(Action::SelectShot(0));
    state.apply_action(Action::TogglePlay);
    let dt_ms = 1000.0 / 24.0;
    for _ in 0..30 {
        state.tick_playback(dt_ms);
    }
    assert_eq!(
        state.selected_shot, 1,
        "0. Watch must still advance continuously into Shot #1"
    );
    state.apply_action(Action::TogglePlay);

    // 2. Watch (Range 10..40) -> Video (CurrentShot, clean without Watch range) -> Plan -> Watch (Range 10..40 restored!).
    state.apply_action(Action::SetReviewGlobalRange(10, 40));
    assert_eq!(
        state.review.review_loop_mode,
        ReviewLoopMode::Range {
            start_global: 10,
            end_global: 40,
        }
    );
    assert_eq!(state.active_review_range(), Some((10, 40)));

    state.apply_action(Action::SelectTab(WorkbenchTab::Video as usize));
    assert_eq!(state.review.review_loop_mode, ReviewLoopMode::CurrentShot);
    assert_eq!(
        state.active_review_range(),
        None,
        "entering 5. Video must not display stale Watch range overlay"
    );

    // Visit another non-video tab (1. Plan) before returning to 0. Watch.
    // Also verify `render_frame_to_png` on 5. Video never clobbers Watch's saved Range mode!
    let out_png = ws.join("video_range_check.png");
    render_frame_to_png(&mut state, 800, 500, &out_png).expect("render video tab png");
    assert!(out_png.is_file());
    assert_eq!(
        state.review.watch_loop_mode,
        ReviewLoopMode::Range {
            start_global: 10,
            end_global: 40,
        },
        "render_frame_to_png on 5. Video must never clobber Watch's saved Range mode"
    );

    state.apply_action(Action::SelectTab(WorkbenchTab::Chapter as usize));
    state.apply_action(Action::SelectTab(WorkbenchTab::Main as usize));
    assert_eq!(state.active_tab, WorkbenchTab::Main);
    assert_eq!(
        state.review.review_loop_mode,
        ReviewLoopMode::Range {
            start_global: 10,
            end_global: 40,
        },
        "returning to 0. Watch must preserve its prior Range mode"
    );
    assert_eq!(state.active_review_range(), Some((10, 40)));

    let _ = fs::remove_dir_all(&ws);
}

#[test]
fn r70_launch_tab_5_sync_and_async_default_to_current_shot_with_explicit_override() {
    let _env_read = crate::common::env_read_guard();
    let ws = temp_ws("launch_tab5");
    build_multi_shot_workspace(&ws, &[16, 16, 16]);

    // 1. Sync workspace launch with --tab 5 (`set_initial_tab(WorkbenchTab::Video)`).
    let mut sync_state = WorkbenchState::load_workspace_with_lang(Some(&ws), Some("ko"));
    sync_state.use_null_audio_backend();
    sync_state.set_initial_tab(WorkbenchTab::Video);
    assert_eq!(sync_state.active_tab, WorkbenchTab::Video);
    assert_eq!(sync_state.review.review_loop_mode, ReviewLoopMode::CurrentShot);

    // Explicit SetReviewLoopMode(0) inside Video tab works and advances across shots when requested.
    sync_state.apply_action(Action::SetReviewLoopMode(0));
    assert_eq!(sync_state.review.review_loop_mode, ReviewLoopMode::Chapter);
    sync_state.apply_action(Action::SelectShot(0));
    sync_state.apply_action(Action::TogglePlay);
    let dt_ms = 1000.0 / 24.0;
    for _ in 0..20 {
        sync_state.tick_playback(dt_ms);
    }
    assert_eq!(
        sync_state.selected_shot, 1,
        "explicit SetReviewLoopMode(0) inside 5. Video must allow cross-shot playback"
    );
    sync_state.apply_action(Action::TogglePlay);

    // Leaving and re-entering 5. Video defaults back to CurrentShot.
    sync_state.apply_action(Action::SelectTab(WorkbenchTab::Chapter as usize));
    sync_state.apply_action(Action::SelectTab(WorkbenchTab::Video as usize));
    assert_eq!(
        sync_state.review.review_loop_mode,
        ReviewLoopMode::CurrentShot,
        "re-entering 5. Video must default back to CurrentShot"
    );

    // 2. Sync demo launch with --tab 5.
    let mut demo_state = WorkbenchState::demo_with_lang(Some(&ws), Some("ko"));
    demo_state.set_initial_tab(WorkbenchTab::Video);
    assert_eq!(demo_state.active_tab, WorkbenchTab::Video);
    assert_eq!(demo_state.review.review_loop_mode, ReviewLoopMode::CurrentShot);

    // 3. Async non-blocking startup (`new_loading_workspace` + `--tab 5`) preserves Video tab & CurrentShot!
    let mut async_state = WorkbenchState::new_loading_workspace(Some(&ws), Some("ko"));
    async_state.use_null_audio_backend();
    async_state.set_initial_tab(WorkbenchTab::Video);
    wait_until_loaded(&mut async_state);
    assert_eq!(
        async_state.active_tab,
        WorkbenchTab::Video,
        "async startup with --tab 5 must land on WorkbenchTab::Video"
    );
    assert_eq!(
        async_state.review.review_loop_mode,
        ReviewLoopMode::CurrentShot,
        "async startup with --tab 5 must start in ReviewLoopMode::CurrentShot"
    );

    // Also verify direct `state.active_tab = WorkbenchTab::Video` (as done by CLI main.rs) before async load finishes!
    let mut cli_async = WorkbenchState::new_loading_workspace(Some(&ws), Some("ko"));
    cli_async.use_null_audio_backend();
    cli_async.active_tab = WorkbenchTab::Video;
    wait_until_loaded(&mut cli_async);
    assert_eq!(cli_async.active_tab, WorkbenchTab::Video);
    assert_eq!(cli_async.review.review_loop_mode, ReviewLoopMode::CurrentShot);

    let _ = fs::remove_dir_all(&ws);
}

#[test]
fn r70_shot_switch_and_version_preview_in_video_tab_keep_looping_current_shot() {
    let _env_read = crate::common::env_read_guard();
    let ws = temp_ws("shot_and_version_loop");
    build_multi_shot_workspace(&ws, &[20, 15, 25]);

    let mut state = WorkbenchState::load_workspace_with_lang(Some(&ws), Some("ko"));
    state.use_null_audio_backend();
    state.apply_action(Action::SelectTab(WorkbenchTab::Video as usize));
    assert_eq!(state.review.review_loop_mode, ReviewLoopMode::CurrentShot);

    let dt_ms = 1000.0 / 24.0;

    // 1. Select shot #2 (25 frames) and play for 2.5 revolutions -> never jumps to shot #0 or #1.
    state.apply_action(Action::SelectShot(2));
    assert_eq!(state.selected_shot, 2);
    assert_eq!(state.review.review_loop_mode, ReviewLoopMode::CurrentShot);
    state.apply_action(Action::TogglePlay);

    let mut wraps = 0u32;
    let mut prev = state.playhead_frame;
    for _ in 0..65 {
        state.tick_playback(dt_ms);
        assert_eq!(state.selected_shot, 2, "must remain locked on shot #2");
        if state.playhead_frame < prev {
            wraps += 1;
        }
        prev = state.playhead_frame;
    }
    assert!(wraps >= 2, "expected >= 2 loop wraps on shot #2, got {wraps}");

    // 2. Preview another take (`PreviewShotTake`) on shot #1 (15 frames) -> stays in CurrentShot and loops!
    state.apply_action(Action::SelectShot(1));
    assert_eq!(state.selected_shot, 1);
    state.apply_action(Action::PreviewShotTake("tk_sh_02_v2".to_string()));
    assert_eq!(state.review.review_loop_mode, ReviewLoopMode::CurrentShot);
    assert_eq!(state.compare_take_id.as_deref(), Some("tk_sh_02_v2"));
    assert!(state.playing);

    let mut ver_wraps = 0u32;
    let mut vprev = state.playhead_frame;
    for _ in 0..45 {
        state.tick_playback(dt_ms);
        assert_eq!(
            state.selected_shot, 1,
            "PreviewShotTake in 5. Video must never advance past shot #1"
        );
        assert_eq!(
            state.compare_take_id.as_deref(),
            Some("tk_sh_02_v2"),
            "looping must preserve the previewed version"
        );
        if state.playhead_frame < vprev {
            ver_wraps += 1;
        }
        vprev = state.playhead_frame;
    }
    assert!(
        ver_wraps >= 2,
        "expected >= 2 loop wraps while previewing tk_sh_02_v2, got {ver_wraps}"
    );

    // 3. SelectTake keeps CurrentShot looping on shot #1.
    state.apply_action(Action::SelectTake("tk_sh_02_v2".to_string()));
    assert_eq!(state.review.review_loop_mode, ReviewLoopMode::CurrentShot);
    for _ in 0..35 {
        state.tick_playback(dt_ms);
        assert_eq!(state.selected_shot, 1);
    }

    // 4. Setting a temporary Range inside 5. Video and clearing it returns to CurrentShot (not Chapter).
    state.apply_action(Action::TogglePlay);
    state.apply_action(Action::SetReviewRangeIn);
    state.apply_action(Action::StepFrame(4));
    state.apply_action(Action::SetReviewRangeOut);
    assert!(matches!(
        state.review.review_loop_mode,
        ReviewLoopMode::Range { .. }
    ));
    state.apply_action(Action::ClearReviewRange);
    assert_eq!(
        state.review.review_loop_mode,
        ReviewLoopMode::CurrentShot,
        "clearing a temporary Range in 5. Video must return to CurrentShot"
    );

    let _ = fs::remove_dir_all(&ws);
}

#[test]
fn r70_mid_shot_play_in_video_tab_uses_native_audio_loop_range_without_eof_stall() {
    let _env_read = crate::common::env_read_guard();
    let ws = temp_ws("mid_shot_audio_loop");
    let audio_rel = "audio/l1.wav";
    let audio_abs = ws.join(audio_rel);
    fs::create_dir_all(audio_abs.parent().unwrap()).expect("mkdir audio");
    write_wav_pcm16(
        &audio_abs,
        &WavAudio {
            sample_rate: 48_000,
            channels: 1,
            samples: vec![0.25f32; 48_000],
        },
    )
    .expect("write wav");
    let audio_ref = FileRef::from_file(&audio_abs, audio_rel).expect("hash wav");

    let proj = ProjectV4 {
        schema: SCHEMA_PROJECT_V4.to_string(),
        chapter: Chapter {
            schema: "vcue.chapter/v4".to_string(),
            id: "ch_r70_aud".to_string(),
            title: "R70 Mid-Shot Audio Loop".to_string(),
            fps: 24,
            width: 1280,
            height: 720,
            shot_ids: vec!["sh_01".to_string(), "sh_02".to_string()],
            bgm_regions: Vec::new(),
            bgm_candidates: Vec::new(),
            selected_bgm_candidate_id: None,
            script: Vec::new(),
            bgm_mix: None,
            bgm_dips: Vec::new(),
        },
        sheets: Vec::new(),
        sets: Vec::new(),
        objects: Vec::new(),
        lines: vec![Line {
            id: "l1".to_string(),
            speaker: "Narrator".to_string(),
            text: "Test voice line".to_string(),
            audio: Some(audio_ref),
            subtitle_only: false,
            tts_text: None,
            voice_id: String::new(),
            audio_text_sha256: None,
        }],
        shots: vec![
            Shot {
                id: "sh_01".to_string(),
                title: "Shot 1".to_string(),
                direction: "Audible shot".to_string(),
                duration_frames: 24,
                lines: vec![ShotLineRef {
                    line_id: "l1".to_string(),
                    offset_frames: 0,
                }],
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
            },
            Shot {
                id: "sh_02".to_string(),
                title: "Shot 2".to_string(),
                direction: "Second shot".to_string(),
                duration_frames: 24,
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
                part_label: None,
                act_label: None,
            },
        ],
        takes: Vec::new(),
        repairs: Vec::new(),
    };
    save_v4_workspace_pair(&ws, &proj, &ProjectHistoryV4::new()).expect("save ws");

    let mut state = WorkbenchState::load_workspace_with_lang(Some(&ws), Some("ko"));
    state.use_null_audio_backend();
    state.apply_action(Action::SelectTab(WorkbenchTab::Video as usize));
    assert_eq!(state.review.review_loop_mode, ReviewLoopMode::CurrentShot);

    // Scrub mid-shot (frame 10 of 24) and start playback -> must arm native audio loop [0, 24)
    // anchored at frame 10 (never linear play_from_frame which stalls at EOF!).
    state.apply_action(Action::ScrubFrame(10));
    assert_eq!(state.playhead_frame, 10);
    state.apply_action(Action::TogglePlay);
    assert!(state.playing);
    assert!(!state.v0.chapter_audio_loaded);
    assert_eq!(
        state
            .audio_player
            .loaded_wav_path()
            .and_then(|p| p.file_name())
            .and_then(|n| n.to_str()),
        Some("shot_sh_01_mix.wav")
    );
    let ast = state.audio_player.state();
    assert!(ast.is_playing);
    assert_eq!(
        ast.loop_range,
        Some((0, 24)),
        "mid-shot CurrentShot play must configure native loop_range (0, dur) to avoid EOF drain stall"
    );
    assert!(
        ast.current_frame >= 10 && ast.current_frame < 24,
        "mid-shot play must start near frame 10, got {}",
        ast.current_frame
    );

    let _ = fs::remove_dir_all(&ws);
}
