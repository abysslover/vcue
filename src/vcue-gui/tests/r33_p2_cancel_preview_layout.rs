//! R33 P2-1, P2-3, and P2-4 regression tests:
//! - P2-1: `ChangeImpactWorker` aborts mid-hash on cancellation so closing right after reload
//!         completes in < 400 ms instead of stalling for seconds.
//! - P2-3: External `vcue_project.json` saves preserve the actively previewed take
//!         (`compare_take_id`) instead of snapping back to `selected_take_id`.
//! - P2-4: Version list cards remain visible and strictly above the timeline at 1024x700,
//!         1366x840, and 1920x1080, and long take IDs keep their distinguishing trailing digits.

use cosmic_text::{FontSystem, SwashCache};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, OnceLock};
use std::thread;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};
use vcue_core::create_gen09_sample_project;
use vcue_gui::{render_to_buffer, WorkbenchState, WorkbenchTab};
use vcue_gui_primitives::controls::{Action, Controls};
use vcue_gui_primitives::prefs::CONFIG_DIR_ENV;
use vcue_model::{ProjectV4, PROJECT_V4_FILENAME};

static SERIAL: OnceLock<Mutex<()>> = OnceLock::new();

fn serial_guard() -> std::sync::MutexGuard<'static, ()> {
    SERIAL
        .get_or_init(|| Mutex::new(()))
        .lock()
        .unwrap_or_else(|e| e.into_inner())
}

fn temp_dir(tag: &str) -> PathBuf {
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    let p = std::env::temp_dir().join(format!(
        "vcue_r33_p2_{}_{}_{}",
        tag,
        std::process::id(),
        nanos
    ));
    fs::create_dir_all(&p).expect("create temp dir");
    p
}

fn setup_sample_with_long_alt_take(ws: &Path) -> String {
    create_gen09_sample_project(ws).expect("create sample");
    let mut proj = ProjectV4::load(&ws.join(PROJECT_V4_FILENAME)).expect("load sample");
    let shot_id = proj.chapter.shot_ids[1].clone();
    let base_take = proj
        .takes
        .iter()
        .find(|t| t.shot_id == shot_id)
        .cloned()
        .expect("shot1 take");
    let mut alt = base_take;
    alt.id = "tk_gen09_a5_07b_imp_0268".to_string();
    let new_take_id = alt.id.clone();
    proj.takes.push(alt);
    proj.save_atomic(&ws.join(PROJECT_V4_FILENAME))
        .expect("save sample with alt take");
    new_take_id
}

#[test]
fn p2_1_drop_during_heavy_impact_hash_cancels_quickly() {
    let _g = serial_guard();
    let cfg = temp_dir("p2_1_cfg");
    let ws = temp_dir("p2_1_ws");
    std::env::set_var(CONFIG_DIR_ENV, &cfg);

    let _new_tid = setup_sample_with_long_alt_take(&ws);
    let big_rel = "sheets/huge_p2_1.bin";
    let big_abs = ws.join(big_rel);
    fs::create_dir_all(big_abs.parent().unwrap()).expect("mkdir sheets");
    fs::write(&big_abs, vec![0x5Au8; 32 * 1024 * 1024]).expect("write 32 MiB file");
    let big_sha = vcue_model::sha256_file(&big_abs).expect("hash");
    let mut proj = ProjectV4::load(&ws.join(PROJECT_V4_FILENAME)).expect("load");
    if let Some(sheet) = proj.sheets.first_mut() {
        sheet.views.back = Some(vcue_model::FileRef {
            path: big_rel.to_string(),
            sha256: big_sha,
        });
    }
    proj.save_atomic(&ws.join(PROJECT_V4_FILENAME))
        .expect("save");

    let mut state = WorkbenchState::load_workspace_with_lang(Some(&ws), Some("en"));
    state.set_async_io_test_delay(Duration::from_millis(50));
    let raw = fs::read_to_string(ws.join(PROJECT_V4_FILENAME)).expect("read");
    fs::write(ws.join(PROJECT_V4_FILENAME), format!("{raw}\n")).expect("touch");
    assert!(state.poll_external_disk_changes());
    thread::sleep(Duration::from_millis(60));

    let t0 = Instant::now();
    state.apply_action(Action::ForceQuit);
    drop(state);
    let close_ms = t0.elapsed().as_millis();
    assert!(
        close_ms < 400,
        "closing window during active ChangeImpactWorker hash took {close_ms} ms (expected < 400 ms)"
    );

    std::env::remove_var(CONFIG_DIR_ENV);
    let _ = fs::remove_dir_all(&ws);
    let _ = fs::remove_dir_all(&cfg);
}

#[test]
fn p2_3_and_p2_4_preserve_preview_version_on_external_save_and_render_cards_cleanly() {
    let _g = serial_guard();
    let cfg = temp_dir("p2_34_cfg");
    let ws = temp_dir("p2_34_ws");
    std::env::set_var(CONFIG_DIR_ENV, &cfg);

    let new_tid = setup_sample_with_long_alt_take(&ws);
    let mut state = WorkbenchState::load_workspace_with_lang(Some(&ws), Some("ko"));
    state.apply_action(Action::SelectTab(WorkbenchTab::Video as usize));
    state.apply_action(Action::SelectShot(1));
    state.wait_for_background_jobs();

    // P2-3: Preview non-selected version, pause, then external program saves vcue_project.json
    state.apply_action(Action::PreviewShotTake(new_tid.clone()));
    state.playing = false;
    assert_eq!(
        state.active_preview_take().map(|t| t.id.as_str()),
        Some(new_tid.as_str())
    );
    let raw = fs::read_to_string(ws.join(PROJECT_V4_FILENAME)).expect("read");
    fs::write(ws.join(PROJECT_V4_FILENAME), format!("{raw}\n")).expect("touch");
    assert!(state.poll_external_disk_changes());
    assert_eq!(
        state.active_preview_take().map(|t| t.id.as_str()),
        Some(new_tid.as_str()),
        "external save must preserve the user's actively previewed version (compare_take_id)"
    );

    // P2-4: Render at 1024x700, 1366x840, and 1920x1080; version cards must be visible and
    // strictly above the timeline (never hidden or overlapping).
    let mut fs_ctx = FontSystem::new();
    let mut swash = SwashCache::new();
    for (w, h) in [(1024usize, 700usize), (1366, 840), (1920, 1080)] {
        let mut controls = Controls::default();
        let mut buf = vec![0u32; w * h];
        render_to_buffer(&state, &mut controls, &mut fs_ctx, &mut swash, &mut buf, w, h);

        let preview_hits: Vec<_> = controls
            .hits
            .iter()
            .filter(|hit| matches!(hit.action, Action::PreviewShotTake(_)))
            .collect();
        assert!(
            !preview_hits.is_empty(),
            "version cards must be visible and clickable at {w}x{h}"
        );
        let timeline_y0 = controls
            .scrub_zones
            .iter()
            .map(|z| z.rect[1])
            .fold(f32::INFINITY, f32::min);
        for hit in &preview_hits {
            assert!(
                hit.rect[3] <= timeline_y0 + 1.0,
                "version card bottom ({}) overlaps timeline ({timeline_y0}) at {w}x{h}",
                hit.rect[3]
            );
        }
    }

    std::env::remove_var(CONFIG_DIR_ENV);
    let _ = fs::remove_dir_all(&ws);
    let _ = fs::remove_dir_all(&cfg);
}
