use serde_json::{json, Value};
use std::fs::{self, File};
use std::io::BufReader;
use std::path::PathBuf;
use std::sync::{Mutex, MutexGuard};
use std::time::{SystemTime, UNIX_EPOCH};

static WORKBENCH_SERIAL: Mutex<()> = Mutex::new(());

fn serial_guard() -> MutexGuard<'static, ()> {
    WORKBENCH_SERIAL.lock().unwrap_or_else(|e| e.into_inner())
}
use vcue_audio::AudioSinkBackend;
use vcue_audio::wav::{write_wav_file, WavAudio, WavFormat};
use vcue_gui::{read_self_rss_kib, render_frame_to_png, SeamLoopMode, WorkbenchState, WorkbenchTab};
use vcue_gui_primitives::controls::Action;
use vcue_model::{
    load_json, save_json_atomic, FileRef, ProjectV4, QualityTier, ShotTierStatus, StaleStatus,
    HISTORY_V4_FILENAME, PROJECT_V4_FILENAME,
};
use vcue_splice::{find_ffmpeg_bin, run_generate_synthetic_test_mp4, PROXY_HEIGHT, PROXY_WIDTH};

fn unique_test_dir(tag: &str) -> PathBuf {
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    let base = std::env::var("TMPDIR")
        .map(PathBuf::from)
        .unwrap_or_else(|_| std::env::temp_dir());
    let dir = base.join(format!(
        "vcue_gui_v4_test_{}_{}_{}",
        tag,
        std::process::id(),
        nanos
    ));
    fs::create_dir_all(&dir).expect("create temp test dir");
    dir
}

fn seed_real_v4_workspace(dir: &PathBuf) {
    let seed = WorkbenchState::demo(None);
    seed.project
        .save_atomic(dir.join(PROJECT_V4_FILENAME))
        .expect("write vcue_project.json");
    seed.history
        .save_atomic(dir.join(HISTORY_V4_FILENAME))
        .expect("write vcue_history.json");
}

#[test]
fn empty_and_corrupt_workspace_never_falls_back_to_demo_or_overwrites() {
    // 1. Empty dir without --demo opens welcoming Start Screen (no scary load_errors, no demo fallback)
    let empty_dir = unique_test_dir("empty_ws");
    let mut state = WorkbenchState::load_workspace(Some(&empty_dir));
    assert!(!state.is_demo);
    assert!(!state.project_loaded);
    assert!(state.missing_project);
    assert!(state.project.shots.is_empty());
    assert!(state.project.takes.is_empty());
    assert!(state.project.sheets.is_empty());
    assert!(state.load_errors.is_empty());
    state.apply_action(Action::SaveTimeline);
    assert!(!empty_dir.join(PROJECT_V4_FILENAME).exists());

    // 2. Corrupt vcue_project.json must NOT be overwritten on SaveTimeline
    let corrupt_dir = unique_test_dir("corrupt_ws");
    let corrupt_path = corrupt_dir.join(PROJECT_V4_FILENAME);
    fs::write(&corrupt_path, "{ invalid v4 json !!!").expect("write corrupt json");

    let mut corrupt_state = WorkbenchState::load_workspace(Some(&corrupt_dir));
    assert!(!corrupt_state.is_demo);
    assert!(!corrupt_state.project_loaded);
    assert!(!corrupt_state.missing_project);
    assert!(corrupt_state.project.shots.is_empty());
    assert!(corrupt_state
        .load_errors
        .iter()
        .any(|e| e.contains(PROJECT_V4_FILENAME)));

    corrupt_state.apply_action(Action::SaveTimeline);
    assert!(
        corrupt_state.status_line.to_ascii_lowercase().contains("blocked")
            || corrupt_state.status_line.contains("저장 차단"),
        "expected save-blocked status, got: {}",
        corrupt_state.status_line
    );
    let disk_raw = fs::read_to_string(&corrupt_path).expect("read corrupt json");
    assert_eq!(disk_raw, "{ invalid v4 json !!!");

    let _ = fs::remove_dir_all(&empty_dir);
    let _ = fs::remove_dir_all(&corrupt_dir);
}

#[test]
fn escape_cancel_active_stops_playback_and_never_quits() {
    let mut state = WorkbenchState::demo(None);
    state.playing = true;
    state.show_diagnostics = true;
    state.seam_loop = SeamLoopMode::Before { start: 8, end: 56 };

    let should_quit = state.apply_action(Action::CancelActive);
    assert!(!should_quit, "Esc / CancelActive must NEVER quit VCUE");
    assert!(!state.playing);
    assert_eq!(state.seam_loop, SeamLoopMode::None);
    assert!(!state.show_diagnostics);

    // Explicit Quit returns true
    assert!(state.apply_action(Action::Quit));
}

#[test]
fn keep_after_dual_seam_review_gate_and_non_destructive_adopt() {
    let _guard = serial_guard();
    let Ok(ffmpeg) = find_ffmpeg_bin() else {
        return;
    };
    let dir = unique_test_dir("dual_seam_gate");
    let mut seed = WorkbenchState::demo(None);
    let takes_dir = dir.join("takes");
    fs::create_dir_all(&takes_dir).expect("create takes dir");
    run_generate_synthetic_test_mp4(&ffmpeg, &takes_dir.join("t2_base.mp4"), 320, 180, 24, 5)
        .expect("gen t2_base");
    run_generate_synthetic_test_mp4(&ffmpeg, &takes_dir.join("t2_cand_a.mp4"), 320, 180, 24, 5)
        .expect("gen t2_cand_a");
    for t in &mut seed.project.takes {
        if t.id == "t2_base" {
            t.video = FileRef::from_file(&takes_dir.join("t2_base.mp4"), "takes/t2_base.mp4")
                .expect("hash t2_base");
        } else if t.id == "t2_cand_a" {
            t.video = FileRef::from_file(&takes_dir.join("t2_cand_a.mp4"), "takes/t2_cand_a.mp4")
                .expect("hash t2_cand_a");
        }
    }
    seed.project
        .save_atomic(dir.join(PROJECT_V4_FILENAME))
        .expect("write vcue_project.json");
    seed.history
        .save_atomic(dir.join(HISTORY_V4_FILENAME))
        .expect("write vcue_history.json");

    let mut state = WorkbenchState::load_workspace(Some(&dir));
    state.use_null_audio_backend();
    assert!(state.project_loaded);
    assert!(!state.is_demo);

    // Demo seed starts on shot s2 ("a2.02 언약의 무지개") with repair rep_s2_01 (KeepAfter)
    // and candidate t2_cand_a. Switch compare take to candidate (index 1).
    let before_sel = state
        .current_shot()
        .and_then(|s| s.selected_take_id.clone())
        .expect("base selected take");
    assert_eq!(before_sel, "t2_base");

    state.apply_action(Action::SelectCompareTake(1));
    assert_eq!(state.compare_take_id.as_deref(), Some("t2_cand_a"));

    // 1. Adopt blocked when neither seam checked
    state.apply_action(Action::AdoptCandidate);
    assert!(
        state.status_line.contains("앞 이음새") && state.status_line.contains("뒤 이음새"),
        "expected Korean dual-seam block message, got: {}",
        state.status_line
    );
    assert_eq!(
        state.current_shot().and_then(|s| s.selected_take_id.as_deref()),
        Some("t2_base")
    );

    // 2. Check before seam only: clicking without playback does NOT mark checked!
    state.apply_action(Action::LoopSeamBefore);
    assert!(matches!(state.seam_loop, SeamLoopMode::Before { .. }));
    assert!(state.playing);
    state.apply_action(Action::AdoptCandidate);
    assert_eq!(
        state.current_shot().and_then(|s| s.selected_take_id.as_deref()),
        Some("t2_base"),
        "zero-play click must NOT bypass before-seam check"
    );
    // Complete 1 full revolution of before seam loop -> still blocked waiting for after seam
    for _ in 0..64 {
        state.tick_playback(1000.0 / 24.0);
    }
    state.apply_action(Action::AdoptCandidate);
    assert!(
        state.status_line.contains("뒤 이음새"),
        "expected after-seam block message, got: {}",
        state.status_line
    );
    assert_eq!(
        state.current_shot().and_then(|s| s.selected_take_id.as_deref()),
        Some("t2_base")
    );

    // 3. Complete 1 full revolution of after seam -> Adopt now succeeds non-destructively!
    state.apply_action(Action::LoopSeamAfter);
    assert!(matches!(state.seam_loop, SeamLoopMode::After { .. }));
    for _ in 0..64 {
        state.tick_playback(1000.0 / 24.0);
    }
    state.apply_action(Action::AdoptCandidate);
    assert_eq!(
        state.current_shot().and_then(|s| s.selected_take_id.as_deref()),
        Some("t2_cand_a")
    );
    // Original base take remains untouched in project.takes
    assert!(state.project.take("t2_base").is_some());
    assert!(state.project.take("t2_cand_a").is_some());

    // 4. Restart persistence: reload fresh WorkbenchState and Undo restores exact previous selected_take_id!
    let mut reloaded = WorkbenchState::load_workspace(Some(&dir));
    assert_eq!(
        reloaded
            .current_shot()
            .and_then(|s| s.selected_take_id.as_deref()),
        Some("t2_cand_a")
    );
    assert_eq!(reloaded.undo_depth(), 1);

    reloaded.apply_action(Action::Undo);
    assert_eq!(
        reloaded
            .current_shot()
            .and_then(|s| s.selected_take_id.as_deref()),
        Some("t2_base")
    );

    let persisted = ProjectV4::load(dir.join(PROJECT_V4_FILENAME)).expect("reload project json");
    assert_eq!(
        persisted.shot("s2").and_then(|s| s.selected_take_id.as_deref()),
        Some("t2_base")
    );

    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn locked_sheet_edit_forks_new_version_and_marks_affected_shots_needs_refresh() {
    // 1. On real (non-demo) workspace, fake-hash EditSheetFork simulation is strictly blocked (P0-6).
    let dir = unique_test_dir("locked_sheet_fork");
    seed_real_v4_workspace(&dir);
    let mut real_state = WorkbenchState::load_workspace(Some(&dir));
    let real_sheets_before = real_state.project.sheets.len();
    real_state.apply_action(Action::EditSheetFork);
    assert_eq!(
        real_state.project.sheets.len(),
        real_sheets_before,
        "EditSheetFork simulation must be blocked on real workspaces"
    );

    // 2. In explicit --demo mode, locked sheet fork preserves locked sheet & marks s1 NeedsRefresh.
    let mut state = WorkbenchState::demo(None);
    assert!(state.project.sheets[0].locked);
    assert_eq!(state.project.sheets[0].id, "sheet_noah_elder");
    assert_eq!(
        state.project.shot("s1").and_then(|s| s.approved_take_id.as_deref()),
        Some("t1_base")
    );

    let initial_sheet_count = state.project.sheets.len();
    state.apply_action(Action::EditSheetFork);

    // Locked sheet preserved, new versioned sheet created
    assert_eq!(state.project.sheets.len(), initial_sheet_count + 1);
    assert!(state.project.sheet("sheet_noah_elder").expect("old locked sheet").locked);
    let forked = state
        .project
        .sheet("sheet_noah_elder_v2")
        .expect("forked unlocked sheet");
    assert!(!forked.locked);

    // Shot s1 approved_take_id is NEVER deleted, and change impact marks s1 NeedsRefresh!
    assert_eq!(
        state.project.shot("s1").and_then(|s| s.approved_take_id.as_deref()),
        Some("t1_base")
    );
    let impact = state.project.compute_change_impact();
    assert!(matches!(
        impact.shot_statuses.get("s1"),
        Some(StaleStatus::NeedsRefresh { .. })
    ));
    assert!(impact.summary_ko.contains("갱신 필요"));

    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn real_wav_cache_and_job_cancel_retry_work_on_disk() {
    let dir = unique_test_dir("wav_and_jobs");
    seed_real_v4_workspace(&dir);

    // Write a real WAV file for line l1
    let wav_path = dir.join("audio/l1_noah_blessing.wav");
    let sr = 8000u32;
    let mut pcm = vec![0.0_f32; sr as usize * 2];
    for (i, s) in pcm.iter_mut().enumerate() {
        *s = if i < sr as usize { 0.65 } else { 0.0 };
    }
    write_wav_file(
        &wav_path,
        &WavAudio {
            sample_rate: sr,
            channels: 1,
            samples: pcm,
        },
        WavFormat::Pcm16,
    )
    .expect("write wav");

    // Write a real job JSON
    let jobs_dir = dir.join("jobs");
    fs::create_dir_all(&jobs_dir).expect("create jobs dir");
    let job_path = jobs_dir.join("job-v4-01.json");
    save_json_atomic(
        &job_path,
        &json!({
            "schema": "vcue.job/v1",
            "id": "job-v4-01",
            "want": {
                "kind": "repair_bridge",
                "segment_id": "s2",
                "size": [1344, 768],
                "frames": 52,
                "mode": "wan",
                "seed": 77
            },
            "input_sha": [],
            "target_gpu": "reserved-llm:gpu2",
            "state": "submitted",
            "tries": 1,
            "history": [],
            "output": null,
            "error": null
        }),
    )
    .expect("write job");

    let mut state = WorkbenchState::load_workspace(Some(&dir));
    let preview = state.line_audio_cache.get("l1").expect("l1 preview");
    assert!(preview.has_real_wav);
    assert!(preview.silence_floor_ok);
    let peak = preview.peaks.iter().copied().fold(0.0_f32, f32::max);
    assert!(peak > 0.5, "expected real WAV peak > 0.5, got {peak}");

    // Cancel then retry job on disk
    assert_eq!(state.jobs.len(), 1);
    state.apply_action(Action::CancelJob(0));
    let j1: Value = load_json(&job_path).expect("read cancelled job");
    assert_eq!(j1["state"], "failed");

    state.apply_action(Action::RetryJob(0));
    let j2: Value = load_json(&job_path).expect("read retried job");
    assert_eq!(j2["state"], "planned");

    let _ = fs::remove_dir_all(&dir);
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

    // Real 672x384 proxy frame decoded into bounded FrameRingBuffer
    let frame = state.current_proxy_frame().expect("decoded proxy frame");
    assert_eq!(frame.width, PROXY_WIDTH);
    assert_eq!(frame.height, PROXY_HEIGHT);
    assert!(state.proxy_ring_bytes() <= 24 * 1024 * 1024);

    // Real playback tick advances playhead frame
    state.apply_action(Action::TogglePlay);
    assert!(state.playing);
    assert!(state.tick_playback(100.0));
    assert!(state.playhead_frame > 12);

    // Visual anchor candidate extraction (non-blocking background job)
    state.apply_action(Action::LoadAnchorCandidates);
    state.wait_for_background_jobs();
    assert!(!state.anchor_before_candidates.is_empty());
    assert!(!state.anchor_after_candidates.is_empty());

    // P1-1: User explicitly picks before & after clean anchors before splicing
    let b_frame = state.anchor_before_candidates[0].frame_index;
    let a_frame = state.anchor_after_candidates[0].frame_index;
    state.apply_action(Action::PickBeforeAnchor(b_frame));
    state.apply_action(Action::PickAfterAnchor(a_frame));

    // GPU-free CPU splice of candidate bridge into immutable full-shot Take (background job)
    state.apply_action(Action::ImportCandidateFromFile(0));
    state.wait_for_background_jobs();
    assert!(
        state.project.takes.len() == 3,
        "expected new spliced candidate take, status: {}",
        state.status_line
    );

    // Render Tab 4 with real decoded 672x384 proxy video & extracted anchor thumbnails
    state.active_tab = WorkbenchTab::Video;
    let video_png = dir.join("tab4_real_proxy.png");
    let rep = render_frame_to_png(&mut state, 1366, 840, &video_png).expect("render tab4");
    assert!(
        rep.rss_mib <= 100.0,
        "tab4 real proxy RSS {:.2} MiB exceeded 100 MiB",
        rep.rss_mib
    );
    verify_valid_png(&video_png, 1366, 840);

    // Real external ffmpeg chapter export (background job)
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

#[test]
fn full_pre_gpu_3tier_workflow_audio_prefilter_sheets_mock_repair_and_dry_run_queue() {
    let _guard = serial_guard();
    let Ok(_ffmpeg) = find_ffmpeg_bin() else {
        return;
    };
    let dir = unique_test_dir("pre_gpu_full_workflow");

    // Compact 3-shot workspace covering Draft, Standard, Highlight tiers with no media on disk yet
    let mut seed = WorkbenchState::demo(None);
    seed.project.chapter.shot_ids = vec!["s1".to_string(), "s2".to_string(), "s3".to_string()];
    seed.project.shots.retain(|s| s.id != "s4");
    for s in &mut seed.project.shots {
        s.duration_frames = 48;
        s.selected_take_id = None;
        s.approved_take_id = None;
    }
    seed.project.takes.clear();
    seed.project.repairs.clear();
    seed.project.lines.retain(|l| l.id == "l1" || l.id == "l2");
    for l in &mut seed.project.lines {
        l.audio = None;
    }
    seed.project.chapter.bgm_regions.retain(|r| r.id == "bgm_opening");
    if let Some(reg) = seed.project.chapter.bgm_regions.first_mut() {
        reg.end.offset_frames = 48;
    }
    seed.history.selected_shot_id = Some("s2".to_string());
    seed.history.playhead_frame = 0;
    seed.history.active_repair_id = None;

    seed.project
        .save_atomic(dir.join(PROJECT_V4_FILENAME))
        .expect("save project");
    seed.history
        .save_atomic(dir.join(HISTORY_V4_FILENAME))
        .expect("save history");
    save_json_atomic(dir.join("vcue_cluster.json"), &seed.cluster)
        .expect("save cluster");

    let mut state = WorkbenchState::load_workspace(Some(&dir));
    state.use_null_audio_backend();
    assert!(state.project_loaded);
    assert_eq!(state.audio_player.state().backend, AudioSinkBackend::NullHeadless);
    assert_eq!(state.tier_summary.missing_take_shots, 3);
    assert!(!state.model_catalog.allow_live_gpu);

    // 1. Tier switching + Undo
    state.apply_action(Action::SetShotTier(2, 1)); // s3 Draft -> Standard
    assert_eq!(state.project.shot("s3").unwrap().quality_tier, QualityTier::Standard);
    state.apply_action(Action::Undo);
    assert_eq!(state.project.shot("s3").unwrap().quality_tier, QualityTier::Draft);

    // 2. Tab 2: 4-view sheet mock generation (unlocked sheet index 1 = sheet_shem_adult)
    state.apply_action(Action::SelectSheet(1));
    state.apply_action(Action::GenerateSheetMock(1));
    assert!(
        state.sheet_view_cache.len() == 4,
        "expected 4 generated view thumbnails, got {} ({})",
        state.sheet_view_cache.len(),
        state.status_line
    );

    // 3. Tab 3: Voice mock generation + BGM mock generation + DSP Baseline Pre-filter
    state.apply_action(Action::GenerateVoiceMock(0));
    state.apply_action(Action::GenerateVoiceMock(1));
    state.apply_action(Action::GenerateBgmMock);
    state.apply_action(Action::RunAudioPrefilter);
    let rep_l1 = state.prefilter_cache.get("l1").expect("l1 prefilter report");
    let rep_l2 = state.prefilter_cache.get("l2").expect("l2 prefilter report");
    assert!(rep_l1.passed, "expected synthetic voice l1 to pass DSP prefilter: {rep_l1:?}");
    assert!(rep_l2.passed, "expected synthetic voice l2 to pass DSP prefilter: {rep_l2:?}");
    assert!(state.bgm_prefilter_cache.get("bgm_opening").is_some());

    // 4. Tab 1: Batch Draft -> Standard -> Highlight passes (P1-5: mock takes honestly marked MockOnly!)
    state.apply_action(Action::RunBatchPhase(0)); // DraftPass
    assert_eq!(state.tier_summary.missing_take_shots, 0);
    assert!(state.tier_summary.below_target_shots >= 2);

    // Enable text-only mode on shots so Standard/Highlight batch passes satisfy V2 first-frame gate
    for si in 0..state.project.chapter.shot_ids.len() {
        state.apply_action(Action::SelectShot(si));
        state.apply_action(Action::ToggleNoFirstFrame);
    }
    state.apply_action(Action::RunBatchPhase(1)); // StandardFillPass
    state.apply_action(Action::RunBatchPhase(2)); // HighlightHeroPass
    assert_eq!(
        state.tier_summary.ready_shots, 0,
        "mock synthetic takes must NOT be counted as ready_shots: {:?}",
        state.tier_summary
    );
    assert!(
        state
            .tier_summary
            .per_shot
            .iter()
            .all(|a| matches!(a.status, ShotTierStatus::MockOnly { current, target } if current == target)),
        "expected all 3 mock takes to report MockOnly with matching target tier: {:?}",
        state.tier_summary
    );

    // 5. Tab 4: Audio player sync in NullHeadless mode + mute toggle + Keyframe + Mock Repair Bridge
    state.apply_action(Action::SelectShot(1)); // s2 (Highlight)
    assert_eq!(state.audio_player.state().backend, AudioSinkBackend::NullHeadless);
    state.apply_action(Action::ToggleAudioOutput);
    assert!(state.audio_muted);
    assert!(state.audio_player.state().muted);
    state.apply_action(Action::ToggleAudioOutput);
    assert!(!state.audio_muted);

    state.apply_action(Action::TogglePlay);
    assert!(state.playing);
    assert!(state.audio_player.state().is_playing);
    state.apply_action(Action::ScrubFrame(10));
    assert!(!state.playing);
    assert_eq!(state.playhead_frame, 10);

    state.apply_action(Action::GenerateKeyframeMock);
    assert!(
        state
            .selected_keyframe_path
            .as_ref()
            .is_some_and(|p| p.is_file()),
        "expected generated mock keyframe PNG on disk: {:?}",
        state.selected_keyframe_path
    );

    // P1-1: User explicitly picks before/after anchors before generating repair candidate
    state.apply_action(Action::PickBeforeAnchor(10));
    state.apply_action(Action::PickAfterAnchor(38));

    let takes_before_repair = state.project.takes.len();
    state.apply_action(Action::GenerateRepairCandidateMock);
    state.wait_for_background_jobs();
    assert_eq!(
        state.project.takes.len(),
        takes_before_repair + 1,
        "expected mock repair candidate take, status: {}",
        state.status_line
    );
    // Dual-seam loop (full 1-revolution each) + non-destructive adopt
    state.audio_muted = true; // drive loop deterministically via dt_ms ticks
    state.apply_action(Action::LoopSeamBefore);
    for _ in 0..64 {
        state.tick_playback(1000.0 / 24.0);
    }
    state.apply_action(Action::LoopSeamAfter);
    for _ in 0..64 {
        state.tick_playback(1000.0 / 24.0);
    }
    state.apply_action(Action::StopLoop);
    let cand_id = state.compare_take_id.clone().expect("repair candidate id");
    // If synthetic mock bridge triggered a seam warning, acknowledge explicitly before adopting
    if let Some(rep) = state.active_repair_for_shot().cloned() {
        let sha = state
            .project
            .take(&cand_id)
            .map(|t| t.video.sha256.clone())
            .unwrap_or_default();
        let prog = state.history.seam_progress_for_hash(&rep.id, &cand_id, &sha);
        if prog.seam_failed && !prog.warning_acknowledged {
            state.apply_action(Action::AcknowledgeSeamWarning);
        }
    }
    state.apply_action(Action::AdoptCandidate);
    assert_eq!(
        state.project.shot("s2").and_then(|s| s.selected_take_id.as_deref()),
        Some(cand_id.as_str()),
        "adopt failed: {}",
        state.status_line
    );
    state.apply_action(Action::ApproveSelectedTake);

    // 6. Tab 5: Draft Preview Export (background job) + ComfyUI Dry-Run Ticket Queuing (never reserved-llm:gpu7)
    state.apply_action(Action::ExportDraftPreview);
    state.wait_for_background_jobs();
    let exp = state
        .export_summary
        .as_ref()
        .expect("draft preview export");
    assert!(exp.output_mp4.is_file());
    assert!(exp.verified_ok);
    assert!(exp.output_mp4.ends_with("chapter_draft_preview.mp4"));

    state.apply_action(Action::QueueComfyUiDryRun);
    assert_eq!(state.last_dry_run_tickets, 3);
    let dry_ticket_path = dir.join("jobs/dryrun_s2_highlight.json");
    let ticket_val: Value = load_json(&dry_ticket_path).expect("read dryrun ticket");
    assert_eq!(ticket_val["allow_live_gpu"], false);
    assert_ne!(ticket_val["target_gpu"], "reserved-llm:gpu7");
    assert_eq!(ticket_val["ticket"]["mode"], "dry_run_queued");
    assert_eq!(ticket_val["ticket"]["live_submission_allowed"], false);

    // 7. Offscreen paint of all 5 tabs + Diagnostics at 1280x800 with zero panics and RSS <= 100 MiB
    let shot_out_dir = std::env::var("VCUE_SCREENSHOT_DIR")
        .ok()
        .map(PathBuf::from);
    let render_dir = shot_out_dir.clone().unwrap_or_else(|| dir.join("renders"));
    let specs = [
        (WorkbenchTab::Chapter, false, "tab1_chapter.png"),
        (WorkbenchTab::Characters, false, "tab2_sheets.png"),
        (WorkbenchTab::Blocking, false, "tab3_blocking.png"),
        (WorkbenchTab::Sound, false, "tab4_sound.png"),
        (WorkbenchTab::Video, false, "tab5_video.png"),
        (WorkbenchTab::Export, false, "tab6_export.png"),
        (WorkbenchTab::Video, true, "diag_drawer.png"),
    ];
    for (tab, diag, fname) in specs {
        state.active_tab = tab;
        state.show_diagnostics = diag;
        let out_png = render_dir.join(fname);
        let rep = render_frame_to_png(&mut state, 1280, 800, &out_png).expect("render 1280x800");
        assert!(
            rep.rss_mib <= 100.0,
            "RSS {:.2} MiB exceeded 100 MiB on {fname}",
            rep.rss_mib
        );
        verify_valid_png(&out_png, 1280, 800);
    }

    let _ = fs::remove_dir_all(&dir);
}
