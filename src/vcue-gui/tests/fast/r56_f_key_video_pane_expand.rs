//! R56 (v0.0.47) regression tests for in-window `F` video pane expansion:
//! 1. `F` maps to `Action::ToggleVideoExpand` (never resizes/maximizes the OS window).
//! 2. On video-bearing tabs (`0. Watch` and `5. Video`), `F` expands ONLY the video pane
//!    inside the existing window, hides side panels/lists/waveform, and preserves aspect ratio.
//! 3. `F` again or `Esc` restores the exact previous layout WITHOUT altering playback state,
//!    playhead position, selected shot, or BGM state.
//! 4. Expanded mode supports Space (play/pause), frame step, range loop (`[`/`]`), and
//!    leaving remarks with shot + frame + range context; typing `f`/`F` in a focused text
//!    box inserts characters and never toggles expansion.

use cosmic_text::SwashCache;
use std::env;
use std::fs;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use vcue_core::{save_v4_workspace_pair, ReviewLoopMode};
use vcue_gui::{
    map_mouse_wheel_action, map_non_text_shortcut_key, render_to_buffer, WorkbenchState,
    WorkbenchTab,
};
use vcue_gui_primitives::controls::{Action, Controls, FilePickerKind, Rect, TextInputTarget};
use vcue_model::{
    Chapter, FileRef, ProjectHistoryV4, ProjectV4, QualityTier, Shot, Take, TakeOrigin,
    SCHEMA_PROJECT_V4,
};
use vcue_splice::{synthesize_shot_mp4, RgbFrame, SynthTierStyle, SynthVisualSpec};
use winit::keyboard::{Key, KeyCode, NamedKey, PhysicalKey};

static NEXT_ID: AtomicU64 = AtomicU64::new(1);

fn temp_ws(tag: &str) -> PathBuf {
    let n = NEXT_ID.fetch_add(1, Ordering::Relaxed);
    let base = env::var_os("TMPDIR")
        .map(PathBuf::from)
        .unwrap_or_else(env::temp_dir);
    let dir = base.join(format!("vcue_r56_{tag}_{}_{n}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).expect("mkdir temp_ws");
    dir
}

fn build_two_shot_workspace(ws: &PathBuf) {
    let media_dir = ws.join("media");
    fs::create_dir_all(&media_dir).expect("mkdir media");
    let mp4_1 = media_dir.join("sh01.mp4");
    let mp4_2 = media_dir.join("sh02.mp4");
    synthesize_shot_mp4(
        &mp4_1,
        &SynthVisualSpec::new(320, 180, 24, 36, 11, SynthTierStyle::Standard, "Shot 1"),
    )
    .expect("synth sh01");
    synthesize_shot_mp4(
        &mp4_2,
        &SynthVisualSpec::new(320, 180, 24, 36, 22, SynthTierStyle::Standard, "Shot 2"),
    )
    .expect("synth sh02");

    let f1 = FileRef::from_file(&mp4_1, "media/sh01.mp4").expect("hash sh01");
    let f2 = FileRef::from_file(&mp4_2, "media/sh02.mp4").expect("hash sh02");

    let proj = ProjectV4 {
        schema: SCHEMA_PROJECT_V4.to_string(),
        chapter: Chapter {
            schema: "vcue.chapter/v4".to_string(),
            id: "ch09".to_string(),
            title: "Chapter 9".to_string(),
            fps: 24,
            width: 320,
            height: 180,
            shot_ids: vec!["sh_01".to_string(), "sh_02".to_string()],
            bgm_regions: Vec::new(),
            bgm_candidates: Vec::new(),
            selected_bgm_candidate_id: None,
            script: Vec::new(),
            bgm_mix: None,
            bgm_dips: Vec::new(),
        },
        sheets: Vec::new(),
        lines: Vec::new(),
        shots: vec![
            Shot {
                id: "sh_01".to_string(),
                title: "Opening".to_string(),
                direction: "Wide shot of valley".to_string(),
                duration_frames: 36,
                lines: Vec::new(),
                sheet_ids: Vec::new(),
                selected_take_id: Some("tk_01".to_string()),
                approved_take_id: None,
                quality_tier: QualityTier::Standard,
                blocking: None,
                first_frames: Vec::new(),
                selected_first_frame_id: None,
                approved_first_frame_id: None,
                no_first_frame: true,
                part_label: None,
                act_label: Some("Act 1".to_string()),
            },
            Shot {
                id: "sh_02".to_string(),
                title: "Close Look".to_string(),
                direction: "Close-up of river".to_string(),
                duration_frames: 36,
                lines: Vec::new(),
                sheet_ids: Vec::new(),
                selected_take_id: Some("tk_02".to_string()),
                approved_take_id: None,
                quality_tier: QualityTier::Standard,
                blocking: None,
                first_frames: Vec::new(),
                selected_first_frame_id: None,
                approved_first_frame_id: None,
                no_first_frame: true,
                part_label: None,
                act_label: Some("Act 1".to_string()),
            },
        ],
        takes: vec![
            Take {
                id: "tk_01".to_string(),
                shot_id: "sh_01".to_string(),
                origin: TakeOrigin::Imported,
                video: f1,
                in_frame: 0,
                frame_count: 36,
                parent_take_id: None,
                repair_id: None,
                recipe: None,
                quality_tier: Some(QualityTier::Standard),
                first_frame_sha256: None,
            },
            Take {
                id: "tk_02".to_string(),
                shot_id: "sh_02".to_string(),
                origin: TakeOrigin::Imported,
                video: f2,
                in_frame: 0,
                frame_count: 36,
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
    save_v4_workspace_pair(ws, &proj, &ProjectHistoryV4::new()).expect("save workspace");
}

fn render_once(state: &WorkbenchState, w: usize, h: usize) -> (Controls, Option<Rect>) {
    let mut controls = Controls::default();
    let mut fs = crate::common::font_system();
    let mut swash = SwashCache::new();
    let mut buf = vec![0u32; w * h];
    render_to_buffer(state, &mut controls, &mut fs, &mut swash, &mut buf, w, h);
    (controls, state.last_video_viewport_rect())
}

fn rect_dims(r: Rect) -> (f32, f32, f32) {
    let w = (r[2] - r[0]).max(0.0);
    let h = (r[3] - r[1]).max(0.0);
    (w, h, w * h)
}

#[test]
fn r56_f_key_maps_to_toggle_video_expand_and_never_maximizes_window() {
    assert_eq!(
        map_non_text_shortcut_key(
            Key::Character("f"),
            PhysicalKey::Code(KeyCode::KeyF),
            WorkbenchTab::Main,
            false,
            24,
            false,
            false
        ),
        Some(Action::ToggleVideoExpand)
    );
    assert_eq!(
        map_non_text_shortcut_key(
            Key::Character("F"),
            PhysicalKey::Code(KeyCode::KeyF),
            WorkbenchTab::Video,
            true,
            24,
            false,
            false
        ),
        Some(Action::ToggleVideoExpand)
    );
    // Physical KeyF must also work when Hangul layout is active outside text inputs.
    assert_eq!(
        map_non_text_shortcut_key(
            Key::Character("ㄹ"),
            PhysicalKey::Code(KeyCode::KeyF),
            WorkbenchTab::Main,
            false,
            24,
            false,
            false
        ),
        Some(Action::ToggleVideoExpand)
    );
    // Ctrl+F / Alt+F must NOT toggle video expansion.
    assert_eq!(
        map_non_text_shortcut_key(
            Key::Character("f"),
            PhysicalKey::Code(KeyCode::KeyF),
            WorkbenchTab::Main,
            false,
            24,
            true,
            false
        ),
        None
    );
    assert_eq!(
        map_non_text_shortcut_key(
            Key::Character("f"),
            PhysicalKey::Code(KeyCode::KeyF),
            WorkbenchTab::Main,
            false,
            24,
            false,
            true
        ),
        None
    );

    // Guardrail: `window.rs` must never call `set_maximized` (which resized/maximized the OS window on F).
    let win_src = include_str!("../../src/window.rs");
    assert!(
        !win_src.contains("set_maximized"),
        "window.rs must not call set_maximized on F key"
    );
}

#[test]
fn r56_watch_and_video_tabs_expand_video_pane_preserve_aspect_and_hide_side_panels() {
    let _env_read = crate::common::env_read_guard();
    let ws = temp_ws("expand_layout");
    build_two_shot_workspace(&ws);

    let mut state = WorkbenchState::load_workspace_with_lang(Some(&ws), Some("ko"));
    assert_eq!(state.active_tab, WorkbenchTab::Main);
    assert!(!state.is_video_expanded());

    let (w, h) = (1366usize, 840usize);
    let (ctrl_before, vp_before) = render_once(&state, w, h);
    let vp_before = vp_before.expect("Watch viewport rect before F");
    let (bw, bh, b_area) = rect_dims(vp_before);
    let b_aspect = bw / bh;
    assert!(
        (b_aspect - 16.0 / 9.0).abs() < 0.02,
        "Watch normal viewport must keep 16:9 aspect, got {b_aspect}"
    );
    // Header tab bar exists in normal mode.
    assert!(
        ctrl_before.hit_at(300.0, 25.0).is_some() || ctrl_before.hit_at(420.0, 25.0).is_some(),
        "normal mode should have top header controls"
    );

    // Press F -> expand video pane inside same 1366x840 window.
    state.apply_action(Action::ToggleVideoExpand);
    assert!(state.is_video_expanded());
    let (ctrl_after, vp_after) = render_once(&state, w, h);
    let vp_after = vp_after.expect("Watch viewport rect after F");
    let (aw, ah, a_area) = rect_dims(vp_after);
    let a_aspect = aw / ah;

    assert!(
        a_area > b_area * 2.4,
        "expanded Watch video area ({a_area:.0}) must grow sharply over normal ({b_area:.0})"
    );
    assert!(
        aw > bw * 1.5 && ah > bh * 1.5,
        "expanded Watch video ({aw:.0}x{ah:.0}) must exceed normal ({bw:.0}x{bh:.0})"
    );
    assert!(
        (a_aspect - 16.0 / 9.0).abs() < 0.02,
        "expanded Watch video must preserve 16:9 aspect, got {a_aspect}"
    );
    assert!(
        vp_after[0] >= 0.0
            && vp_after[1] >= 0.0
            && vp_after[2] <= w as f32
            && vp_after[3] <= h as f32,
        "expanded Watch viewport must stay strictly inside window bounds: {vp_after:?}"
    );
    // Top area that used to hold header tabs now belongs to the video viewport (clicking toggles play, NOT SelectTab).
    assert_eq!(
        ctrl_after.hit_at(w as f32 * 0.5, 25.0),
        Some(Action::TogglePlay),
        "header bar must be hidden in expanded mode so top area is video viewport"
    );
    // Right area that used to hold script panel is now video viewport too.
    assert_eq!(
        ctrl_after.hit_at(w as f32 * 0.85, h as f32 * 0.45),
        Some(Action::TogglePlay),
        "side script panel must be hidden in expanded mode"
    );
    // Remarks dock bar stays reachable at the bottom!
    assert!(
        ctrl_after.hit_at(w as f32 * 0.45, h as f32 - 20.0).is_some(),
        "Remarks bar must stay interactive at the bottom of expanded mode"
    );

    // Restore via F -> exact same geometry as before!
    state.apply_action(Action::ToggleVideoExpand);
    assert!(!state.is_video_expanded());
    let (_, vp_restored) = render_once(&state, w, h);
    assert_eq!(vp_restored, Some(vp_before));

    // Verify 5. Video tab expansion as well.
    state.apply_action(Action::SelectTab(WorkbenchTab::Video as usize));
    assert_eq!(state.active_tab, WorkbenchTab::Video);
    let (_, vid_before) = render_once(&state, w, h);
    let vid_before = vid_before.expect("Video tab viewport rect before F");
    let (_, _, vid_b_area) = rect_dims(vid_before);

    state.apply_action(Action::ToggleVideoExpand);
    assert!(state.is_video_expanded());
    let (_, vid_after) = render_once(&state, w, h);
    let vid_after = vid_after.expect("Video tab viewport rect after F");
    let (vaw, vah, vid_a_area) = rect_dims(vid_after);
    assert!(
        vid_a_area > vid_b_area * 3.0,
        "expanded Video tab area ({vid_a_area:.0}) must grow sharply over normal ({vid_b_area:.0})"
    );
    assert!(
        ((vaw / vah) - 16.0 / 9.0).abs() < 0.02,
        "expanded Video tab must preserve 16:9 aspect"
    );

    // Verify non-16:9 frame (9:16 portrait blocking fallback) preserves its own aspect ratio!
    state.v0.fallback_blocking_shot_id = Some("sh_01".to_string());
    state.v0.fallback_blocking_frame = Some(RgbFrame {
        width: 180,
        height: 320,
        pixels: vec![40u8; 180 * 320 * 3],
    });
    state.proxy_window = None;
    let (_, portrait_vp) = render_once(&state, w, h);
    let portrait_vp = portrait_vp.expect("portrait viewport");
    let (pw, ph, _) = rect_dims(portrait_vp);
    assert!(
        ((pw / ph) - (180.0 / 320.0)).abs() < 0.02,
        "expanded viewport must preserve non-16:9 source aspect ratio, got {}",
        pw / ph
    );

    let _ = fs::remove_dir_all(&ws);
}

#[test]
fn r56_f_and_esc_restore_without_changing_playback_position_shot_or_bgm() {
    let _env_read = crate::common::env_read_guard();
    let ws = temp_ws("preserve_state");
    build_two_shot_workspace(&ws);

    let mut state = WorkbenchState::load_workspace_with_lang(Some(&ws), Some("ko"));
    state.apply_action(Action::SelectShot(1));
    state.apply_action(Action::ScrubFrame(14));
    state.apply_action(Action::TogglePlay);
    state.bgm_preview_playing = true;
    assert_eq!(state.selected_shot, 1);
    assert_eq!(state.playhead_frame, 14);
    assert!(state.playing);
    assert!(state.bgm_preview_playing);

    // F -> expand: playback, frame, shot, BGM unchanged.
    state.apply_action(Action::ToggleVideoExpand);
    assert!(state.is_video_expanded());
    assert_eq!(state.selected_shot, 1);
    assert_eq!(state.playhead_frame, 14);
    assert!(state.playing);
    assert!(state.bgm_preview_playing);

    // F again -> restore: playback, frame, shot, BGM unchanged.
    state.apply_action(Action::ToggleVideoExpand);
    assert!(!state.is_video_expanded());
    assert_eq!(state.selected_shot, 1);
    assert_eq!(state.playhead_frame, 14);
    assert!(state.playing);
    assert!(state.bgm_preview_playing);

    // F -> expand, then Esc (CancelActive) -> restore WITHOUT stopping playback or BGM!
    state.apply_action(Action::ToggleVideoExpand);
    assert!(state.is_video_expanded());
    state.apply_action(Action::CancelActive);
    assert!(!state.is_video_expanded());
    assert_eq!(state.selected_shot, 1);
    assert_eq!(state.playhead_frame, 14);
    assert!(
        state.playing,
        "Esc exiting expanded video pane MUST NOT stop active playback"
    );
    assert!(
        state.bgm_preview_playing,
        "Esc exiting expanded video pane MUST NOT stop BGM playback"
    );

    // Esc while Remarks drawer is open in expanded mode closes drawer first, then second Esc restores layout.
    state.apply_action(Action::ToggleVideoExpand);
    state.apply_action(Action::ToggleRemarksDrawer);
    assert!(state.is_video_expanded() && state.remarks.show_drawer);
    state.apply_action(Action::CancelActive);
    assert!(state.is_video_expanded() && !state.remarks.show_drawer);
    assert!(state.playing && state.bgm_preview_playing);
    state.apply_action(Action::CancelActive);
    assert!(!state.is_video_expanded());
    assert!(state.playing && state.bgm_preview_playing);

    // Non-video tab (1. Plan) exits expanded mode and ignores F.
    state.apply_action(Action::ToggleVideoExpand);
    assert!(state.is_video_expanded());
    state.apply_action(Action::SelectTab(WorkbenchTab::Chapter as usize));
    assert!(!state.is_video_expanded());
    state.apply_action(Action::ToggleVideoExpand);
    assert!(!state.is_video_expanded());

    let _ = fs::remove_dir_all(&ws);
}

#[test]
fn r56_expanded_mode_transport_range_loop_remark_and_text_input_f_key() {
    let _env_read = crate::common::env_read_guard();
    let ws = temp_ws("expanded_controls");
    build_two_shot_workspace(&ws);

    let mut state = WorkbenchState::load_workspace_with_lang(Some(&ws), Some("ko"));
    state.apply_action(Action::ToggleVideoExpand);
    assert!(state.is_video_expanded());

    // Space play/pause works in expanded mode.
    assert!(!state.playing);
    state.apply_action(Action::TogglePlay);
    assert!(state.playing);
    state.apply_action(Action::TogglePlay);
    assert!(!state.playing);

    // Frame step forward/backward works in expanded mode.
    state.apply_action(Action::StepFrame(5));
    assert_eq!(state.playhead_frame, 5);
    state.apply_action(Action::StepFrame(-1));
    assert_eq!(state.playhead_frame, 4);

    // Range loop ([ and ]) works in expanded mode.
    state.apply_action(Action::SetReviewRangeIn);
    state.apply_action(Action::StepFrame(8));
    assert_eq!(state.playhead_frame, 12);
    state.apply_action(Action::SetReviewRangeOut);
    assert_eq!(state.active_review_range(), Some((4, 12)));
    assert!(matches!(
        state.review.review_loop_mode,
        ReviewLoopMode::Range {
            start_global: 4,
            end_global: 12
        }
    ));

    // Focus remark input, type 'f'/'F' text (must insert text, NOT toggle expansion), and submit!
    state.apply_action(Action::FocusTextInput(TextInputTarget::RemarkInput));
    assert!(state.is_text_input_active());
    state.apply_action(Action::CommitText("f".to_string()));
    state.apply_action(Action::CommitText("rame F check".to_string()));
    assert!(
        state.is_video_expanded(),
        "typing f/F in remark input must not exit expanded mode"
    );
    assert_eq!(state.remarks.input_text, "frame F check");

    state.apply_action(Action::SubmitRemark);
    assert_eq!(state.remarks.items.len(), 1);
    let r = &state.remarks.items[0];
    assert_eq!(r.text, "frame F check");
    assert_eq!(r.context.shot_id.as_deref(), Some("sh_01"));
    assert_eq!(r.context.local_frame, Some(12));
    assert_eq!(r.context.range_start_frame, Some(4));
    assert_eq!(r.context.range_end_frame, Some(12));

    // Esc while text input focused blurs text input FIRST without exiting expanded mode.
    state.apply_action(Action::FocusTextInput(TextInputTarget::RemarkInput));
    state.apply_action(Action::CancelActive);
    assert!(state.focused_text_input.is_none());
    assert!(state.is_video_expanded());

    // Next Esc exits expanded mode.
    state.apply_action(Action::CancelActive);
    assert!(!state.is_video_expanded());

    let _ = fs::remove_dir_all(&ws);
}

#[test]
fn r56_p2_1_expanded_renders_load_save_quit_and_audio_notices_and_preserves_on_restore() {
    let _env_read = crate::common::env_read_guard();
    let ws = temp_ws("p2_1_notices");
    build_two_shot_workspace(&ws);

    let mut state = WorkbenchState::load_workspace_with_lang(Some(&ws), Some("en"));
    state.apply_action(Action::ToggleVideoExpand);
    assert!(state.is_video_expanded());

    // Healthy expanded view renders NO extra banners.
    let (_, vp_clean) = render_once(&state, 1366, 840);
    let vp_clean = vp_clean.expect("clean expanded viewport");
    assert!(
        !state.v0.expanded_notice_rendered.get(),
        "healthy expanded mode must not paint unnecessary notice banners"
    );

    // 1. Load errors banner renders in expanded mode.
    state.load_errors.push("missing shot audio".to_string());
    let (_, vp_load_err) = render_once(&state, 1366, 840);
    let vp_load_err = vp_load_err.expect("load err viewport");
    assert!(state.v0.expanded_notice_rendered.get());
    assert!(
        vp_load_err[1] > vp_clean[1] + 40.0,
        "load error banner must be drawn above expanded viewport: clean={vp_clean:?}, err={vp_load_err:?}"
    );
    state.load_errors.clear();

    // 2. Audio error renders in expanded mode AND survives F / Esc restore untouched.
    let audio_err = "Audio error: pw-cat failed; pacat failed".to_string();
    state.v0.last_audio_error = Some(audio_err.clone());
    state.status_line = audio_err.clone();
    let (_, vp_audio_err) = render_once(&state, 1366, 840);
    let vp_audio_err = vp_audio_err.expect("audio err viewport");
    assert!(state.v0.expanded_notice_rendered.get());
    assert_eq!(state.expanded_urgent_notice().map(|(s, _)| s), Some(audio_err.as_str()));
    assert!(
        vp_audio_err[1] > vp_clean[1] + 20.0,
        "audio error notice must be painted in expanded mode"
    );
    state.apply_action(Action::ToggleVideoExpand);
    assert!(!state.is_video_expanded());
    assert_eq!(
        state.status_line, audio_err,
        "restoring via F must NOT overwrite an active audio error"
    );
    state.apply_action(Action::ToggleVideoExpand);
    state.apply_action(Action::CancelActive);
    assert!(!state.is_video_expanded());
    assert_eq!(
        state.status_line, audio_err,
        "restoring via Esc must NOT overwrite an active audio error"
    );
    state.v0.last_audio_error = None;
    state.status_line = "Ready".to_string();

    // 3. Save failure (read-only workspace) + Retry Save button + Quit confirmation in expanded mode.
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let orig_mode = fs::metadata(&ws).expect("ws meta").permissions().mode();
        let mut ro = fs::metadata(&ws).expect("ws meta").permissions();
        ro.set_mode(0o555);
        fs::set_permissions(&ws, ro).expect("chmod 0555");

        state.apply_action(Action::SelectTab(WorkbenchTab::Chapter as usize));
        state.apply_action(Action::FocusTextInput(TextInputTarget::ShotTitle));
        state.apply_action(Action::CommitText(" edited".to_string()));
        state.apply_action(Action::BlurTextInput);
        state.apply_action(Action::SaveTimeline);
        assert!(
            state.disk_save_error().is_some(),
            "read-only workspace save must trigger disk_save_error"
        );

        state.apply_action(Action::SelectTab(WorkbenchTab::Main as usize));
        state.apply_action(Action::ToggleVideoExpand);
        assert!(state.is_video_expanded());
        let (ctrl_save_err, vp_save_err) = render_once(&state, 1366, 840);
        let vp_save_err = vp_save_err.expect("save err viewport");
        assert!(state.v0.expanded_notice_rendered.get());
        assert!(vp_save_err[1] > vp_clean[1] + 50.0);
        // Retry Save button (Action::SaveTimeline) must be painted & clickable in expanded mode!
        let mut found_retry_btn = false;
        for y in (12..100).step_by(6) {
            if ctrl_save_err.hit_at(1366.0 - 50.0, y as f32) == Some(Action::SaveTimeline) {
                found_retry_btn = true;
                break;
            }
        }
        assert!(
            found_retry_btn,
            "Save Error banner in expanded mode must expose clickable Retry Save button"
        );

        // First Q must NOT exit; it sets pending_quit_confirm and renders the quit notice in expanded mode!
        let should_exit = state.apply_action(Action::Quit);
        assert!(!should_exit, "first Q with failed save must ask confirmation");
        assert!(state.pending_quit_confirm);
        assert!(state.expanded_urgent_notice().is_some());
        let (_, vp_quit_confirm) = render_once(&state, 1366, 840);
        let vp_quit_confirm = vp_quit_confirm.expect("quit confirm viewport");
        assert!(
            vp_quit_confirm[1] > vp_save_err[1] + 20.0,
            "Quit confirmation strip must render below save error banner in expanded mode"
        );
        let quit_status = state.status_line.clone();

        // Toggling F to restore normal view must preserve pending_quit_confirm and status_line!
        state.apply_action(Action::ToggleVideoExpand);
        assert!(!state.is_video_expanded());
        assert!(state.pending_quit_confirm);
        assert_eq!(state.status_line, quit_status);

        let mut rw = fs::metadata(&ws).expect("ws meta").permissions();
        rw.set_mode(orig_mode);
        let _ = fs::set_permissions(&ws, rw);
    }

    let _ = fs::remove_dir_all(&ws);
}

#[test]
fn r56_p2_2_g_key_never_focuses_hidden_jump_input_in_expanded_or_narrow_window() {
    let _env_read = crate::common::env_read_guard();
    let ws = temp_ws("p2_2_g_key");
    build_two_shot_workspace(&ws);

    let mut state = WorkbenchState::load_workspace_with_lang(Some(&ws), Some("ko"));
    state.apply_action(Action::ToggleVideoExpand);
    assert!(state.is_video_expanded());

    // 1. In expanded mode, G shortcut maps to None.
    assert_eq!(
        map_non_text_shortcut_key(
            Key::Character("g"),
            PhysicalKey::Code(KeyCode::KeyG),
            WorkbenchTab::Main,
            true,
            24,
            false,
            false
        ),
        None
    );
    assert_eq!(
        map_non_text_shortcut_key(
            Key::Character("G"),
            PhysicalKey::Code(KeyCode::KeyG),
            WorkbenchTab::Video,
            true,
            24,
            false,
            false
        ),
        None
    );

    // 2. Even direct FocusTextInput(ReviewJumpInput) is ignored in expanded mode -> Space & F still work!
    state.apply_action(Action::FocusTextInput(TextInputTarget::ReviewJumpInput));
    assert_eq!(state.focused_text_input, None);
    assert!(!state.is_text_input_active());
    state.apply_action(Action::TogglePlay);
    assert!(state.playing, "Space must still play immediately after G in expanded mode");
    state.apply_action(Action::ToggleVideoExpand);
    assert!(!state.is_video_expanded(), "F must still restore immediately after G");

    // 3. In normal mode on a very narrow window where ReviewJumpInput does not fit, G must not focus it!
    let _ = render_once(&state, 560, 420);
    assert_eq!(
        state.v0.review_jump_visible.get(),
        Some(false),
        "560px narrow Watch view should omit ReviewJumpInput"
    );
    state.apply_action(Action::FocusTextInput(TextInputTarget::ReviewJumpInput));
    assert_eq!(
        state.focused_text_input, None,
        "invisible ReviewJumpInput on narrow window must never steal focus"
    );

    // Wide normal window paints ReviewJumpInput and allows focusing it.
    let _ = render_once(&state, 1366, 840);
    assert_eq!(state.v0.review_jump_visible.get(), Some(true));
    state.apply_action(Action::FocusTextInput(TextInputTarget::ReviewJumpInput));
    assert_eq!(state.focused_text_input, Some(TextInputTarget::ReviewJumpInput));

    // Entering expanded mode while ReviewJumpInput is focused blurs it automatically!
    state.apply_action(Action::ToggleVideoExpand);
    assert!(state.is_video_expanded());
    assert_eq!(state.focused_text_input, None);

    let _ = fs::remove_dir_all(&ws);
}

#[test]
fn r56_p3_expanded_closes_hidden_lightbox_and_blocks_background_mouse_wheel() {
    let _env_read = crate::common::env_read_guard();
    let ws = temp_ws("p3_lightbox_wheel");
    build_two_shot_workspace(&ws);

    let mut state = WorkbenchState::load_workspace_with_lang(Some(&ws), Some("ko"));
    // P3-1: Character lightbox open on Watch tab -> F closes it so FIRST Esc restores layout.
    state.v0.sheet_lightbox = Some((0, 0));
    state.apply_action(Action::ToggleVideoExpand);
    assert!(state.is_video_expanded());
    assert_eq!(
        state.v0.sheet_lightbox, None,
        "expanding video must close hidden sheet lightbox"
    );
    state.apply_action(Action::CancelActive);
    assert!(
        !state.is_video_expanded(),
        "first Esc must immediately restore layout without being eaten by hidden lightbox"
    );

    // P3-2: Mouse wheel while expanded must NOT scroll hidden Watch script or Video shot strip/candidates.
    state.apply_action(Action::ToggleVideoExpand);
    assert_eq!(map_mouse_wheel_action(&state, 200.0, 1), None);
    state.apply_action(Action::SelectTab(WorkbenchTab::Video as usize));
    assert!(state.is_video_expanded());
    assert_eq!(map_mouse_wheel_action(&state, 60.0, 1), None);
    assert_eq!(map_mouse_wheel_action(&state, 300.0, 1), None);

    // Remarks drawer and File Picker STILL receive wheel events while expanded.
    state.apply_action(Action::ToggleRemarksDrawer);
    assert_eq!(
        map_mouse_wheel_action(&state, 300.0, 1),
        Some(Action::ScrollRemarks(1))
    );
    state.apply_action(Action::ToggleRemarksDrawer);
    state.apply_action(Action::OpenFilePicker(FilePickerKind::VideoMp4));
    assert_eq!(
        map_mouse_wheel_action(&state, 300.0, 1),
        Some(Action::ScrollPicker(3))
    );
    state.apply_action(Action::CloseFilePicker);

    // Restored normal mode resumes normal per-tab wheel behavior.
    state.apply_action(Action::ToggleVideoExpand);
    assert!(!state.is_video_expanded());
    assert_eq!(
        map_mouse_wheel_action(&state, 60.0, 1),
        Some(Action::ScrollReviewStrip(4))
    );

    let _ = fs::remove_dir_all(&ws);
}

#[test]
fn r56_p3_narrow_700x460_watch_clips_row2_so_g_does_not_trap_focus() {
    let _env_read = crate::common::env_read_guard();
    let ws = temp_ws("p3_700x460_g_clip");
    build_two_shot_workspace(&ws);

    let mut state = WorkbenchState::load_workspace_with_lang(Some(&ws), Some("ko"));
    assert_eq!(state.active_tab, WorkbenchTab::Main);

    // At 700x460 on tab 0 (0. Watch), row 2 does not fit vertically above the waveform -> hidden.
    let _ = render_once(&state, 700, 460);
    assert_eq!(
        state.v0.review_jump_visible.get(),
        Some(false),
        "700x460 Watch view must mark vertically clipped ReviewJumpInput as invisible"
    );

    // Pressing G must NOT trap focus; Space & tab number keys keep working immediately.
    let g_act = map_non_text_shortcut_key(
        Key::Character("g"), PhysicalKey::Code(KeyCode::KeyG), state.active_tab, false, 24, false, false,
    )
    .expect("G shortcut maps to FocusTextInput");
    state.apply_action(g_act);
    assert_eq!(state.focused_text_input, None);
    assert!(!state.is_text_input_active());

    let space_act = map_non_text_shortcut_key(
        Key::Named(NamedKey::Space), PhysicalKey::Code(KeyCode::Space), state.active_tab, false, 24, false, false,
    )
    .expect("Space maps to TogglePlay");
    state.apply_action(space_act);
    assert!(state.playing, "Space must still play after G at 700x460");

    let tab_act = map_non_text_shortcut_key(
        Key::Character("5"), PhysicalKey::Code(KeyCode::Digit5), state.active_tab, false, 24, false, false,
    )
    .expect("Digit5 maps to SelectTab");
    state.apply_action(tab_act);
    assert_ne!(state.active_tab, WorkbenchTab::Main, "tab keys must work after G at 700x460");

    // At 1280x720 on tab 0, row 2 fits cleanly and G focuses ReviewJumpInput normally.
    state.apply_action(Action::SelectTab(WorkbenchTab::Main as usize));
    let _ = render_once(&state, 1280, 720);
    assert_eq!(state.v0.review_jump_visible.get(), Some(true));
    state.apply_action(Action::FocusTextInput(TextInputTarget::ReviewJumpInput));
    assert_eq!(state.focused_text_input, Some(TextInputTarget::ReviewJumpInput));

    let _ = fs::remove_dir_all(&ws);
}
