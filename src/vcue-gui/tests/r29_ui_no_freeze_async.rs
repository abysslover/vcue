//! Regression tests for R29 GUI freeze elimination:
//! - 76-shot / 299-take synthetic workspace on the Video tab: external save hot-reload,
//!   shot selection, and version selection MUST all finish in <= 100 ms on the window thread
//!   with 0 full-media reads (measured via `/proc/thread-self/io` when available).
//! - Unchanged `take_hash_cache` entries survive external hot-reloads.
//! - Slow-read simulation: UI thread returns immediately in loading state ("불러오는 중"),
//!   and stale late worker results NEVER overwrite a newer selection (request-ID guard).
//! - Rapid consecutive external saves coalesce into a single reload.
//! - Tampered MP4 files remain strictly blocked (never decoded/displayed).

use std::env;
use std::fs;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant};
use vcue_core::{create_gen09_sample_project, load_v4_workspace, save_v4_workspace_pair};
use vcue_gui::{WorkbenchState, WorkbenchTab};
use vcue_gui_primitives::controls::Action;
use vcue_model::{
    sha256_file, FileRef, QualityTier, Repair, RepairAfter, Shot, Take, TakeOrigin,
    PROJECT_V4_FILENAME,
};

static NEXT_ID: AtomicU64 = AtomicU64::new(1);

fn temp_ws(tag: &str) -> PathBuf {
    let n = NEXT_ID.fetch_add(1, Ordering::Relaxed);
    let base = env::var_os("TMPDIR")
        .map(PathBuf::from)
        .unwrap_or_else(env::temp_dir);
    let dir = base.join(format!("vcue_r29_freeze_{tag}_{}_{n}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).expect("mkdir temp_ws");
    create_gen09_sample_project(&dir).expect("create sample workspace");
    dir
}

fn thread_rchar() -> Option<u64> {
    let raw = fs::read_to_string("/proc/thread-self/io").ok()?;
    raw.lines()
        .find(|l| l.starts_with("rchar:"))
        .and_then(|l| l.split_whitespace().last())
        .and_then(|v| v.parse::<u64>().ok())
}

/// Build a synthetic 76-shot, 299-take workspace with a ~2 MiB padded valid MP4 take file
/// (plus many unique takes pointing at realistic ~1-2 MiB MP4 files) so any accidental
/// synchronous hashing or decoding on the window thread would immediately blow past
/// the byte budget and 100 ms latency threshold.
fn build_76_shot_299_take_synthetic_ws(tag: &str) -> (PathBuf, u64) {
    let ws = temp_ws(tag);
    let (mut proj, hist) = load_v4_workspace(&ws).expect("load sample");

    let base_mp4 = fs::read(ws.join("media/shot1_base.mp4")).expect("read sample mp4");
    let takes_dir = ws.join("media/takes");
    fs::create_dir_all(&takes_dir).expect("mkdir takes");

    // Create 8 distinct ~2 MiB valid MP4s (each padded with an ISO BMFF `free` box at EOF
    // so ffmpeg decodes cleanly while SHA-256 reads the full ~2 MiB per file).
    let pad_len: usize = 2 * 1024 * 1024;
    let mut big_files: Vec<(String, String, u64)> = Vec::new();
    for idx in 0..8usize {
        let mut bytes = base_mp4.clone();
        let box_size = (8 + pad_len) as u32;
        bytes.extend_from_slice(&box_size.to_be_bytes());
        bytes.extend_from_slice(b"free");
        bytes.resize(bytes.len() + pad_len, (idx as u8).wrapping_add(0x31));
        let rel = format!("media/takes/synth_big_{idx:02}.mp4");
        let abs = ws.join(&rel);
        fs::write(&abs, &bytes).expect("write big mp4");
        let sha = sha256_file(&abs).expect("sha big mp4");
        big_files.push((rel, sha, bytes.len() as u64));
    }
    let one_media_bytes = big_files[0].2;

    proj.shots.clear();
    proj.chapter.shot_ids.clear();
    proj.chapter.bgm_regions.clear();
    proj.lines.clear();
    proj.takes.clear();
    proj.repairs.clear();

    let mut total_takes = 0usize;
    for s_idx in 0..76usize {
        let sid = format!("synth_s{:02}", s_idx + 1);
        let takes_for_shot = if s_idx < 71 { 4 } else { 3 }; // 71*4 + 5*3 = 299 takes
        let mut shot_take_ids = Vec::new();
        for t_idx in 0..takes_for_shot {
            let (rel, sha, _) = &big_files[(s_idx + t_idx) % big_files.len()];
            let tid = format!("take_{sid}_v{:02}", t_idx + 1);
            proj.takes.push(Take {
                id: tid.clone(),
                shot_id: sid.clone(),
                origin: TakeOrigin::Generated,
                video: FileRef {
                    path: rel.clone(),
                    sha256: sha.clone(),
                },
                in_frame: 0,
                frame_count: 72,
                parent_take_id: None,
                repair_id: None,
                recipe: None,
                quality_tier: Some(QualityTier::Draft),
                first_frame_sha256: None,
            });
            shot_take_ids.push(tid);
            total_takes += 1;
        }
        let sel = shot_take_ids[0].clone();
        proj.shots.push(Shot {
            id: sid.clone(),
            title: format!("Synth Shot {}", s_idx + 1),
            duration_frames: 72,
            direction: "synthetic test shot".to_string(),
            lines: Vec::new(),
            sheet_ids: Vec::new(),
            part_label: None,
            act_label: None,
            blocking: None,
            first_frames: Vec::new(),
            selected_first_frame_id: None,
            approved_first_frame_id: None,
            no_first_frame: false,
            selected_take_id: Some(sel.clone()),
            approved_take_id: None,
            quality_tier: QualityTier::Draft,
        });
        proj.chapter.shot_ids.push(sid.clone());
        if s_idx == 2 {
            proj.repairs.push(Repair {
                id: "rep_synth_s03".to_string(),
                base_take_id: sel,
                defect: [10, 30],
                before_frame: 8,
                after: RepairAfter::KeepAfter { frame: 32 },
                instruction: "synthetic compare".to_string(),
                candidate_take_ids: shot_take_ids[1..].to_vec(),
                chosen_take_id: None,
            });
        }
    }
    assert_eq!(proj.shots.len(), 76);
    assert_eq!(total_takes, 299);
    save_v4_workspace_pair(&ws, &proj, &hist).expect("save synthetic 76-shot ws");
    (ws, one_media_bytes)
}

#[test]
fn large_76_shot_299_take_reload_shot_and_version_select_stay_under_100ms_and_zero_media_reads() {
    let (ws, one_media_bytes) = build_76_shot_299_take_synthetic_ws("scale76");
    let mut s = WorkbenchState::load_workspace(Some(&ws));
    s.use_null_audio_backend();
    s.apply_action(Action::SelectTab(WorkbenchTab::Video as usize));
    s.wait_for_background_jobs();
    assert!(
        s.current_proxy_frame().is_some(),
        "initial take should finish async verification + decode"
    );

    // 1. Select shots 1, 2, 3 on Video tab: each must stay <= 100ms and read < 1 full media file (0 MP4 reads!)
    for idx in 1..=3usize {
        let r0 = thread_rchar();
        let t0 = Instant::now();
        s.apply_action(Action::SelectShot(idx));
        let elapsed_ms = t0.elapsed().as_millis();
        let bytes_read = thread_rchar().zip(r0).map(|(b, a)| b.saturating_sub(a));
        assert!(
            elapsed_ms <= 100,
            "SelectShot({idx}) took {elapsed_ms}ms (> 100ms)"
        );
        if let Some(b) = bytes_read {
            assert!(
                b < one_media_bytes / 2,
                "SelectShot({idx}) read {b} bytes on window thread (expected 0 full-media reads; 1 MP4 = {one_media_bytes} bytes)"
            );
        }
    }
    s.apply_action(Action::SelectShot(2));
    s.wait_for_background_jobs();
    assert!(s.current_proxy_frame().is_some());

    // 2. External vcue_project.json saves (3x): each poll_external_disk_changes() must stay <= 100ms
    //    and read ONLY JSON metadata (NEVER re-hashing 299 takes on the window thread!)
    let pj = ws.join(PROJECT_V4_FILENAME);
    let pj_size = fs::metadata(&pj).unwrap().len();
    for k in 0..3 {
        let raw = fs::read_to_string(&pj).unwrap();
        std::thread::sleep(Duration::from_millis(15));
        fs::write(&pj, format!("{raw}\n")).unwrap();

        let r0 = thread_rchar();
        let t0 = Instant::now();
        let reloaded = s.poll_external_disk_changes();
        let elapsed_ms = t0.elapsed().as_millis();
        let bytes_read = thread_rchar().zip(r0).map(|(b, a)| b.saturating_sub(a));
        assert!(reloaded, "reload {k} must detect external save");
        assert!(
            elapsed_ms <= 100,
            "external reload {k} took {elapsed_ms}ms (> 100ms)"
        );
        if let Some(b) = bytes_read {
            // Allow project + history + remarks JSON reads (< 4x project.json + 256 KiB), strictly 0 media reads.
            let max_json_budget = pj_size * 4 + 256 * 1024;
            assert!(
                b < max_json_budget.min(one_media_bytes),
                "external reload {k} read {b} bytes on window thread (media file={one_media_bytes}, json={pj_size})"
            );
        }
        // Unchanged active take's hash + proxy window stay valid immediately across reload!
        assert!(
            s.current_proxy_frame().is_some(),
            "reload {k} should preserve verified proxy frame for unchanged take"
        );
    }

    // 3. Version selection (SelectCompareTake 1): must stay <= 100ms and read 0 media bytes on window thread!
    let r0 = thread_rchar();
    let t0 = Instant::now();
    s.apply_action(Action::SelectCompareTake(1));
    let elapsed_ms = t0.elapsed().as_millis();
    let bytes_read = thread_rchar().zip(r0).map(|(b, a)| b.saturating_sub(a));
    assert!(
        elapsed_ms <= 100,
        "SelectCompareTake(1) took {elapsed_ms}ms (> 100ms)"
    );
    if let Some(b) = bytes_read {
        assert!(
            b < one_media_bytes / 2,
            "SelectCompareTake(1) read {b} bytes on window thread (expected 0 full-media reads)"
        );
    }
    s.wait_for_background_jobs();
    assert!(
        s.current_proxy_frame().is_some(),
        "version 1 must decode cleanly in background"
    );

    let _ = fs::remove_dir_all(&ws);
}

#[test]
fn slow_read_shows_loading_protects_request_id_coalesces_saves_and_blocks_tamper() {
    let ws = temp_ws("slow_and_tamper");
    let mut s = WorkbenchState::load_workspace(Some(&ws));
    s.use_null_audio_backend();
    s.apply_action(Action::SelectTab(WorkbenchTab::Video as usize));
    s.wait_for_background_jobs();

    // Inject 220ms artificial slow disk/worker read latency
    s.set_async_io_test_delay(Duration::from_millis(220));

    // 1. Rapid shot switch under 220ms slow I/O: UI thread returns in < 50ms with loading state,
    //    and late stale result from Shot A MUST NOT overwrite Shot B!
    let orig_idx = s.selected_shot;
    let other_idx = if orig_idx == 0 { 1 } else { 0 };
    let t0 = Instant::now();
    s.apply_action(Action::SelectShot(other_idx));
    assert!(t0.elapsed().as_millis() <= 50, "SelectShot({other_idx}) blocked UI thread");
    assert!(s.is_proxy_loading(), "must expose loading state while worker runs");

    // Immediately switch back to orig_idx while other_idx is still delayed on the worker
    let t1 = Instant::now();
    s.apply_action(Action::SelectShot(orig_idx));
    assert!(t1.elapsed().as_millis() <= 50, "SelectShot({orig_idx}) blocked UI thread");
    let expected_tid = s
        .current_shot()
        .and_then(|sh| sh.selected_take_id.clone())
        .expect("orig shot take");

    s.wait_for_background_jobs();
    assert!(!s.is_proxy_loading());
    assert_eq!(
        s.proxy_take_id.as_deref(),
        Some(expected_tid.as_str()),
        "stale worker result must NEVER overwrite newer shot selection"
    );
    assert!(s.current_proxy_frame().is_some());

    // 2. Coalescing rapid consecutive external saves within debounce window
    s.set_async_io_test_delay(Duration::ZERO);
    let pj = ws.join(PROJECT_V4_FILENAME);
    let debounce = Duration::from_millis(120);
    let mut reloads = 0usize;
    for _ in 0..4 {
        let raw = fs::read_to_string(&pj).unwrap();
        fs::write(&pj, format!("{raw}\n")).unwrap();
        if s.poll_external_disk_changes_coalesced(debounce) {
            reloads += 1;
        }
        std::thread::sleep(Duration::from_millis(15));
    }
    assert_eq!(reloads, 0, "rapid burst saves must be coalesced before debounce elapses");
    std::thread::sleep(Duration::from_millis(140));
    assert!(
        s.poll_external_disk_changes_coalesced(debounce),
        "coalesced burst must trigger exactly one reload after settling"
    );
    assert!(
        !s.poll_external_disk_changes_coalesced(debounce),
        "no duplicate reload after coalesced burst settles"
    );

    // 3. Tampered MP4 file on disk MUST still be strictly blocked (never decoded/displayed and
    //    NEVER approved before or after async hash verification finishes!)
    s.wait_for_background_jobs();
    // Pick an unapproved shot so we prove tampered MP4 cannot become approved before or after check
    let tamper_idx = s
        .project
        .chapter
        .shot_ids
        .iter()
        .position(|sid| s.project.shot(sid).is_some_and(|sh| sh.approved_take_id.is_none()))
        .expect("sample workspace has an unapproved shot");
    let switch_away_idx = if tamper_idx == 0 { 1 } else { 0 };
    s.apply_action(Action::SelectShot(switch_away_idx));
    s.wait_for_background_jobs();

    let shot_take = s
        .project
        .takes
        .iter()
        .find(|t| t.shot_id == s.project.chapter.shot_ids[tamper_idx])
        .expect("unapproved shot take")
        .clone();
    let tampered_path: PathBuf = ws.join(&shot_take.video.path);
    let mut corrupted = fs::read(&tampered_path).expect("read shot mp4");
    corrupted.push(0xFF);
    fs::write(&tampered_path, &corrupted).expect("tamper mp4 on disk");

    s.set_async_io_test_delay(Duration::from_millis(220));
    s.apply_action(Action::SelectShot(tamper_idx));
    assert!(s.current_shot().unwrap().approved_take_id.is_none());
    assert!(
        s.current_proxy_frame().is_none(),
        "unverified/tampered take must never display a frame before hash check"
    );
    // Attempt approval BEFORE async background verification completes -> MUST be blocked!
    s.apply_action(Action::ApproveSelectedTake);
    assert!(
        s.current_shot().unwrap().approved_take_id.is_none(),
        "tampered MP4 must NEVER be approved before verification finishes"
    );
    assert!(
        s.status_line.contains("SHA-256 mismatch"),
        "expected tamper warning on premature approve, got: {}",
        s.status_line
    );
    s.wait_for_background_jobs();
    assert!(
        s.current_proxy_frame().is_none(),
        "tampered MP4 must stay blocked after async hash verification"
    );
    // Attempt approval AFTER async verification completes -> MUST still be blocked!
    s.apply_action(Action::ApproveSelectedTake);
    assert!(
        s.current_shot().unwrap().approved_take_id.is_none(),
        "tampered MP4 must NEVER be approved after verification finishes"
    );
    assert!(
        s.status_line.contains("SHA-256 mismatch"),
        "expected tamper warning in status_line, got: {}",
        s.status_line
    );

    let _ = fs::remove_dir_all(&ws);
}
