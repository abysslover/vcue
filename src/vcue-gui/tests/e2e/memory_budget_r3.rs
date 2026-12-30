//! Isolated R3 continuous playback 100 MiB VmRSS budget test (`h_playback`).
//!
//! Separated from `audit_r3.rs` into its own standalone integration test binary (per R12 P2)
//! so glibc allocator arenas from unrelated test cases cannot inflate `/proc/self/status` VmRSS.

use std::fs;
use std::path::PathBuf;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};
use vcue_core::v4_sample::create_gen09_sample_project;
use vcue_gui::{read_self_rss_kib, WorkbenchState as S};
use vcue_gui_primitives::controls::Action as A;

fn temp_ws(tag: &str) -> PathBuf {
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    let base = std::env::var("TMPDIR")
        .map(PathBuf::from)
        .unwrap_or_else(|_| std::env::temp_dir());
    let dir = base.join(format!(
        "vcue_mem_budget_r3_{tag}_{}_{}",
        std::process::id(),
        nanos
    ));
    fs::create_dir_all(&dir).expect("create temp workspace dir");
    create_gen09_sample_project(&dir).expect("create gen09 sample project");
    dir
}

#[test]
fn h_playback() {
    let _guard = crate::common::env_guard();
    let d = temp_ws("h");
    let mut s = S::load_workspace(Some(&d));
    s.use_null_audio_backend();
    s.apply_action(A::SelectShot(0));
    s.apply_action(A::TogglePlay);

    let t0 = Instant::now();
    let frame_ms = 1000.0 / 24.0;
    let mut last = Instant::now();
    let mut stalls = Vec::new();
    let mut peak_rss_mib = 0.0_f64;
    let mut advanced = false;

    while t0.elapsed() < Duration::from_secs(6) {
        let elapsed_ms = last.elapsed().as_secs_f64() * 1000.0;
        if elapsed_ms >= frame_ms {
            last = Instant::now();
            let tick_start = Instant::now();
            s.tick_playback(elapsed_ms);
            let tick_ms = tick_start.elapsed().as_millis();
            if tick_ms > 25 {
                stalls.push(tick_ms);
            }
            if s.playhead_frame > 0 {
                advanced = true;
            }
        }
        std::thread::sleep(Duration::from_millis(2));
        let rss = read_self_rss_kib() as f64 / 1024.0;
        peak_rss_mib = peak_rss_mib.max(rss);
    }

    assert!(advanced, "continuous playback must advance playhead_frame");
    assert!(
        stalls.is_empty(),
        "expected ZERO decode stalls > 25ms during 6s 24fps playback, got stalls={stalls:?}"
    );
    assert!(
        peak_rss_mib <= 100.0,
        "Peak RSS {peak_rss_mib:.1} MiB exceeded 100 MiB budget"
    );

    let _ = fs::remove_dir_all(&d);
}
