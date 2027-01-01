//! R74 (v0.0.61) E2E regression tests for pause/click flickering on late frames of HD takes:
//! - On a real 1344x768 243-frame MP4 (tail chunk 240..243 has 3 frames while ring fits 8 HD
//!   frames = 2 x 4-frame chunks), pausing at late frames f236..=f242 must never evict
//!   `cur_frame`, never ping-pong prefetch requests, and always return `Some(frame)`.
//! - While playing/polling at f239 (the exact 3-chunk ping-pong trigger), forward-first
//!   prefetch + eviction guard converges and stops issuing decode requests without evicting f239.
//! - Scrubbing/clicking to an unaligned HD frame (e.g. f220) decodes chunk 220..224 on the
//!   first request (not 216..220), holds the nearest decoded frame from the same verified take
//!   while in flight (no blank/loading/first-frame flash), and does not cancel an in-flight
//!   decode for the same chunk.
//! - Switching to a different take or missing/tampered MP4 clears stale held frames properly.

use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::RwLockWriteGuard;
use std::time::{Duration, SystemTime, UNIX_EPOCH};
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
    let dir = base.join(format!("vcue_r74_flicker_{tag}_{}_{}", std::process::id(), nanos));
    fs::create_dir_all(&dir).expect("create temp test dir");
    dir
}

fn gen_hd_243f_mp4(ffmpeg: &Path, out: &Path) {
    let status = Command::new(ffmpeg)
        .args([
            "-y",
            "-hide_banner",
            "-loglevel",
            "error",
            "-f",
            "lavfi",
            "-i",
            "testsrc2=size=1344x768:rate=24",
            "-frames:v",
            "243",
            "-c:v",
            "libx264",
            "-preset",
            "ultrafast",
            "-crf",
            "32",
            "-pix_fmt",
            "yuv420p",
        ])
        .arg(out)
        .status()
        .expect("spawn ffmpeg for 243f HD mp4");
    assert!(status.success(), "ffmpeg failed generating 243f HD mp4");
}

#[test]
fn late_hd_frames_no_eviction_ping_pong_and_pause_click_hold() {
    let _guard = serial_guard();
    let Ok(ffmpeg) = find_ffmpeg_bin() else {
        return;
    };
    let dir = unique_test_dir("hd_243f");
    let mut seed = WorkbenchState::demo(None);
    seed.project.chapter.shot_ids = vec!["s1".to_string(), "s2".to_string()];
    seed.project.chapter.bgm_regions.clear();
    seed.project.shots.retain(|s| s.id == "s1" || s.id == "s2");
    for s in &mut seed.project.shots {
        s.duration_frames = if s.id == "s1" { 243 } else { 24 };
        s.lines.clear();
    }
    seed.project.lines.clear();
    seed.project
        .takes
        .retain(|t| t.id == "t1_base" || t.id == "t2_base");
    for t in &mut seed.project.takes {
        t.frame_count = if t.id == "t1_base" { 243 } else { 24 };
    }
    seed.project.repairs.clear();
    seed.history.selected_shot_id = Some("s1".to_string());
    seed.history.playhead_frame = 239;
    seed.history.active_repair_id = None;

    let takes_dir = dir.join("takes");
    fs::create_dir_all(&takes_dir).expect("create takes dir");
    let hd_mp4 = takes_dir.join("t1_hd_243f.mp4");
    let sd_mp4 = takes_dir.join("t2_sd_24f.mp4");
    gen_hd_243f_mp4(&ffmpeg, &hd_mp4);
    run_generate_synthetic_test_mp4(&ffmpeg, &sd_mp4, 672, 384, 24, 1).expect("gen 672x384");

    for t in &mut seed.project.takes {
        if t.id == "t1_base" {
            t.video = FileRef::from_file(&hd_mp4, "takes/t1_hd_243f.mp4").expect("hash hd");
        } else if t.id == "t2_base" {
            t.video = FileRef::from_file(&sd_mp4, "takes/t2_sd_24f.mp4").expect("hash sd");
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
    assert_eq!(state.playhead_frame, 239);

    // 1. Paused at every late frame f236..=f242: zero eviction, zero prefetch ping-pong.
    for f in 236u32..=242 {
        state.apply_action(Action::ScrubGlobalFrame(f));
        state.wait_for_background_jobs();
        let frame = state
            .current_proxy_frame()
            .unwrap_or_else(|| panic!("missing exact frame {f} after scrub"));
        assert_eq!((frame.width, frame.height), (HD_PREVIEW_MAX_WIDTH, HD_PREVIEW_MAX_HEIGHT));
        assert!(state.proxy_ring_bytes() <= 24 * 1024 * 1024);

        let req_before = state.proxy_prefetch_req_id();
        for _ in 0..25 {
            state.tick_playback(42.0);
            state.wait_for_background_jobs();
            assert!(
                state.current_proxy_frame().is_some(),
                "frame {f} was evicted while paused (ring={:?})",
                state.proxy_ring_indices()
            );
            assert!(state.playback_hold_proxy_frame().is_some());
        }
        assert_eq!(
            state.proxy_prefetch_req_id(),
            req_before,
            "paused frame {f} triggered spurious prefetch requests"
        );
    }

    // 2. Playing while pinned at f239 (exact 3-chunk ping-pong trigger on 243f HD take):
    //    zero eviction of f239 and decode requests must converge and stop.
    state.apply_action(Action::ScrubGlobalFrame(239));
    state.wait_for_background_jobs();
    state.apply_action(Action::TogglePlay);
    assert!(state.playing);
    let mut req_after_5 = 0u64;
    for tick in 0..25 {
        state.tick_playback(0.0);
        state.wait_for_background_jobs();
        assert!(
            state.current_proxy_frame().is_some(),
            "tick {tick}: active frame 239 was evicted during play lookahead (ring={:?})",
            state.proxy_ring_indices()
        );
        assert!(state.proxy_ring_bytes() <= 24 * 1024 * 1024);
        if tick == 4 {
            req_after_5 = state.proxy_prefetch_req_id();
        }
    }
    let req_after_25 = state.proxy_prefetch_req_id();
    assert_eq!(
        req_after_25, req_after_5,
        "f239 prefetch loop did not converge (after_5={req_after_5}, after_25={req_after_25})"
    );
    state.apply_action(Action::TogglePlay);
    assert!(!state.playing);

    // 3. Unaligned HD scrub (f220 -> chunk 220..224, NOT 216..220), hold-frame while loading,
    //    and same-chunk scrub must not cancel in-flight decode.
    state.set_async_io_test_delay(Duration::from_millis(80));
    let req_before_220 = state.proxy_prefetch_req_id();
    state.apply_action(Action::ScrubGlobalFrame(220));
    assert!(
        state.playback_hold_proxy_frame().is_some(),
        "must hold same-take decoded frame while f220 chunk decodes"
    );
    let req_mid_220 = state.proxy_prefetch_req_id();
    // Same-chunk scrub (221 is inside 220..224) must reuse the in-flight decode.
    state.apply_action(Action::ScrubGlobalFrame(221));
    assert_eq!(
        state.proxy_prefetch_req_id(),
        req_mid_220,
        "same-chunk scrub must not cancel/restart in-flight decode"
    );
    state.wait_for_background_jobs();
    // `bump_generation()` + `request()` advances req_id for the single scrub to f220;
    // verify zero follow-up requests ran for f221 and the ring holds chunk 220..224 directly.
    assert_eq!(
        state.proxy_prefetch_req_id(),
        req_mid_220,
        "scrub to f220/f221 must complete without a second corrective decode request"
    );
    assert!(
        req_mid_220 > req_before_220,
        "scrub to f220 should have enqueued a prefetch request"
    );
    let ring = state.proxy_ring_indices();
    assert!(
        (220..=223).all(|f| ring.contains(&f)),
        "expected HD chunk 220..=223 in ring, got {ring:?}"
    );
    let f221 = state
        .current_proxy_frame()
        .expect("f221 must be decoded on the very first request");
    assert_eq!((f221.width, f221.height), (HD_PREVIEW_MAX_WIDTH, HD_PREVIEW_MAX_HEIGHT));
    state.set_async_io_test_delay(Duration::ZERO);

    // 4. Repeated pause/resume + timeline click on late frames keeps frame valid and RSS <= 100 MiB.
    for target in [238u32, 240, 239, 241, 236, 239] {
        state.apply_action(Action::ScrubGlobalFrame(target));
        assert!(state.playback_hold_proxy_frame().is_some());
        state.wait_for_background_jobs();
        assert!(state.current_proxy_frame().is_some());
        state.apply_action(Action::TogglePlay);
        state.tick_playback(42.0);
        assert!(state.playback_hold_proxy_frame().is_some());
        state.apply_action(Action::TogglePlay);
        state.wait_for_background_jobs();
        assert!(state.current_proxy_frame().is_some());
    }
    state.active_tab = WorkbenchTab::Main;
    let out_png = dir.join("r74_watch.png");
    let rep = render_frame_to_png(&mut state, 1366, 840, &out_png).expect("render watch");
    assert!(rep.rss_mib <= 100.0, "RSS {:.2} MiB exceeded 100 MiB", rep.rss_mib);

    // 5. Switching to different take, missing MP4, and tampered MP4 must clear held frames.
    state.apply_action(Action::SelectShot(1));
    state.wait_for_background_jobs();
    assert_eq!(state.proxy_take_id.as_deref(), Some("t2_base"));
    let sd = state.current_proxy_frame().expect("sd frame");
    assert_eq!((sd.width, sd.height), (PROXY_WIDTH, PROXY_HEIGHT));

    let sd_backup = fs::read(&sd_mp4).expect("backup sd mp4");
    fs::remove_file(&sd_mp4).expect("remove sd mp4");
    state.apply_action(Action::SelectShot(0));
    state.wait_for_background_jobs();
    state.apply_action(Action::SelectShot(1));
    state.wait_for_background_jobs();
    assert!(state.current_proxy_frame().is_none());
    assert!(state.playback_hold_proxy_frame().is_none());

    let mut tampered = sd_backup;
    tampered.push(0xAA);
    fs::write(&sd_mp4, tampered).expect("write tampered sd mp4");
    state.apply_action(Action::SelectShot(0));
    state.wait_for_background_jobs();
    state.apply_action(Action::SelectShot(1));
    state.wait_for_background_jobs();
    assert!(state.current_proxy_frame().is_none());
    assert!(state.playback_hold_proxy_frame().is_none());

    let rss_mib = (read_self_rss_kib() as f64) / 1024.0;
    assert!(rss_mib <= 100.0, "Peak RSS {rss_mib:.2} MiB exceeded 100 MiB");
    let _ = fs::remove_dir_all(&dir);
}
