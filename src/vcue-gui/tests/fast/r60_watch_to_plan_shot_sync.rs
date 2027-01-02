//! R60 (v0.0.50) regression tests for Watch (`0. 보기`) -> Plan (`1. 기획`) current-shot sync:
//! 1. Stopping playback in Watch (or clicking `1. Plan` while stopped) resolves the exact shot
//!    at the current Watch playhead via `chapter_timeline()`, selects it, and scrolls `shot_scroll`
//!    so the selected shot card is clearly visible inside the `1. Plan` viewport.
//! 2. Covers shot #0, middle shot (#12 of 30), and last shot (#29 of 30), verifying that
//!    offscreen rendering at both `1280x720` and narrow `700x460` paints `Action::SelectShot(idx)`
//!    inside the visible viewport bounds.
//! 3. Covers global timeline scrub (`ScrubGlobalFrame`), script jump (`JumpToScriptShot`), and
//!    actively playing Watch -> clicking `1. Plan` (clean stop at exact playing shot).
//! 4. Switching back `1. Plan` -> `0. Watch` without picking another shot preserves the exact
//!    same current shot, playhead frame, and script alignment.
//! 5. Manual scrolling in `1. Plan` after auto-reveal works cleanly without snapping back, and
//!    empty (0 shots) / single-shot (1 shot) projects never panic or underflow.

use cosmic_text::SwashCache;
use std::env;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use vcue_core::save_v4_workspace_pair;
use vcue_gui::{render_frame_to_png, render_to_buffer, WorkbenchState, WorkbenchTab};
use vcue_gui_primitives::controls::{Action, Controls, Rect};
use vcue_model::{
    Chapter, ProjectHistoryV4, ProjectV4, QualityTier, ScriptEntry, Shot, SCHEMA_PROJECT_V4,
};

static NEXT_ID: AtomicU64 = AtomicU64::new(1);

fn temp_ws(tag: &str) -> PathBuf {
    let n = NEXT_ID.fetch_add(1, Ordering::Relaxed);
    let base = env::var_os("TMPDIR")
        .map(PathBuf::from)
        .unwrap_or_else(env::temp_dir);
    let dir = base.join(format!("vcue_r60_{tag}_{}_{n}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).expect("mkdir temp_ws");
    dir
}

fn build_n_shot_workspace(ws: &Path, count: usize, frames_per_shot: u32) {
    let mut shot_ids = Vec::with_capacity(count);
    let mut shots = Vec::with_capacity(count);
    let mut script = Vec::with_capacity(count);

    for i in 0..count {
        let sid = format!("gen09.s{:02}", i + 1);
        let act_num = (i / 10) + 1;
        shot_ids.push(sid.clone());
        shots.push(Shot {
            id: sid.clone(),
            title: format!("Scene {:02} Horizon", i + 1),
            direction: format!("Cinematic framing for shot {}", i + 1),
            duration_frames: frames_per_shot,
            lines: Vec::new(),
            sheet_ids: Vec::new(),
            selected_take_id: None,
            approved_take_id: None,
            quality_tier: match i % 3 {
                0 => QualityTier::Draft,
                1 => QualityTier::Standard,
                _ => QualityTier::Highlight,
            },
            blocking: None,
            first_frames: Vec::new(),
            selected_first_frame_id: None,
            approved_first_frame_id: None,
            no_first_frame: true,
            part_label: Some(if i < count / 2 { "1부" } else { "2부" }.to_string()),
            act_label: Some(format!("Act {act_num}")),
        });
        script.push(ScriptEntry {
            id: format!("sc_{:02}", i + 1),
            verse: Some(format!("{}", i + 1)),
            speaker: "Narrator".to_string(),
            say: "voice".to_string(),
            shot_id: Some(sid),
            text: format!("Script verse line for scene {}", i + 1),
            part_label: Some(if i < count / 2 { "1부" } else { "2부" }.to_string()),
            act_label: Some(format!("Act {act_num}")),
            adapted: false,
        });
    }

    let proj = ProjectV4 {
        schema: SCHEMA_PROJECT_V4.to_string(),
        chapter: Chapter {
            schema: "vcue.chapter/v4".to_string(),
            id: "ch09_r60".to_string(),
            title: "Genesis 9 Plan Sync".to_string(),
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
        sheets: Vec::new(),
        sets: Vec::new(),
        objects: Vec::new(),
        lines: Vec::new(),
        shots,
        takes: Vec::new(),
        repairs: Vec::new(),
    };
    let hist = ProjectHistoryV4::new();
    save_v4_workspace_pair(ws, &proj, &hist).expect("save r60 workspace");
}

fn render_plan_and_find_shot_hit(
    state: &WorkbenchState,
    width: usize,
    height: usize,
    shot_idx: usize,
) -> (Controls, Option<Rect>) {
    let mut controls = Controls::default();
    let mut fs_ctx = crate::common::font_system();
    let mut swash = SwashCache::new();
    let mut buf = vec![0u32; width * height];
    render_to_buffer(state, &mut controls, &mut fs_ctx, &mut swash, &mut buf, width, height);
    let hit_rect = controls
        .hits
        .iter()
        .find(|h| h.action == Action::SelectShot(shot_idx))
        .map(|h| h.rect);
    (controls, hit_rect)
}

fn assert_shot_card_visible_at_both_sizes(state: &WorkbenchState, shot_idx: usize, label: &str) {
    for (w, h) in [(1280usize, 720usize), (700usize, 460usize)] {
        let (controls, maybe_rect) = render_plan_and_find_shot_hit(state, w, h, shot_idx);
        let r = maybe_rect.unwrap_or_else(|| {
            let visible_shots: Vec<usize> = controls
                .hits
                .iter()
                .filter_map(|hit| match hit.action {
                    Action::SelectShot(i) => Some(i),
                    _ => None,
                })
                .collect();
            panic!(
                "[{label}] expected SelectShot({shot_idx}) in 1. Plan at {w}x{h}; visible shots={visible_shots:?}, shot_scroll={}, effective_scroll={}",
                state.shot_scroll,
                state.v0.plan_effective_scroll.get()
            );
        });
        assert!(
            r[0] >= 0.0
                && r[1] >= 52.0
                && r[2] <= w as f32
                && r[3] <= h as f32 - 34.0
                && (r[2] - r[0]) > 100.0
                && (r[3] - r[1]) >= 60.0,
            "[{label}] SelectShot({shot_idx}) rect {r:?} out of visible viewport bounds at {w}x{h}"
        );
    }
}

#[test]
fn r60_watch_stopped_first_middle_last_syncs_and_scrolls_plan_view() {
    let _env_read = crate::common::env_read_guard();
    let ws = temp_ws("first_mid_last");
    build_n_shot_workspace(&ws, 30, 24);

    let mut state = WorkbenchState::load_workspace_with_lang(Some(&ws), Some("ko"));
    state.use_null_audio_backend();
    assert_eq!(state.active_tab, WorkbenchTab::Main);

    // 1. Shot #0 (first shot), stopped -> switch to 1. Plan
    state.apply_action(Action::ScrubGlobalFrame(6));
    assert_eq!(state.selected_shot, 0);
    assert!(!state.playing);
    state.apply_action(Action::SelectTab(WorkbenchTab::Chapter as usize));
    assert_eq!(state.active_tab, WorkbenchTab::Chapter);
    assert_eq!(state.selected_shot, 0);
    assert_eq!(state.shot_scroll, 0);
    assert_shot_card_visible_at_both_sizes(&state, 0, "shot #0");

    // 2. Back to Watch -> scrub to middle shot #12 of 30 (global frame 12*24 + 10 = 298)
    state.apply_action(Action::SelectTab(WorkbenchTab::Main as usize));
    assert_eq!(state.active_tab, WorkbenchTab::Main);
    state.apply_action(Action::ScrubGlobalFrame(12 * 24 + 10));
    assert_eq!(state.selected_shot, 12);
    assert_eq!(state.playhead_frame, 10);
    assert!(!state.playing);

    state.apply_action(Action::SelectTab(WorkbenchTab::Chapter as usize));
    assert_eq!(state.active_tab, WorkbenchTab::Chapter);
    assert_eq!(state.selected_shot, 12);
    assert_eq!(state.current_shot().map(|s| s.id.as_str()), Some("gen09.s13"));
    assert!(
        state.shot_scroll > 0 && state.shot_scroll <= 12,
        "shot #12 must scroll shot_scroll past page 1, got {}",
        state.shot_scroll
    );
    assert_shot_card_visible_at_both_sizes(&state, 12, "middle shot #12");
    if let Some(dump_dir) = env::var_os("VCUE_R60_DUMP_DIR").map(PathBuf::from) {
        let _ = fs::create_dir_all(&dump_dir);
        let _ = render_frame_to_png(&mut state, 1280, 720, &dump_dir.join("plan_1280x720_shot12.png"));
        let _ = render_frame_to_png(&mut state, 700, 460, &dump_dir.join("plan_700x460_shot12.png"));
    }

    // 3. Back to Watch -> scrub to last shot #29 of 30 (global frame 29*24 + 18 = 714)
    state.apply_action(Action::SelectTab(WorkbenchTab::Main as usize));
    state.apply_action(Action::ScrubGlobalFrame(29 * 24 + 18));
    assert_eq!(state.selected_shot, 29);
    assert_eq!(state.playhead_frame, 18);

    state.apply_action(Action::SelectTab(WorkbenchTab::Chapter as usize));
    assert_eq!(state.active_tab, WorkbenchTab::Chapter);
    assert_eq!(state.selected_shot, 29);
    assert_eq!(state.current_shot().map(|s| s.id.as_str()), Some("gen09.s30"));
    assert!(
        state.shot_scroll > 0 && state.shot_scroll < 30,
        "last shot #29 must clamp shot_scroll cleanly, got {}",
        state.shot_scroll
    );
    assert_shot_card_visible_at_both_sizes(&state, 29, "last shot #29");

    let _ = fs::remove_dir_all(&ws);
}

#[test]
fn r60_watch_script_jump_and_active_playback_stop_cleanly_at_exact_shot() {
    let _env_read = crate::common::env_read_guard();
    let ws = temp_ws("playing_and_jump");
    build_n_shot_workspace(&ws, 30, 24);

    let mut state = WorkbenchState::load_workspace_with_lang(Some(&ws), Some("ko"));
    state.use_null_audio_backend();
    assert_eq!(state.active_tab, WorkbenchTab::Main);

    // 1. Stopped Watch jumped via Bible script to shot #18 -> click 1. Plan
    state.apply_action(Action::JumpToScriptShot(18));
    assert_eq!(state.selected_shot, 18);
    assert!(!state.playing);
    state.apply_action(Action::SelectTab(WorkbenchTab::Chapter as usize));
    assert_eq!(state.selected_shot, 18);
    assert_shot_card_visible_at_both_sizes(&state, 18, "script jump shot #18");

    // 2. Back to Watch -> start playback from shot #12 and advance 2.5 seconds (60 frames -> shot #14, frame 12)
    state.apply_action(Action::SelectTab(WorkbenchTab::Main as usize));
    state.apply_action(Action::ScrubGlobalFrame(12 * 24));
    assert_eq!(state.selected_shot, 12);
    state.apply_action(Action::TogglePlay);
    assert!(state.playing, "playback must be active in Watch");

    for _ in 0..50 {
        state.tick_playback(50.0); // 2500ms at 24fps = 60 frames = +2 shots + 12f
    }
    assert!(state.playing, "still playing before clicking 1. Plan");
    assert_eq!(state.selected_shot, 14, "expected playback to advance to shot #14");
    let frame_at_switch = state.playhead_frame;
    let global_at_switch = state.current_global_frame();

    // 3. Click 1. Plan while actively playing -> stops cleanly at shot #14 and scrolls directly to it!
    state.apply_action(Action::SelectTab(WorkbenchTab::Chapter as usize));
    assert_eq!(state.active_tab, WorkbenchTab::Chapter);
    assert!(!state.playing, "switching from playing Watch to 1. Plan must stop playback");
    assert!(
        !state.audio_player.state().is_playing,
        "audio player must be paused when entering 1. Plan"
    );
    assert_eq!(state.selected_shot, 14);
    assert_eq!(state.playhead_frame, frame_at_switch);
    assert_eq!(state.current_global_frame(), global_at_switch);
    assert_shot_card_visible_at_both_sizes(&state, 14, "actively playing shot #14");

    // Further ticks while on 1. Plan must NEVER advance or drift the stopped position.
    for _ in 0..20 {
        state.tick_playback(50.0);
    }
    assert_eq!(state.selected_shot, 14);
    assert_eq!(state.playhead_frame, frame_at_switch);

    // 4. Switch back 1. Plan -> 0. Watch without selecting another shot: stays on shot #14 & same frame!
    state.apply_action(Action::SelectTab(WorkbenchTab::Main as usize));
    assert_eq!(state.active_tab, WorkbenchTab::Main);
    assert!(!state.playing, "returning to Watch stays stopped");
    assert_eq!(state.selected_shot, 14);
    assert_eq!(state.playhead_frame, frame_at_switch);
    assert_eq!(state.current_global_frame(), global_at_switch);
    assert_eq!(state.current_shot().map(|s| s.id.as_str()), Some("gen09.s15"));

    let _ = fs::remove_dir_all(&ws);
}

#[test]
fn r60_manual_scroll_and_click_stability_after_watch_to_plan_sync() {
    let _env_read = crate::common::env_read_guard();
    let ws = temp_ws("manual_scroll");
    build_n_shot_workspace(&ws, 30, 24);

    let mut state = WorkbenchState::load_workspace_with_lang(Some(&ws), Some("en"));
    state.use_null_audio_backend();

    // Sync to shot #15 in 1. Plan and render at 1280x720.
    state.apply_action(Action::ScrubGlobalFrame(15 * 24 + 5));
    state.apply_action(Action::SelectTab(WorkbenchTab::Chapter as usize));
    assert_shot_card_visible_at_both_sizes(&state, 15, "before manual scroll");

    let (_, _) = render_plan_and_find_shot_hit(&state, 1280, 720, 15);
    let revealed_start = state.v0.plan_effective_scroll.get();
    assert!(revealed_start > 0);

    // Manual scroll up by 4 must NOT snap back to shot #15 on next render!
    state.apply_action(Action::ScrollShotList(-4));
    let after_manual = state.shot_scroll;
    assert_eq!(after_manual, revealed_start.saturating_sub(4));
    let (controls, _) = render_plan_and_find_shot_hit(&state, 1280, 720, after_manual);
    assert_eq!(state.v0.plan_effective_scroll.get(), after_manual);
    assert!(
        controls
            .hits
            .iter()
            .any(|h| h.action == Action::SelectShot(after_manual)),
        "manual scroll position {after_manual} must stay visible after render"
    );

    // Clicking a visible shot card must select it without unexpectedly jumping scroll.
    let visible_neighbor = after_manual + 1;
    state.apply_action(Action::SelectShot(visible_neighbor));
    assert_eq!(state.selected_shot, visible_neighbor);
    assert_eq!(state.shot_scroll, after_manual);

    // Return to Watch, move to shot #25, switch back to Plan -> re-reveals shot #25 cleanly!
    state.apply_action(Action::SelectTab(WorkbenchTab::Main as usize));
    state.apply_action(Action::ScrubGlobalFrame(25 * 24 + 2));
    state.apply_action(Action::SelectTab(WorkbenchTab::Chapter as usize));
    assert_eq!(state.selected_shot, 25);
    assert_shot_card_visible_at_both_sizes(&state, 25, "re-revealed shot #25");

    let _ = fs::remove_dir_all(&ws);
}

#[test]
fn r60_empty_and_single_shot_projects_never_panic_or_underflow() {
    let _env_read = crate::common::env_read_guard();
    // 1. Empty project (0 shots)
    let ws0 = temp_ws("empty_0");
    build_n_shot_workspace(&ws0, 0, 24);
    let mut s0 = WorkbenchState::load_workspace_with_lang(Some(&ws0), Some("ko"));
    s0.use_null_audio_backend();
    s0.apply_action(Action::TogglePlay);
    s0.apply_action(Action::SelectTab(WorkbenchTab::Chapter as usize));
    assert_eq!(s0.active_tab, WorkbenchTab::Chapter);
    assert!(!s0.playing);
    assert_eq!(s0.selected_shot, 0);
    assert_eq!(s0.shot_scroll, 0);
    for (w, h) in [(1280usize, 720usize), (700usize, 460usize)] {
        let (_, hit) = render_plan_and_find_shot_hit(&s0, w, h, 0);
        assert!(hit.is_none(), "0-shot project must have no SelectShot(0) card");
    }
    s0.apply_action(Action::ScrollShotList(-5));
    s0.apply_action(Action::ScrollShotList(5));
    assert_eq!(s0.shot_scroll, 0);
    s0.apply_action(Action::SelectTab(WorkbenchTab::Main as usize));
    assert_eq!(s0.selected_shot, 0);
    let _ = fs::remove_dir_all(&ws0);

    // 2. Single-shot project (1 shot)
    let ws1 = temp_ws("single_1");
    build_n_shot_workspace(&ws1, 1, 24);
    let mut s1 = WorkbenchState::load_workspace_with_lang(Some(&ws1), Some("ko"));
    s1.use_null_audio_backend();
    s1.apply_action(Action::ScrubGlobalFrame(11));
    s1.apply_action(Action::SelectTab(WorkbenchTab::Chapter as usize));
    assert_eq!(s1.active_tab, WorkbenchTab::Chapter);
    assert_eq!(s1.selected_shot, 0);
    assert_eq!(s1.playhead_frame, 11);
    assert_eq!(s1.shot_scroll, 0);
    assert_shot_card_visible_at_both_sizes(&s1, 0, "single shot #0");
    s1.apply_action(Action::SelectTab(WorkbenchTab::Main as usize));
    assert_eq!(s1.selected_shot, 0);
    assert_eq!(s1.playhead_frame, 11);
    let _ = fs::remove_dir_all(&ws1);
}
