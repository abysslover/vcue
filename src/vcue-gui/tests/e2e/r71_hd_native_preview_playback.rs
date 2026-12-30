//! R71 (v0.0.60) E2E regression tests for native HD (1344x768) preview playback & crisp scaling:
//! - High-resolution takes (`1344x768`) decode at exact native `1344x768` (never blurred down to
//!   `672x384`), while keeping the active ring buffer `<= 24 MiB` and process RSS `<= 100 MiB`.
//! - Continuous playback across multiple HD chunks (`HD_PREFETCH_CHUNK_FRAMES = 4`) advances
//!   smoothly with zero eviction thrashing.
//! - Draft/low-resolution takes (`672x384`) stay at `672x384` without unnecessary upscaling.

use std::fs;
use std::path::PathBuf;
use std::sync::RwLockWriteGuard;
use std::time::{SystemTime, UNIX_EPOCH};
use vcue_gui::{read_self_rss_kib, render_frame_to_png, WorkbenchState, WorkbenchTab};
use vcue_gui_primitives::controls::Action;
use vcue_model::{save_json_atomic, FileRef, HISTORY_V4_FILENAME, PROJECT_V4_FILENAME};
use vcue_splice::{
    find_ffmpeg_bin, run_generate_synthetic_test_mp4, HD_PREVIEW_MAX_HEIGHT, HD_PREVIEW_MAX_WIDTH,
    PROXY_HEIGHT, PROXY_WIDTH,
};

fn serial_guard() -> RwLockWriteGuard<'static, ()> {
    crate::common::env_guard()
}

fn unique_test_dir(tag: &str) -> PathBuf {
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    let base = std::env::var("TMPDIR")
        .map(PathBuf::from)
        .unwrap_or_else(|_| std::env::temp_dir());
    let dir = base.join(format!("vcue_r71_hd_{tag}_{}_{}", std::process::id(), nanos));
    fs::create_dir_all(&dir).expect("create temp test dir");
    dir
}

#[test]
fn hd_1344x768_take_decodes_native_hd_within_24mib_ring_and_100mib_rss() {
    let _guard = serial_guard();
    let Ok(ffmpeg) = find_ffmpeg_bin() else {
        return;
    };
    let dir = unique_test_dir("native_hd");
    let mut seed = WorkbenchState::demo(None);
    seed.project.chapter.shot_ids = vec!["s1".to_string(), "s2".to_string()];
    seed.project.chapter.bgm_regions.clear();
    seed.project.shots.retain(|s| s.id == "s1" || s.id == "s2");
    for s in &mut seed.project.shots {
        s.duration_frames = 48;
        s.lines.clear();
    }
    seed.project.lines.clear();
    seed.project
        .takes
        .retain(|t| t.id == "t1_base" || t.id == "t2_base");
    for t in &mut seed.project.takes {
        t.frame_count = 48;
    }
    seed.project.repairs.clear();
    seed.history.selected_shot_id = Some("s1".to_string());
    seed.history.playhead_frame = 0;
    seed.history.active_repair_id = None;

    let takes_dir = dir.join("takes");
    fs::create_dir_all(&takes_dir).expect("create takes dir");
    let hd_mp4 = takes_dir.join("t1_hd_1344x768.mp4");
    let sd_mp4 = takes_dir.join("t2_sd_672x384.mp4");
    run_generate_synthetic_test_mp4(&ffmpeg, &hd_mp4, 1344, 768, 24, 2).expect("gen 1344x768");
    run_generate_synthetic_test_mp4(&ffmpeg, &sd_mp4, 672, 384, 24, 2).expect("gen 672x384");

    for t in &mut seed.project.takes {
        if t.id == "t1_base" {
            t.video = FileRef::from_file(&hd_mp4, "takes/t1_hd_1344x768.mp4").expect("hash hd");
        } else if t.id == "t2_base" {
            t.video = FileRef::from_file(&sd_mp4, "takes/t2_sd_672x384.mp4").expect("hash sd");
        }
    }

    seed.project
        .save_atomic(dir.join(PROJECT_V4_FILENAME))
        .expect("save project");
    seed.history
        .save_atomic(dir.join(HISTORY_V4_FILENAME))
        .expect("save history");
    save_json_atomic(dir.join("vcue_cluster.json"), &seed.cluster).expect("save cluster");

    let mut state = WorkbenchState::load_workspace(Some(&dir));
    state.use_null_audio_backend();
    state.wait_for_background_jobs();

    // 1. 1344x768 take MUST decode at native 1344x768 (not 672x384)
    let hd_frame = state
        .current_proxy_frame()
        .expect("decoded HD native frame");
    assert_eq!(hd_frame.width, HD_PREVIEW_MAX_WIDTH);
    assert_eq!(hd_frame.height, HD_PREVIEW_MAX_HEIGHT);
    assert!(
        state.proxy_ring_bytes() <= 24 * 1024 * 1024,
        "HD ring buffer {} bytes exceeded 24 MiB cap",
        state.proxy_ring_bytes()
    );

    // 2. Render Watch and Video tabs with native 1344x768 frame
    for (tab, name) in [(WorkbenchTab::Main, "watch_hd.png"), (WorkbenchTab::Video, "video_hd.png")] {
        state.active_tab = tab;
        let out_png = dir.join(name);
        let rep = render_frame_to_png(&mut state, 1366, 840, &out_png).expect("render HD tab");
        assert!(out_png.is_file());
        assert!(
            rep.rss_mib <= 100.0,
            "HD tab {:?} RSS {:.2} MiB exceeded 100 MiB",
            tab,
            rep.rss_mib
        );
    }

    // 3. Advance playback across multiple 4-frame HD chunks and confirm ring stays bounded
    state.apply_action(Action::TogglePlay);
    for _ in 0..16 {
        state.tick_playback(42.0);
        state.wait_for_background_jobs();
    }
    assert!(state.playhead_frame >= 10, "playhead did not advance: {}", state.playhead_frame);
    let mid_frame = state.current_proxy_frame().expect("mid-playback HD frame");
    assert_eq!(mid_frame.width, HD_PREVIEW_MAX_WIDTH);
    assert_eq!(mid_frame.height, HD_PREVIEW_MAX_HEIGHT);
    assert!(state.proxy_ring_bytes() <= 24 * 1024 * 1024);
    state.apply_action(Action::TogglePlay);

    // 4. Switch to 672x384 draft shot -> stays 672x384 (no unnecessary upscaling)
    state.apply_action(Action::SelectShot(1));
    state.wait_for_background_jobs();
    let sd_frame = state.current_proxy_frame().expect("decoded SD frame");
    assert_eq!(sd_frame.width, PROXY_WIDTH);
    assert_eq!(sd_frame.height, PROXY_HEIGHT);

    let rss_mib = (read_self_rss_kib() as f64) / 1024.0;
    assert!(rss_mib <= 100.0, "Peak RSS {rss_mib:.2} MiB exceeded 100 MiB");

    let _ = fs::remove_dir_all(&dir);
}
