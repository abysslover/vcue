//! R57 (v0.0.48) regression tests for non-blocking startup, async waveform summary,
//! non-blocking Markdown (`.md`) plan import, and failure/cancellation safety:
//! 1. `new_loading_workspace` opens in <50ms, renders a responsive loading screen while
//!    disk loading runs off the UI thread, and hydrates project + async waveform cleanly.
//! 2. Quitting during in-flight startup exits cleanly; quitting during in-flight `.md`
//!    import preserves unsaved edits on the existing project.
//! 3. Opening another `.md` or workspace folder while a slower load is in flight cleanly
//!    supersedes the stale worker via generation ID; broken/empty `.md` files report an
//!    error and leave existing project data 100% intact.
//! 4. Importing `.md` into a large (>16 MiB) workspace never stalls the UI thread on full
//!    WAV scans or synchronous `fsync()`.

use cosmic_text::SwashCache;
use std::env;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::thread;
use std::time::{Duration, Instant};
use vcue_audio::wav::{write_wav_file, WavAudio, WavFormat};
use vcue_core::{add_remark, load_remarks, save_v4_workspace_pair};
use vcue_gui::{render_to_buffer, WorkbenchState, WorkbenchTab};
use vcue_gui_primitives::controls::{Action, Controls, FilePickerKind, TextInputTarget};
use vcue_model::{
    Chapter, FileRef, ProjectHistoryV4, ProjectV4, QualityTier, RemarkContext, Shot, Take,
    TakeOrigin, SCHEMA_PROJECT_V4,
};

static NEXT_ID: AtomicU64 = AtomicU64::new(1);

fn temp_dir(tag: &str) -> PathBuf {
    let n = NEXT_ID.fetch_add(1, Ordering::Relaxed);
    let base = env::var_os("TMPDIR")
        .map(PathBuf::from)
        .unwrap_or_else(env::temp_dir);
    let dir = base.join(format!("vcue_r57_{tag}_{}_{n}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).expect("mkdir temp_dir");
    dir
}

fn write_simple_project(ws: &Path, chapter_id: &str, title: &str, shot_id: &str, shot_title: &str) {
    fs::create_dir_all(ws).expect("mkdir ws");
    let proj = ProjectV4 {
        schema: SCHEMA_PROJECT_V4.to_string(),
        chapter: Chapter {
            schema: "vcue.chapter/v4".to_string(),
            id: chapter_id.to_string(),
            title: title.to_string(),
            fps: 24,
            width: 1280,
            height: 720,
            shot_ids: vec![shot_id.to_string()],
            bgm_regions: Vec::new(),
            bgm_candidates: Vec::new(),
            selected_bgm_candidate_id: None,
            script: Vec::new(),
            bgm_mix: None,
            bgm_dips: Vec::new(),
        },
        sheets: Vec::new(),
        lines: Vec::new(),
        shots: vec![Shot {
            id: shot_id.to_string(),
            title: shot_title.to_string(),
            direction: "Wide shot".to_string(),
            duration_frames: 48,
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
            act_label: Some("Act 1".to_string()),
        }],
        takes: Vec::new(),
        repairs: Vec::new(),
        sets: Vec::new(),
        objects: Vec::new(),
    };
    save_v4_workspace_pair(ws, &proj, &ProjectHistoryV4::new()).expect("save simple workspace");
}

fn sample_plan_md(title: &str, shot_title: &str) -> String {
    format!(
        "# {title}\n\n## Characters\n| Character | Age | Outfit | Voice |\n|---|---|---|---|\n| Noah | 600 | Linen robe | Deep calm |\n\n## Scene 1: {shot_title}\nNoah: First spoken line.\n\n## Scene 2: Quiet Ending\nNoah: Final line.\n"
    )
}

fn wait_until(state: &mut WorkbenchState, timeout: Duration, pred: impl Fn(&WorkbenchState) -> bool) -> bool {
    let deadline = Instant::now() + timeout;
    while Instant::now() < deadline {
        state.poll_background_tasks();
        if pred(state) {
            return true;
        }
        thread::sleep(Duration::from_millis(10));
    }
    state.poll_background_tasks();
    pred(state)
}

#[test]
fn r57_new_loading_workspace_is_instant_responsive_and_loads_in_background() {
    let _env_read = crate::common::env_read_guard();
    let ws = temp_dir("startup_async");
    write_simple_project(&ws, "ch_fast", "Startup Chapter", "sh_01", "First Shot");

    let t0 = Instant::now();
    let mut state = WorkbenchState::new_loading_workspace(Some(&ws), Some("ko"));
    let open_ms = t0.elapsed().as_millis();
    assert!(
        open_ms < 250,
        "new_loading_workspace must return immediately without blocking on disk, took {open_ms}ms"
    );
    assert!(state.is_startup_loading());
    assert!(!state.project_loaded);

    // While background load runs, loading screen renders cleanly and UI actions respond immediately!
    let mut controls = Controls::default();
    let mut fs = crate::common::font_system();
    let mut swash = SwashCache::new();
    let mut buf = vec![0u32; 1280 * 720];
    render_to_buffer(&state, &mut controls, &mut fs, &mut swash, &mut buf, 1280, 720);
    let prev_theme = state.theme_choice;
    state.apply_action(Action::ToggleTheme);
    assert_ne!(state.theme_choice, prev_theme, "UI must respond while loading");

    // Wait for background load to finish.
    assert!(
        wait_until(&mut state, Duration::from_secs(5), |s| !s.is_startup_loading() && s.project_loaded),
        "background workspace load did not finish in time"
    );
    assert_eq!(state.project.chapter.title, "Startup Chapter");
    assert_eq!(state.project.shots.len(), 1);

    // Waveform also finishes off the UI thread.
    assert!(
        wait_until(&mut state, Duration::from_secs(5), |s| !s.is_waveform_loading() && !s.v0.waveform.peaks.is_empty()),
        "background waveform worker did not finish"
    );

    let _ = fs::remove_dir_all(&ws);
}

#[test]
fn r57_quit_during_loading_exits_cleanly_and_protects_unsaved_edits_during_md_import() {
    let _env_read = crate::common::env_read_guard();
    // 1. Quitting during initial slow workspace load exits cleanly and quickly.
    let ws1 = temp_dir("quit_startup");
    write_simple_project(&ws1, "ch_q1", "Quit Startup", "sh_01", "Shot 1");
    let mut s1 = WorkbenchState::new_loading_workspace(Some(&ws1), Some("ko"));
    s1.set_startup_test_delay(Duration::from_millis(250));
    let t0 = Instant::now();
    let should_exit = s1.apply_action(Action::Quit);
    assert!(should_exit, "Quit during clean initial startup load should exit immediately");
    assert!(
        t0.elapsed() < Duration::from_millis(200),
        "Quit during slow startup load must not wait for background worker"
    );
    drop(s1);

    // 2. Quitting during slow .md import into a dirty project preserves unsaved edits!
    let ws2 = temp_dir("quit_md_dirty");
    write_simple_project(&ws2, "ch_q2", "Existing Work", "sh_01", "Original Title");
    let md_path = ws2.join("incoming.md");
    fs::write(&md_path, sample_plan_md("Incoming Plan", "New Scene")).expect("write md");

    let mut s2 = WorkbenchState::load_workspace_with_lang(Some(&ws2), Some("ko"));
    s2.set_async_io_enabled(true);
    s2.set_md_import_test_delay(Duration::from_millis(250));

    // Make an unsaved edit to existing shot title.
    s2.apply_action(Action::SelectTab(WorkbenchTab::Chapter as usize));
    s2.apply_action(Action::FocusTextInput(TextInputTarget::ShotTitle));
    s2.apply_action(Action::CommitText(" [Edited]".to_string()));
    assert!(s2.project.shots[0].title.contains("[Edited]"));
    s2.dirty = true;

    // Trigger async .md import -> returns immediately while worker runs.
    s2.apply_action(Action::OpenFilePicker(FilePickerKind::PlanMarkdown));
    if let Some(ref mut fp) = s2.file_picker {
        fp.entries = vec![md_path.clone()];
    }
    let t_pick = Instant::now();
    s2.apply_action(Action::PickBrowserFile(0));
    assert!(
        t_pick.elapsed() < Duration::from_millis(100),
        "async PickBrowserFile(.md) must not block UI thread"
    );
    assert!(s2.is_md_import_busy());

    // Actually trigger window close / quit while slow .md import is still in flight!
    // Must flush/save existing edits cleanly, cancel the in-flight .md import, and leave
    // on-disk vcue_project.json intact with the user's unsaved edit (never corrupted or half-merged).
    let closed = vcue_gui::handle_close_requested(&mut s2);
    assert!(closed, "handle_close_requested during in-flight .md import should flush and allow close");
    drop(s2);

    // Wait past the cancelled .md worker delay to ensure it does not touch disk after quit.
    thread::sleep(Duration::from_millis(320));
    let disk_proj1 = ProjectV4::load(ws1.join("vcue_project.json")).expect("reload ws1 after quit");
    assert_eq!(disk_proj1.chapter.title, "Quit Startup");
    let disk_proj2 = ProjectV4::load(ws2.join("vcue_project.json")).expect("reload ws2 after quit");
    assert_eq!(disk_proj2.chapter.title, "Existing Work", "cancelled .md must not overwrite disk");
    assert!(
        disk_proj2.shots[0].title.contains("[Edited]"),
        "unsaved title edit must be saved to disk on close during .md import, got: {}",
        disk_proj2.shots[0].title
    );
    let _ = fs::remove_dir_all(&ws1);
    let _ = fs::remove_dir_all(&ws2);
}

#[test]
fn r57_reopening_another_file_supersedes_stale_load_and_broken_md_preserves_project() {
    let _env_read = crate::common::env_read_guard();
    let ws_a = temp_dir("supersede_a");
    let ws_b = temp_dir("supersede_b");
    write_simple_project(&ws_a, "ch_a", "Chapter A", "sh_a", "Shot A");
    write_simple_project(&ws_b, "ch_b", "Chapter B", "sh_b", "Shot B");

    let md_broken = ws_a.join("broken.md");
    fs::write(&md_broken, "   \n\n  ").expect("write empty broken md");
    let md_first = ws_a.join("first.md");
    fs::write(&md_first, sample_plan_md("Plan First", "First Scene")).expect("write first md");
    let md_second = ws_a.join("second.md");
    fs::write(&md_second, sample_plan_md("Plan Second", "Second Scene")).expect("write second md");

    // 1. Broken/empty .md reports error and preserves existing project 100%!
    let mut state = WorkbenchState::load_workspace_with_lang(Some(&ws_a), Some("ko"));
    state.set_async_io_enabled(true);
    state.apply_action(Action::OpenFilePicker(FilePickerKind::PlanMarkdown));
    if let Some(ref mut fp) = state.file_picker {
        fp.entries = vec![md_broken.clone()];
    }
    state.apply_action(Action::PickBrowserFile(0));
    assert!(wait_until(&mut state, Duration::from_secs(5), |s| !s.is_md_import_busy()));
    assert_eq!(state.project.chapter.title, "Chapter A");
    assert_eq!(state.project.shots.len(), 1);
    assert_eq!(state.project.shots[0].title, "Shot A");

    // 2. Opening md_second while slow md_first is in flight supersedes md_first!
    state.set_md_import_test_delay(Duration::from_millis(200));
    state.apply_action(Action::OpenFilePicker(FilePickerKind::PlanMarkdown));
    if let Some(ref mut fp) = state.file_picker {
        fp.entries = vec![md_first.clone()];
    }
    state.apply_action(Action::PickBrowserFile(0));
    assert!(state.is_md_import_busy());

    // Immediately open md_second with zero delay!
    state.set_md_import_test_delay(Duration::ZERO);
    state.apply_action(Action::OpenFilePicker(FilePickerKind::PlanMarkdown));
    if let Some(ref mut fp) = state.file_picker {
        fp.entries = vec![md_second.clone()];
    }
    state.apply_action(Action::PickBrowserFile(0));
    assert!(wait_until(
        &mut state,
        Duration::from_secs(5),
        |s| !s.is_md_import_busy() && s.project.chapter.title == "Plan Second"
    ));
    // Wait briefly to confirm stale md_first does NOT overwrite md_second.
    thread::sleep(Duration::from_millis(260));
    state.poll_background_tasks();
    assert_eq!(
        state.project.chapter.title, "Plan Second",
        "stale first .md load must never overwrite newer second .md load"
    );

    // 3. Reopening ws_b while slow ws_a reload is in flight lands cleanly on ws_b!
    state.set_startup_test_delay(Duration::from_millis(200));
    state.apply_action(Action::OpenFilePicker(FilePickerKind::ProjectFolder));
    if let Some(ref mut fp) = state.file_picker {
        fp.current_dir = ws_a.clone();
    }
    state.apply_action(Action::ConfirmPickerFolder);
    assert!(state.is_startup_loading());

    state.set_startup_test_delay(Duration::ZERO);
    state.apply_action(Action::OpenFilePicker(FilePickerKind::ProjectFolder));
    if let Some(ref mut fp) = state.file_picker {
        fp.current_dir = ws_b.clone();
    }
    state.apply_action(Action::ConfirmPickerFolder);
    assert!(wait_until(
        &mut state,
        Duration::from_secs(5),
        |s| !s.is_startup_loading() && s.project.chapter.id == "ch_b"
    ));
    thread::sleep(Duration::from_millis(260));
    state.poll_background_tasks();
    assert_eq!(
        state.project.chapter.id, "ch_b",
        "stale ws_a load must never overwrite newer ws_b load"
    );

    let _ = fs::remove_dir_all(&ws_a);
    let _ = fs::remove_dir_all(&ws_b);
}

#[test]
fn r57_md_import_into_large_workspace_skips_sync_wav_rescan_and_stays_fast() {
    let _env_read = crate::common::env_read_guard();
    let ws = temp_dir("large_ws_md");
    let media_dir = ws.join("media");
    fs::create_dir_all(&media_dir).expect("mkdir media");
    // Create an 18 MiB file (> 16 MiB large workspace threshold) referenced by a take.
    let big_mp4 = media_dir.join("big_take.mp4");
    fs::write(&big_mp4, vec![0u8; 18 * 1024 * 1024]).expect("write 18MiB file");
    let fref = FileRef {
        path: "media/big_take.mp4".to_string(),
        sha256: "0".repeat(64),
    };
    let proj = ProjectV4 {
        schema: SCHEMA_PROJECT_V4.to_string(),
        chapter: Chapter {
            schema: "vcue.chapter/v4".to_string(),
            id: "ch_large".to_string(),
            title: "Large Chapter".to_string(),
            fps: 24,
            width: 1280,
            height: 720,
            shot_ids: vec!["sh_01".to_string()],
            bgm_regions: Vec::new(),
            bgm_candidates: Vec::new(),
            selected_bgm_candidate_id: None,
            script: Vec::new(),
            bgm_mix: None,
            bgm_dips: Vec::new(),
        },
        sheets: Vec::new(),
        lines: Vec::new(),
        shots: vec![Shot {
            id: "sh_01".to_string(),
            title: "Big Shot".to_string(),
            direction: "Wide".to_string(),
            duration_frames: 48,
            lines: Vec::new(),
            sheet_ids: Vec::new(),
            selected_take_id: Some("tk_big".to_string()),
            approved_take_id: None,
            quality_tier: QualityTier::Standard,
            blocking: None,
            first_frames: Vec::new(),
            selected_first_frame_id: None,
            approved_first_frame_id: None,
            no_first_frame: true,
            part_label: None,
            act_label: Some("Act 1".to_string()),
        }],
        takes: vec![Take {
            id: "tk_big".to_string(),
            shot_id: "sh_01".to_string(),
            origin: TakeOrigin::Imported,
            video: fref,
            in_frame: 0,
            frame_count: 48,
            parent_take_id: None,
            repair_id: None,
            recipe: None,
            quality_tier: Some(QualityTier::Standard),
            first_frame_sha256: None,
        }],
        repairs: Vec::new(),
        sets: Vec::new(),
        objects: Vec::new(),
    };
    save_v4_workspace_pair(&ws, &proj, &ProjectHistoryV4::new()).expect("save large ws");

    let md_path = ws.join("plan_update.md");
    fs::write(&md_path, sample_plan_md("Large Plan Update", "Added Scene")).expect("write md");

    let mut state = WorkbenchState::load_workspace_with_lang(Some(&ws), Some("ko"));
    state.set_async_io_enabled(true);
    state.apply_action(Action::OpenFilePicker(FilePickerKind::PlanMarkdown));
    if let Some(ref mut fp) = state.file_picker {
        fp.entries = vec![md_path.clone()];
    }

    let t_dispatch = Instant::now();
    state.apply_action(Action::PickBrowserFile(0));
    let dispatch_ms = t_dispatch.elapsed().as_millis();
    assert!(
        dispatch_ms < 50,
        "PickBrowserFile(.md) dispatch must be non-blocking, took {dispatch_ms}ms"
    );

    let mut max_poll_ms = 0u128;
    let deadline = Instant::now() + Duration::from_secs(5);
    while Instant::now() < deadline {
        let tp = Instant::now();
        state.poll_background_tasks();
        max_poll_ms = max_poll_ms.max(tp.elapsed().as_millis());
        if !state.is_md_import_busy() && state.project.chapter.title == "Large Plan Update" {
            break;
        }
        thread::sleep(Duration::from_millis(10));
    }
    assert_eq!(state.project.chapter.title, "Large Plan Update");
    assert!(
        state.line_audio_cache.is_empty() && state.prefilter_cache.is_empty(),
        "large workspace .md import must NOT eagerly scan WAV audio caches on the UI thread"
    );
    assert!(
        max_poll_ms < 500,
        "applying parsed .md on UI thread stalled for {max_poll_ms}ms"
    );

    let _ = fs::remove_dir_all(&ws);
}

#[test]
fn r57_loading_blocks_save_and_selection_and_preserves_external_candidates_and_remarks() {
    let _env_read = crate::common::env_read_guard();
    let ws = temp_dir("ext_candidate_guard");
    write_simple_project(&ws, "ch_ext", "External Guard", "sh_01", "Shot One");
    // Seed an existing remark in vcue_remarks.json.
    let _ = add_remark(&ws, "Keep this existing remark", RemarkContext::default())
        .expect("seed remark");

    // Start slow async load -> verify save & selection changes are blocked while loading!
    let mut state = WorkbenchState::new_loading_workspace(Some(&ws), Some("ko"));
    state.set_startup_test_delay(Duration::from_millis(180));
    assert!(state.is_startup_loading());
    state.apply_action(Action::SelectShot(0));
    state.apply_action(Action::SaveTimeline);
    assert!(!state.dirty);

    // Wait for initial load to finish.
    assert!(wait_until(
        &mut state,
        Duration::from_secs(5),
        |s| !s.is_startup_loading() && s.project_loaded
    ));

    // Simulate external `render-batch-queue` adding a new candidate take on disk while UI is open!
    let mut disk_proj = ProjectV4::load(ws.join("vcue_project.json")).expect("load disk proj");
    disk_proj.takes.push(Take {
        id: "tk_external_batch".to_string(),
        shot_id: "sh_01".to_string(),
        origin: TakeOrigin::Generated,
        video: FileRef {
            path: "media/ext_batch.mp4".to_string(),
            sha256: "a".repeat(64),
        },
        in_frame: 0,
        frame_count: 48,
        parent_take_id: None,
        repair_id: None,
        recipe: None,
        quality_tier: Some(QualityTier::Standard),
        first_frame_sha256: None,
    });
    disk_proj
        .save_atomic(ws.join("vcue_project.json"))
        .expect("external writer save");

    // Now import a .md plan asynchronously and let it persist -> MUST merge disk and keep BOTH
    // the externally added `tk_external_batch` AND the existing `vcue_remarks.json`!
    let md_path = ws.join("plan_merge.md");
    fs::write(&md_path, sample_plan_md("Merged Plan", "Added Scene")).expect("write md");
    state.apply_action(Action::OpenFilePicker(FilePickerKind::PlanMarkdown));
    if let Some(ref mut fp) = state.file_picker {
        fp.entries = vec![md_path.clone()];
    }
    state.apply_action(Action::PickBrowserFile(0));
    assert!(wait_until(
        &mut state,
        Duration::from_secs(5),
        |s| !s.is_md_import_busy() && s.project.chapter.title == "Merged Plan"
    ));
    assert!(state.apply_action(Action::ForceQuit));

    let saved = ProjectV4::load(ws.join("vcue_project.json")).expect("reload saved proj");
    assert!(
        saved.takes.iter().any(|t| t.id == "tk_external_batch"),
        "saving after async load / .md import MUST preserve externally added render-batch candidate"
    );
    let rem = load_remarks(&ws).expect("reload remarks");
    assert_eq!(rem.remarks.len(), 1);
    assert_eq!(rem.remarks[0].text, "Keep this existing remark");

    let _ = fs::remove_dir_all(&ws);
}

#[test]
fn r57_waveform_disk_cache_hits_and_invalidates_on_wav_change() {
    let _env_read = crate::common::env_read_guard();
    let ws = temp_dir("wave_cache");
    let audio_dir = ws.join("audio");
    fs::create_dir_all(&audio_dir).expect("mkdir audio");
    let wav_path = audio_dir.join("bgm.wav");
    write_wav_file(
        &wav_path,
        &WavAudio {
            sample_rate: 48_000,
            channels: 1,
            samples: vec![0.25; 48_000],
        },
        WavFormat::Pcm16,
    )
    .expect("write wav");
    let wav_ref = FileRef::from_file(&wav_path, "audio/bgm.wav").expect("hash wav");

    let mut proj = ProjectV4 {
        schema: SCHEMA_PROJECT_V4.to_string(),
        chapter: Chapter {
            schema: "vcue.chapter/v4".to_string(),
            id: "ch_wc".to_string(),
            title: "Wave Cache".to_string(),
            fps: 24,
            width: 1280,
            height: 720,
            shot_ids: vec!["sh_01".to_string()],
            bgm_regions: Vec::new(),
            bgm_candidates: vec![vcue_model::BgmCandidate {
                id: "bgm_1".to_string(),
                label: "Theme".to_string(),
                audio: wav_ref,
                duration_sec: 1,
                seed: 1,
                prompt: "Calm".to_string(),
                structure: "A".to_string(),
                recipe: None,
            }],
            selected_bgm_candidate_id: Some("bgm_1".to_string()),
            script: Vec::new(),
            bgm_mix: None,
            bgm_dips: Vec::new(),
        },
        sheets: Vec::new(),
        lines: Vec::new(),
        shots: vec![Shot {
            id: "sh_01".to_string(),
            title: "Shot 1".to_string(),
            direction: "Wide".to_string(),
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
        }],
        takes: Vec::new(),
        repairs: Vec::new(),
        sets: Vec::new(),
        objects: Vec::new(),
    };
    save_v4_workspace_pair(&ws, &proj, &ProjectHistoryV4::new()).expect("save ws");

    let mut s1 = WorkbenchState::new_loading_workspace(Some(&ws), Some("ko"));
    assert!(wait_until(
        &mut s1,
        Duration::from_secs(5),
        |s| !s.is_startup_loading() && !s.is_waveform_loading() && !s.v0.waveform.peaks.is_empty()
    ));
    let cache_file = ws.join("work/preview_audio/vcue_waveform_cache.json");
    assert!(cache_file.is_file(), "WaveformWorker must write disk cache file");
    let first_fp = fs::read_to_string(&cache_file).expect("read cache");

    // Mutate WAV size -> cache fingerprint MUST invalidate and recompute!
    write_wav_file(
        &wav_path,
        &WavAudio {
            sample_rate: 48_000,
            channels: 1,
            samples: vec![0.60; 96_000],
        },
        WavFormat::Pcm16,
    )
    .expect("rewrite wav");
    proj.chapter.bgm_candidates[0].duration_sec = 2;
    save_v4_workspace_pair(&ws, &proj, &ProjectHistoryV4::new()).expect("resave ws");

    let mut s2 = WorkbenchState::new_loading_workspace(Some(&ws), Some("ko"));
    assert!(wait_until(
        &mut s2,
        Duration::from_secs(5),
        |s| !s.is_startup_loading() && !s.is_waveform_loading() && !s.v0.waveform.peaks.is_empty()
    ));
    let second_fp = fs::read_to_string(&cache_file).expect("read cache 2");
    assert_ne!(
        first_fp, second_fp,
        "waveform disk cache must invalidate and update when WAV size/mtime changes"
    );

    let _ = fs::remove_dir_all(&ws);
}
