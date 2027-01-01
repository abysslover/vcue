//! R73 (v0.0.61) tests for opt-in Cinema Subtitle Mode (default OFF) and slide toggle UI.
//!
//! Covers:
//! 1. Default `cinema_subtitle` is `false` and preserves the existing left-aligned subtitle bar.
//! 2. The slide toggle hit-target (`Action::ToggleCinemaSubtitle`) is rendered and clickable in
//!    `0. Watch`, `F`-expanded video mode, and `5. Video`.
//! 3. Clicking/dispatching `Action::ToggleCinemaSubtitle` toggles pixels in the bottom-center of
//!    the viewport, persists to isolated `$VCUE_CONFIG_DIR/prefs.json`, and reloads cleanly.

use cosmic_text::SwashCache;
use std::env;
use std::fs;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use vcue_gui::{render_frame_to_png, render_to_buffer, WorkbenchState, WorkbenchTab};
use vcue_gui_primitives::controls::{Action, Controls, Rect};
use vcue_gui_primitives::prefs::UserPrefs;

static NEXT_ID: AtomicU64 = AtomicU64::new(1);

struct ScopedConfigDir {
    prev: Option<std::ffi::OsString>,
    dir: PathBuf,
}

impl ScopedConfigDir {
    fn new(tag: &str) -> Self {
        let n = NEXT_ID.fetch_add(1, Ordering::Relaxed);
        let base = env::var_os("TMPDIR")
            .map(PathBuf::from)
            .unwrap_or_else(env::temp_dir);
        let dir = base.join(format!("vcue_r73_{tag}_{}_{n}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).expect("mkdir config dir");
        let prev = env::var_os("VCUE_CONFIG_DIR");
        env::set_var("VCUE_CONFIG_DIR", &dir);
        Self { prev, dir }
    }
}

impl Drop for ScopedConfigDir {
    fn drop(&mut self) {
        match self.prev.take() {
            Some(v) => env::set_var("VCUE_CONFIG_DIR", v),
            None => env::remove_var("VCUE_CONFIG_DIR"),
        }
        let _ = fs::remove_dir_all(&self.dir);
    }
}

fn render_once(state: &WorkbenchState, w: usize, h: usize) -> (Vec<u32>, Controls, Option<Rect>) {
    let mut controls = Controls::default();
    let mut fs = crate::common::font_system();
    let mut swash = SwashCache::new();
    let mut buf = vec![0u32; w * h];
    render_to_buffer(state, &mut controls, &mut fs, &mut swash, &mut buf, w, h);
    (buf, controls, state.last_video_viewport_rect())
}

fn find_toggle_hit(controls: &Controls) -> Rect {
    controls
        .hits
        .iter()
        .find(|h| h.action == Action::ToggleCinemaSubtitle)
        .map(|h| h.rect)
        .expect("slide toggle hit-target for Action::ToggleCinemaSubtitle must exist")
}

#[test]
fn r73_default_off_toggle_hits_in_all_video_views_and_pixel_diff() {
    let _g = crate::common::env_guard();
    let cfg = ScopedConfigDir::new("toggle_views");
    let (w, h) = (1366usize, 840usize);

    let mut state = WorkbenchState::demo_with_lang(None, Some("ko"));
    assert!(!state.prefs.cinema_subtitle, "cinema subtitle must default OFF");
    let sub = state.current_shot_subtitle_text();
    assert!(!sub.is_empty(), "demo shot 0 should have a dialogue subtitle for verification");

    // 1. Watch tab: default OFF renders left-aligned bar & exposes slide toggle hit target.
    state.active_tab = WorkbenchTab::Main;
    let (buf_off, ctrl_off, vp_off) = render_once(&state, w, h);
    let vp_off = vp_off.expect("Watch viewport rect");
    let tog_watch = find_toggle_hit(&ctrl_off);
    let cx = (tog_watch[0] + tog_watch[2]) * 0.5;
    let cy = (tog_watch[1] + tog_watch[3]) * 0.5;
    assert_eq!(ctrl_off.hit_at(cx, cy), Some(Action::ToggleCinemaSubtitle));

    // Clicking the slide toggle enables cinema subtitle and persists prefs.json.
    assert!(!state.apply_action(Action::ToggleCinemaSubtitle));
    assert!(state.prefs.cinema_subtitle);
    let prefs_file = cfg.dir.join("prefs.json");
    assert!(prefs_file.is_file(), "prefs.json must be written on toggle");
    let reloaded = UserPrefs::load_from(&prefs_file);
    assert!(reloaded.cinema_subtitle, "reloaded prefs.json must preserve cinema_subtitle=true");

    let (buf_on, _, _) = render_once(&state, w, h);
    // Verify center-bottom region of vp changed visibly between OFF and ON.
    let mid_x0 = ((vp_off[0] + vp_off[2]) * 0.5 - 120.0).max(vp_off[0]) as usize;
    let mid_x1 = ((vp_off[0] + vp_off[2]) * 0.5 + 120.0).min(vp_off[2]) as usize;
    let bot_y0 = (vp_off[3] - 72.0).max(vp_off[1]) as usize;
    let bot_y1 = vp_off[3].min(h as f32) as usize;
    let mut changed_px = 0usize;
    for row in bot_y0..bot_y1 {
        for col in mid_x0..mid_x1 {
            if buf_off[row * w + col] != buf_on[row * w + col] {
                changed_px += 1;
            }
        }
    }
    assert!(
        changed_px > 200,
        "toggling cinema subtitle ON must visibly change center-bottom viewport pixels (got {changed_px})"
    );

    // 2. Expanded video mode (`F`): toggle hit target exists and resolves cleanly.
    assert!(!state.apply_action(Action::ToggleVideoExpand));
    assert!(state.is_video_expanded());
    let (_, ctrl_exp, _) = render_once(&state, w, h);
    let tog_exp = find_toggle_hit(&ctrl_exp);
    assert_eq!(
        ctrl_exp.hit_at((tog_exp[0] + tog_exp[2]) * 0.5, (tog_exp[1] + tog_exp[3]) * 0.5),
        Some(Action::ToggleCinemaSubtitle)
    );
    assert!(!state.apply_action(Action::ToggleVideoExpand));

    // 3. `5. Video` tab: toggle hit target exists and resolves cleanly.
    state.active_tab = WorkbenchTab::Video;
    let (buf_vid_on, ctrl_vid, vp_vid) = render_once(&state, w, h);
    let tog_vid = find_toggle_hit(&ctrl_vid);
    assert_eq!(
        ctrl_vid.hit_at((tog_vid[0] + tog_vid[2]) * 0.5, (tog_vid[1] + tog_vid[3]) * 0.5),
        Some(Action::ToggleCinemaSubtitle)
    );

    // Toggle back OFF and verify persistence + Video tab change.
    assert!(!state.apply_action(Action::ToggleCinemaSubtitle));
    assert!(!state.prefs.cinema_subtitle);
    assert!(!UserPrefs::load_from(&prefs_file).cinema_subtitle);
    let (buf_vid_off, _, _) = render_once(&state, w, h);
    let vp_vid = vp_vid.expect("Video viewport rect");
    let vx0 = ((vp_vid[0] + vp_vid[2]) * 0.5 - 120.0).max(vp_vid[0]) as usize;
    let vx1 = ((vp_vid[0] + vp_vid[2]) * 0.5 + 120.0).min(vp_vid[2]) as usize;
    let vy0 = (vp_vid[3] - 96.0).max(vp_vid[1]) as usize;
    let vy1 = (vp_vid[3] - 34.0).max(vp_vid[1]) as usize;
    let mut vid_changed = 0usize;
    for row in vy0..vy1 {
        for col in vx0..vx1 {
            if buf_vid_on[row * w + col] != buf_vid_off[row * w + col] {
                vid_changed += 1;
            }
        }
    }
    assert!(vid_changed > 200, "cinema subtitle should render above pills in 5. Video (got {vid_changed})");

    // Optional screenshot export for visual verification in Swarm UI Overview.
    if let Some(dump_dir) = env::var_os("VCUE_DUMP_CINEMA_SCREENSHOTS").map(PathBuf::from) {
        fs::create_dir_all(&dump_dir).expect("mkdir dump_dir");
        state.active_tab = WorkbenchTab::Main;
        state.prefs.cinema_subtitle = false;
        render_frame_to_png(&mut state, w as u32, h as u32, &dump_dir.join("cinema_sub_off_watch.png"))
            .expect("render OFF png");
        state.prefs.cinema_subtitle = true;
        render_frame_to_png(&mut state, w as u32, h as u32, &dump_dir.join("cinema_sub_on_watch.png"))
            .expect("render ON png");
    }
}
