//! Isolated 100 MiB RSS memory budget integration tests (split out of `workbench.rs` per R11 P2
//! so glibc allocator arenas from unrelated test cases cannot inflate RSS measurements).

use std::fs::{self, File};
use std::io::BufReader;
use std::path::PathBuf;
use std::sync::{Mutex, MutexGuard};
use std::time::{SystemTime, UNIX_EPOCH};
use vcue_gui::{read_self_rss_kib, render_frame_to_png, WorkbenchState, WorkbenchTab};
use vcue_gui_primitives::controls::Action;
use vcue_model::{save_json_atomic, FileRef, HISTORY_V4_FILENAME, PROJECT_V4_FILENAME};
use vcue_splice::{find_ffmpeg_bin, run_generate_synthetic_test_mp4, PROXY_HEIGHT, PROXY_WIDTH};

static BUDGET_SERIAL: Mutex<()> = Mutex::new(());

fn serial_guard() -> MutexGuard<'static, ()> {
    BUDGET_SERIAL.lock().unwrap_or_else(|e| e.into_inner())
}

fn unique_test_dir(tag: &str) -> PathBuf {
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    let base = std::env::var("TMPDIR")
        .map(PathBuf::from)
        .unwrap_or_else(|_| std::env::temp_dir());
    let dir = base.join(format!(
        "vcue_gui_mem_budget_{}_{}_{}",
        tag,
        std::process::id(),
        nanos
    ));
    fs::create_dir_all(&dir).expect("create temp test dir");
    dir
}

fn verify_valid_png(path: &PathBuf, expected_w: u32, expected_h: u32) {
    let file = File::open(path).expect("open rendered PNG");
    let decoder = png::Decoder::new(BufReader::new(file));
    let mut reader = decoder.read_info().expect("valid PNG header");
    let mut img_buf = vec![0u8; reader.output_buffer_size().expect("png output buffer size")];
    let info = reader.next_frame(&mut img_buf).expect("decode PNG frame");
    assert_eq!(info.width, expected_w);
    assert_eq!(info.height, expected_h);
    assert!(img_buf.iter().any(|&b| b != 0));
}

#[test]
fn offscreen_render_all_five_korean_tabs_and_diagnostics_stay_under_100mib() {
    let _guard = serial_guard();
    let dir = unique_test_dir("render_5tabs_diag");
    let mut state = WorkbenchState::demo(None);

    for tab in WorkbenchTab::ALL {
        state.active_tab = tab;
        state.show_diagnostics = false;
        let out_png = dir.join(format!("tab_{}.png", tab as usize));
        let rep = render_frame_to_png(&mut state, 1366, 840, &out_png).expect("render tab");
        assert_eq!(rep.width, 1366);
        assert_eq!(rep.height, 840);
        assert!(
            rep.rss_mib <= 100.0,
            "tab {:?} RSS {:.2} MiB exceeded 100 MiB budget",
            tab,
            rep.rss_mib
        );
        verify_valid_png(&out_png, 1366, 840);
    }

    // Also render Tab 4 (Video) with Diagnostics Drawer open (--diag)
    state.active_tab = WorkbenchTab::Video;
    state.show_diagnostics = true;
    let diag_png = dir.join("tab_video_diag.png");
    let diag_rep = render_frame_to_png(&mut state, 1366, 840, &diag_png).expect("render diag");
    assert!(
        diag_rep.rss_mib <= 100.0,
        "diag overlay RSS {:.2} MiB exceeded 100 MiB budget",
        diag_rep.rss_mib
    );
    verify_valid_png(&diag_png, 1366, 840);

    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn real_proxy_playback_anchor_extraction_candidate_splice_and_export_under_100mib() {
    let _guard = serial_guard();
    let Ok(ffmpeg) = find_ffmpeg_bin() else {
        return;
    };
    let dir = unique_test_dir("real_e2e_ffmpeg");
    let mut seed = WorkbenchState::demo(None);
    // Keep synthetic test compact & fast: 2 shots of 48 frames (2s @ 24fps)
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
    seed.history.selected_shot_id = Some("s2".to_string());
    seed.history.playhead_frame = 12;
    seed.history.active_repair_id = None;

    let takes_dir = dir.join("takes");
    let cand_dir = dir.join("media").join("candidates");
    fs::create_dir_all(&takes_dir).expect("create takes dir");
    fs::create_dir_all(&cand_dir).expect("create candidates dir");

    run_generate_synthetic_test_mp4(&ffmpeg, &takes_dir.join("t1_base.mp4"), 320, 180, 24, 2)
        .expect("gen t1");
    run_generate_synthetic_test_mp4(&ffmpeg, &takes_dir.join("t2_base.mp4"), 320, 180, 24, 2)
        .expect("gen t2");
    run_generate_synthetic_test_mp4(&ffmpeg, &cand_dir.join("bridge_a.mp4"), 320, 180, 24, 2)
        .expect("gen bridge");

    for t in &mut seed.project.takes {
        if t.id == "t1_base" {
            t.video = FileRef::from_file(&takes_dir.join("t1_base.mp4"), "takes/t1_base.mp4")
                .expect("hash t1");
        } else if t.id == "t2_base" {
            t.video = FileRef::from_file(&takes_dir.join("t2_base.mp4"), "takes/t2_base.mp4")
                .expect("hash t2");
        }
    }

    seed.project
        .save_atomic(dir.join(PROJECT_V4_FILENAME))
        .expect("save project");
    seed.history
        .save_atomic(dir.join(HISTORY_V4_FILENAME))
        .expect("save history");
    save_json_atomic(dir.join("vcue_cluster.json"), &seed.cluster)
        .expect("save cluster");

    let mut state = WorkbenchState::load_workspace(Some(&dir));
    assert!(state.project_loaded);
    assert_eq!(state.candidate_files.len(), 1);

    state.wait_for_background_jobs();
    let frame = state.current_proxy_frame().expect("decoded proxy frame");
    assert_eq!(frame.width, PROXY_WIDTH);
    assert_eq!(frame.height, PROXY_HEIGHT);
    assert!(state.proxy_ring_bytes() <= 24 * 1024 * 1024);

    state.apply_action(Action::TogglePlay);
    assert!(state.playing);
    assert!(state.tick_playback(100.0));
    assert!(state.playhead_frame > 12);

    state.apply_action(Action::LoadAnchorCandidates);
    state.wait_for_background_jobs();
    assert!(!state.anchor_before_candidates.is_empty());
    assert!(!state.anchor_after_candidates.is_empty());

    let b_frame = state.anchor_before_candidates[0].frame_index;
    let a_frame = state.anchor_after_candidates[0].frame_index;
    state.apply_action(Action::PickBeforeAnchor(b_frame));
    state.apply_action(Action::PickAfterAnchor(a_frame));

    state.apply_action(Action::ImportCandidateFromFile(0));
    state.wait_for_background_jobs();
    assert!(
        state.project.takes.len() == 3,
        "expected new spliced candidate take, status: {}",
        state.status_line
    );

    state.active_tab = WorkbenchTab::Video;
    let video_png = dir.join("tab4_real_proxy.png");
    let rep = render_frame_to_png(&mut state, 1366, 840, &video_png).expect("render tab4");
    assert!(
        rep.rss_mib <= 100.0,
        "tab4 real proxy RSS {:.2} MiB exceeded 100 MiB",
        rep.rss_mib
    );
    verify_valid_png(&video_png, 1366, 840);

    state.apply_action(Action::ExportChapter);
    state.wait_for_background_jobs();
    let exp = state
        .export_summary
        .as_ref()
        .expect("export summary populated");
    assert!(exp.output_mp4.is_file());
    assert!(exp.verified_ok);
    assert_eq!(exp.probed_frames, 96);

    let rss_mib = (read_self_rss_kib() as f64) / 1024.0;
    assert!(rss_mib <= 100.0, "RSS {:.2} MiB exceeded 100 MiB", rss_mib);

    let _ = fs::remove_dir_all(&dir);
}
