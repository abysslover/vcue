//! R58 Regression Tests (v0.0.48 review fixes):
//! - P2-1: Importing `.md` while `startup_loading` is active is blocked (no rogue folder, no
//!   overwrite) AND an open `ProjectFolder` file picker survives initial workspace load completion.
//! - P2-2 + P3-3: External picker (`zenity`) binds to the exact shot ID captured at launch time
//!   even if the user switches shots before selecting, discards when closed, and kills/reaps the
//!   spawned child process on `CloseFilePicker` or `Drop`.
//! - P2-3: Text editing in progress when async `.md` import finishes commits/blurs cleanly and
//!   preserves shot selection by ID (subsequent typing never mutates an off-screen shot).
//! - P2-4: Mutating the project (e.g. approving a shot) while `WaveformWorker` is busy
//!   automatically re-requests the waveform so it never stays stuck blank.
//! - P2-5: External writer adding a take during `load_workspace_payload` (after reading project
//!   bytes) is detected via pre-read stamp + parsed-bytes SHA and preserved on next GUI save.
//! - P3-1: Opening a project folder from a non-Main tab switches back to `WorkbenchTab::Main`.
//! - Director #3: After `.md` import clears audio caches on a large workspace, Sound and Export
//!   display explicit "Pending / 검사 대기 / 검사 전" instead of "Pass / 통과" or "No Audio / 0/N".

use std::env;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::RwLockWriteGuard;
use std::thread;
use std::time::{Duration, Instant};
use vcue_audio::{write_wav_file, WavAudio, WavFormat};
use vcue_core::{
    create_gen09_sample_project, save_v4_workspace_pair,
};
use vcue_gui::{
    export_audio_summary_display, sound_line_prefilter_display, WorkbenchState, WorkbenchTab,
};
use vcue_gui_primitives::controls::{Action, FilePickerKind, TextInputTarget};
use vcue_model::{
    Chapter, FileRef, Line, ProjectHistoryV4, ProjectV4, QualityTier, Shot, ShotLineRef, Take,
    TakeOrigin, PROJECT_V4_FILENAME, SCHEMA_PROJECT_V4,
};

static NEXT_ID: AtomicU64 = AtomicU64::new(1);

fn path_env_lock() -> RwLockWriteGuard<'static, ()> {
    crate::common::env_guard()
}

fn temp_dir(tag: &str) -> PathBuf {
    let n = NEXT_ID.fetch_add(1, Ordering::Relaxed);
    let base = env::var_os("TMPDIR")
        .map(PathBuf::from)
        .unwrap_or_else(env::temp_dir);
    let dir = base.join(format!("vcue_r58_{tag}_{}_{n}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).expect("mkdir temp_dir");
    dir
}

fn sample_plan_md(title: &str, shot_title: &str) -> String {
    format!(
        "# {title}\n\n## Characters\n| Character | Age | Outfit |\n|---|---|---|\n| Noah | 600 | Linen robe |\n\n### ACT 1: {shot_title}\n- **Shot 1 (4s)**: {shot_title} — Wide establishing shot.\n\n**Noah**: \"We wait on the hill.\"\n"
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

fn write_two_shot_project(ws: &Path, title: &str) {
    let proj = ProjectV4 {
        schema: SCHEMA_PROJECT_V4.to_string(),
        chapter: Chapter {
            schema: "vcue.chapter/v4".to_string(),
            id: "ch_r58".to_string(),
            title: title.to_string(),
            fps: 24,
            width: 1280,
            height: 720,
            shot_ids: vec!["a1.03".to_string(), "a1.06".to_string()],
            bgm_regions: Vec::new(),
            bgm_candidates: Vec::new(),
            selected_bgm_candidate_id: None,
            script: Vec::new(),
            bgm_mix: None,
            bgm_dips: Vec::new(),
        },
        sheets: Vec::new(),
        lines: Vec::new(),
        shots: vec![
            Shot {
                id: "a1.03".to_string(),
                title: "Shot A1.03".to_string(),
                direction: "Wide".to_string(),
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
                act_label: None,
            },
            Shot {
                id: "a1.06".to_string(),
                title: "Shot A1.06".to_string(),
                direction: "Close".to_string(),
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
                act_label: None,
            },
        ],
        takes: Vec::new(),
        repairs: Vec::new(),
        sets: Vec::new(),
        objects: Vec::new(),
    };
    save_v4_workspace_pair(ws, &proj, &ProjectHistoryV4::new()).expect("save two-shot ws");
}

#[test]
fn r58_p2_1_blocks_md_import_during_startup_loading_and_keeps_project_picker_open() {
    let _env_read = crate::common::env_read_guard();
    let ws = temp_dir("p2_1_startup_md");
    write_two_shot_project(&ws, "Original Project");
    let md_path = ws.join("small.md");
    fs::write(&md_path, sample_plan_md("Small Plan", "Rogue Scene")).expect("write md");

    let mut state = WorkbenchState::new_loading_workspace(Some(&ws), Some("ko"));
    state.set_startup_test_delay(Duration::from_millis(250));
    // Re-trigger delayed load cleanly so the test delay definitely applies.
    state.apply_action(Action::OpenFilePicker(FilePickerKind::ProjectFolder));
    assert!(
        state.file_picker.is_some(),
        "opening ProjectFolder picker during startup loading must be allowed"
    );

    // Attempting to open ImportMarkdownPlan during startup loading must be blocked!
    state.apply_action(Action::ImportMarkdownPlan);
    assert_eq!(
        state.file_picker.as_ref().map(|fp| fp.kind),
        Some(FilePickerKind::ProjectFolder),
        "ImportMarkdownPlan during startup loading must not replace picker or trigger rogue folder"
    );
    assert!(!state.is_md_import_busy());

    // Wait for initial workspace load to finish -> open ProjectFolder picker must stay open!
    assert!(wait_until(
        &mut state,
        Duration::from_secs(5),
        |s| !s.is_startup_loading() && s.project_loaded
    ));
    assert_eq!(
        state.file_picker.as_ref().map(|fp| fp.kind),
        Some(FilePickerKind::ProjectFolder),
        "open ProjectFolder picker must NOT be silently closed when startup load completes"
    );
    assert!(
        !ws.join("small_project").exists(),
        "no rogue small_project directory may be created during startup loading"
    );
    assert_eq!(state.project.chapter.title, "Original Project");

    let _ = fs::remove_dir_all(&ws);
}

#[test]
fn r58_p2_2_and_p3_3_external_picker_binds_launch_shot_id_and_kills_child_on_close() {
    let _guard = path_env_lock();
    let ws = temp_dir("p2_2_ext_picker");
    create_gen09_sample_project(&ws).expect("create sample");
    let sample_mp4 = ws.join("media/shot1_base.mp4");
    assert!(sample_mp4.is_file());

    // Create a fake `zenity` binary on PATH that writes its PID, sleeps briefly, and prints sample_mp4.
    let fake_bin_dir = temp_dir("fake_zenity_bin");
    let pid_file = fake_bin_dir.join("zenity.pid");
    let trigger_file = fake_bin_dir.join("release.flag");
    let fake_zenity = fake_bin_dir.join("zenity");
    let script = format!(
        "#!/bin/sh\necho $$ > '{}'\nwhile [ ! -f '{}' ]; do sleep 0.02; done\necho '{}'\n",
        pid_file.display(),
        trigger_file.display(),
        sample_mp4.display(),
    );
    fs::write(&fake_zenity, script).expect("write fake zenity");
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(&fake_zenity, fs::Permissions::from_mode(0o755)).expect("chmod");
    }

    let orig_path = env::var_os("PATH").unwrap_or_default();
    let new_path = format!(
        "{}:{}",
        fake_bin_dir.display(),
        orig_path.to_string_lossy()
    );
    let _path_env = crate::common::ScopedEnv::set("PATH", &new_path);

    let mut state = WorkbenchState::load_workspace_with_lang(Some(&ws), Some("ko"));
    state.set_async_io_enabled(true);

    // Part A (P2-2): Open VideoMp4 external picker on Shot 0, switch to Shot 1 before zenity returns!
    state.apply_action(Action::SelectShot(0));
    let shot0_id = state.current_shot().expect("shot0").id.clone();
    let shot1_id = state.project.chapter.shot_ids[1].clone();
    let shot0_takes_before = state
        .project
        .takes
        .iter()
        .filter(|t| t.shot_id == shot0_id)
        .count();
    let shot1_takes_before = state
        .project
        .takes
        .iter()
        .filter(|t| t.shot_id == shot1_id)
        .count();

    state.apply_action(Action::OpenFilePicker(FilePickerKind::VideoMp4));
    state.apply_action(Action::LaunchExternalFilePicker);
    assert!(state.is_ext_picker_busy());

    // Wait until fake zenity actually spawned.
    let deadline = Instant::now() + Duration::from_secs(3);
    while !pid_file.exists() && Instant::now() < deadline {
        thread::sleep(Duration::from_millis(10));
    }
    assert!(pid_file.exists(), "fake zenity must spawn");

    // User switches to Shot 1 while external dialog is open!
    state.apply_action(Action::SelectShot(1));
    assert_eq!(state.current_shot().map(|s| s.id.as_str()), Some(shot1_id.as_str()));

    // Now let fake zenity return the chosen MP4!
    fs::write(&trigger_file, b"go").expect("release zenity");
    assert!(wait_until(
        &mut state,
        Duration::from_secs(5),
        |s| !s.is_ext_picker_busy() && s.file_picker.is_none()
    ));

    let shot0_takes_after = state
        .project
        .takes
        .iter()
        .filter(|t| t.shot_id == shot0_id)
        .count();
    let shot1_takes_after = state
        .project
        .takes
        .iter()
        .filter(|t| t.shot_id == shot1_id)
        .count();
    assert_eq!(
        shot0_takes_after,
        shot0_takes_before + 1,
        "video chosen in external picker MUST land on launch shot '{shot0_id}'"
    );
    assert_eq!(
        shot1_takes_after, shot1_takes_before,
        "switched-to shot '{shot1_id}' must NOT receive the take from '{shot0_id}'"
    );

    // Part B (P3-3): Launch another external picker, then close picker -> child PID must be killed!
    let _ = fs::remove_file(&pid_file);
    let _ = fs::remove_file(&trigger_file);
    state.apply_action(Action::OpenFilePicker(FilePickerKind::VideoMp4));
    state.apply_action(Action::LaunchExternalFilePicker);
    let deadline2 = Instant::now() + Duration::from_secs(3);
    while !pid_file.exists() && Instant::now() < deadline2 {
        thread::sleep(Duration::from_millis(10));
    }
    let child_pid: u32 = fs::read_to_string(&pid_file)
        .expect("read child pid")
        .trim()
        .parse()
        .expect("parse child pid");

    state.apply_action(Action::CloseFilePicker);
    let kill_deadline = Instant::now() + Duration::from_secs(2);
    while Path::new(&format!("/proc/{child_pid}")).exists() && Instant::now() < kill_deadline {
        thread::sleep(Duration::from_millis(15));
    }
    assert!(
        !Path::new(&format!("/proc/{child_pid}")).exists(),
        "CloseFilePicker must kill and reap spawned zenity process (pid {child_pid})"
    );

    drop(_path_env);
    let _ = fs::remove_dir_all(&ws);
    let _ = fs::remove_dir_all(&fake_bin_dir);
}

#[test]
fn r58_p2_3_text_editing_during_md_import_blurs_cleanly_and_preserves_shot_id() {
    let _env_read = crate::common::env_read_guard();
    let ws = temp_dir("p2_3_text_md");
    create_gen09_sample_project(&ws).expect("create sample");
    let md_path = ws.join("extra.md");
    fs::write(&md_path, sample_plan_md("Extra Plan", "Extra Scene")).expect("write md");

    let mut state = WorkbenchState::load_workspace_with_lang(Some(&ws), Some("ko"));
    state.set_async_io_enabled(true);
    state.set_md_import_test_delay(Duration::from_millis(120));

    // Select Shot 1 (non-zero index!) and start editing its title while .md import is in flight.
    state.apply_action(Action::SelectTab(WorkbenchTab::Chapter as usize));
    state.apply_action(Action::SelectShot(1));
    let edited_shot_id = state.current_shot().expect("shot1").id.clone();

    state.apply_action(Action::OpenFilePicker(FilePickerKind::PlanMarkdown));
    if let Some(ref mut fp) = state.file_picker {
        fp.entries = vec![md_path.clone()];
    }
    state.apply_action(Action::PickBrowserFile(0));
    assert!(state.is_md_import_busy());

    state.apply_action(Action::FocusTextInput(TextInputTarget::ShotTitle));
    state.apply_action(Action::CommitText(" [BeforeMerge]".to_string()));
    assert_eq!(state.focused_text_input, Some(TextInputTarget::ShotTitle));

    // Let async .md import complete!
    assert!(wait_until(
        &mut state,
        Duration::from_secs(5),
        |s| !s.is_md_import_busy() && s.project.chapter.title == "Extra Plan"
    ));

    // Focus must have been cleanly blurred AND selection kept on `edited_shot_id`!
    assert_eq!(
        state.focused_text_input, None,
        "completing .md import must blur active text input so further typing never hits stale target"
    );
    assert_eq!(
        state.current_shot().map(|s| s.id.as_str()),
        Some(edited_shot_id.as_str()),
        "shot selection must stay on edited shot by ID after append .md merge"
    );
    assert!(
        state
            .project
            .shot(&edited_shot_id)
            .expect("shot exists")
            .title
            .contains("[BeforeMerge]"),
        "in-progress text edit must be committed before .md merge"
    );

    // Extra typing without re-focusing must NOT mutate Shot 0 or off-screen shots!
    let shot0_before = state.project.shots[0].title.clone();
    state.apply_action(Action::CommitText(" STRAY".to_string()));
    assert_eq!(state.project.shots[0].title, shot0_before);

    let _ = fs::remove_dir_all(&ws);
}

#[test]
fn r58_p2_4_mutation_during_waveform_compute_rerequests_and_populates_waveform() {
    let _env_read = crate::common::env_read_guard();
    let ws = temp_dir("p2_4_wave_mut");
    create_gen09_sample_project(&ws).expect("create sample");

    let mut state = WorkbenchState::new_loading_workspace(Some(&ws), Some("ko"));
    state.set_waveform_test_delay(Duration::from_millis(200));

    // Wait for workspace load to complete (waveform worker starts with 200ms delay).
    assert!(wait_until(
        &mut state,
        Duration::from_secs(5),
        |s| !s.is_startup_loading() && s.project_loaded
    ));
    assert!(
        state.is_waveform_loading(),
        "waveform worker should still be running under test delay"
    );

    // Mutate project (approve a shot) while waveform is in flight -> bumps project_mutation_gen!
    state.set_waveform_test_delay(Duration::ZERO);
    state.apply_action(Action::ApproveSelectedTake);

    // Waveform MUST re-request automatically and finish populated (never stuck empty)!
    assert!(
        wait_until(
            &mut state,
            Duration::from_secs(5),
            |s| !s.is_waveform_loading() && !s.v0.waveform.peaks.is_empty()
        ),
        "waveform must automatically re-request and populate after in-flight mutation"
    );

    let _ = fs::remove_dir_all(&ws);
}

#[test]
fn r58_p2_5_external_take_written_during_load_survives_next_gui_save() {
    let _env_read = crate::common::env_read_guard();
    let ws = temp_dir("p2_5_load_race");
    write_two_shot_project(&ws, "Race Chapter");

    let mut state = WorkbenchState::new_loading_workspace(Some(&ws), Some("ko"));
    state.set_startup_post_read_delay(Duration::from_millis(250));
    // Re-issue load so post_read_delay definitely applies to this run.
    state.apply_action(Action::OpenFilePicker(FilePickerKind::ProjectFolder));
    if let Some(ref mut fp) = state.file_picker {
        fp.current_dir = ws.clone();
    }
    state.apply_action(Action::ConfirmPickerFolder);

    // Give worker 60ms to read vcue_project.json (V1) and enter post_read_delay, then simulate
    // external batch queue writing V2 with `tk_external_race` BEFORE load_workspace_payload returns!
    thread::sleep(Duration::from_millis(60));
    let mut ext_proj = ProjectV4::load(ws.join(PROJECT_V4_FILENAME)).expect("load disk V1");
    ext_proj.takes.push(Take {
        id: "tk_external_race".to_string(),
        shot_id: "a1.03".to_string(),
        origin: TakeOrigin::Generated,
        video: FileRef {
            path: "media/ext_race.mp4".to_string(),
            sha256: "b".repeat(64),
        },
        in_frame: 0,
        frame_count: 48,
        parent_take_id: None,
        repair_id: None,
        recipe: None,
        quality_tier: Some(QualityTier::Standard),
        first_frame_sha256: None,
    });
    ext_proj
        .save_atomic(ws.join(PROJECT_V4_FILENAME))
        .expect("external save V2");

    // Wait for startup load of V1 to finish.
    assert!(wait_until(
        &mut state,
        Duration::from_secs(5),
        |s| !s.is_startup_loading() && s.project_loaded
    ));

    // Immediately make a GUI edit and save WITHOUT waiting for the 1s hot-reload poll!
    state.apply_action(Action::SelectTab(WorkbenchTab::Chapter as usize));
    state.apply_action(Action::SelectShot(1));
    state.apply_action(Action::FocusTextInput(TextInputTarget::ShotTitle));
    state.apply_action(Action::CommitText(" [GuiEdit]".to_string()));
    state.apply_action(Action::BlurTextInput);

    // On-disk vcue_project.json MUST keep BOTH `[GuiEdit]` AND `tk_external_race`!
    let saved = ProjectV4::load(ws.join(PROJECT_V4_FILENAME)).expect("reload merged disk");
    assert!(
        saved.takes.iter().any(|t| t.id == "tk_external_race"),
        "external take written during workspace load MUST survive next GUI save"
    );
    assert!(
        saved
            .shot("a1.06")
            .expect("a1.06")
            .title
            .contains("[GuiEdit]"),
        "GUI edit must also be persisted"
    );

    let _ = fs::remove_dir_all(&ws);
}

#[test]
fn r58_p3_1_open_folder_returns_to_main_tab_and_cleared_audio_cache_shows_pending() {
    let _env_read = crate::common::env_read_guard();
    let ws1 = temp_dir("p3_1_ws1");
    let ws2 = temp_dir("p3_1_ws2");
    write_two_shot_project(&ws1, "Chapter One");

    // Build a large workspace (>16 MiB) with a real linked voice WAV so .md import clears caches.
    fs::create_dir_all(ws2.join("media")).expect("mkdir media");
    fs::create_dir_all(ws2.join("audio")).expect("mkdir audio");
    fs::write(ws2.join("media/big.mp4"), vec![0u8; 18 * 1024 * 1024]).expect("write big mp4");
    let wav_path = ws2.join("audio/ln_01.wav");
    write_wav_file(
        &wav_path,
        &WavAudio {
            sample_rate: 48_000,
            channels: 1,
            samples: vec![0.15; 24_000],
        },
        WavFormat::Pcm16,
    )
    .expect("write wav");
    let wav_ref = FileRef::from_file(&wav_path, "audio/ln_01.wav").expect("hash wav");
    let proj2 = ProjectV4 {
        schema: SCHEMA_PROJECT_V4.to_string(),
        chapter: Chapter {
            schema: "vcue.chapter/v4".to_string(),
            id: "ch_two".to_string(),
            title: "Chapter Two".to_string(),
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
        lines: vec![Line {
            id: "ln_01".to_string(),
            speaker: "Noah".to_string(),
            text: "Hello world".to_string(),
            tts_text: None,
            voice_id: "vc_noah".to_string(),
            audio: Some(wav_ref),
            audio_text_sha256: None,
            subtitle_only: false,
        }],
        shots: vec![Shot {
            id: "sh_01".to_string(),
            title: "Shot 1".to_string(),
            direction: "Wide".to_string(),
            duration_frames: 48,
            lines: vec![ShotLineRef {
                line_id: "ln_01".to_string(),
                offset_frames: 0,
            }],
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
            act_label: None,
        }],
        takes: vec![Take {
            id: "tk_big".to_string(),
            shot_id: "sh_01".to_string(),
            origin: TakeOrigin::Imported,
            video: FileRef {
                path: "media/big.mp4".to_string(),
                sha256: "0".repeat(64),
            },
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
    save_v4_workspace_pair(&ws2, &proj2, &ProjectHistoryV4::new()).expect("save ws2");

    let mut state = WorkbenchState::load_workspace_with_lang(Some(&ws1), Some("ko"));
    state.set_async_io_enabled(true);
    state.apply_action(Action::SelectTab(WorkbenchTab::Export as usize));
    assert_eq!(state.active_tab, WorkbenchTab::Export);

    // P3-1: Opening ws2 while on Export tab must switch back to Main tab!
    state.apply_action(Action::OpenFilePicker(FilePickerKind::ProjectFolder));
    if let Some(ref mut fp) = state.file_picker {
        fp.current_dir = ws2.clone();
    }
    state.apply_action(Action::ConfirmPickerFolder);
    assert!(wait_until(
        &mut state,
        Duration::from_secs(5),
        |s| !s.is_startup_loading() && s.project.chapter.id == "ch_two"
    ));
    assert_eq!(
        state.active_tab,
        WorkbenchTab::Main,
        "opening another project folder must return to Main (Watch) tab"
    );

    // Director #3: After large-ws load (deferred cache) AND after .md import clears cache,
    // linked voice line MUST show "검사 대기 / 검사 전", NOT "통과" and NOT "미생성 / 0/N WAV"!
    assert!(state.prefilter_cache.is_empty());
    let (badge, _, _, floor_hint) = sound_line_prefilter_display(&state, &state.project.lines[0]);
    assert!(
        badge.contains("검사 대기"),
        "linked WAV with empty cache must show 검사 대기, got: {badge}"
    );
    assert!(
        !badge.contains("통과") && !badge.contains("미생성"),
        "must never falsely show 통과 or 미생성, got: {badge}"
    );
    assert!(
        floor_hint.contains("검사 전"),
        "floor hint must indicate 검사 전, got: {floor_hint}"
    );

    let (export_line, _) = export_audio_summary_display(&state);
    assert!(
        export_line.contains("1/1 WAV") && export_line.contains("검사 전"),
        "Export tab must show linked WAV count and 검사 전 (not 0/1 WAV or 통과), got: {export_line}"
    );
    assert!(
        !export_line.contains("통과"),
        "Export tab must NOT show 통과 when prefilter cache is cleared, got: {export_line}"
    );

    // Also verify after .md import on this large workspace!
    let md_path = ws2.join("plan_update.md");
    fs::write(&md_path, sample_plan_md("Updated Ch2", "Extra Scene")).expect("write md");
    state.apply_action(Action::OpenFilePicker(FilePickerKind::PlanMarkdown));
    if let Some(ref mut fp) = state.file_picker {
        fp.entries = vec![md_path.clone()];
    }
    state.apply_action(Action::PickBrowserFile(0));
    assert!(wait_until(
        &mut state,
        Duration::from_secs(5),
        |s| !s.is_md_import_busy() && s.project.chapter.title == "Updated Ch2"
    ));
    assert!(state.prefilter_cache.is_empty());
    let (badge2, _, _, _) = sound_line_prefilter_display(&state, &state.project.lines[0]);
    assert!(badge2.contains("검사 대기"), "post-.md linked WAV badge: {badge2}");
    let (export_line2, _) = export_audio_summary_display(&state);
    assert!(
        export_line2.contains("검사 전") && !export_line2.contains("통과"),
        "post-.md export summary must say 검사 전 without 통과, got: {export_line2}"
    );

    let _ = fs::remove_dir_all(&ws1);
    let _ = fs::remove_dir_all(&ws2);
}

#[test]
fn r58_p2_keyframe_png_binds_shot_in_zero_sheet_ws_and_cancels_on_switch() {
    let _guard = path_env_lock();
    let ws = temp_dir("p2_keyframe_png");
    write_two_shot_project(&ws, "Zero Sheet Workspace");
    let kf_png = ws.join("ext_repair_kf.png");
    fs::write(&kf_png, b"\x89PNG\r\n\x1a\nfake_keyframe_png_payload").expect("write kf png");

    let fake_bin_dir = temp_dir("fake_zenity_kf");
    let pid_file = fake_bin_dir.join("zenity.pid");
    let trigger_file = fake_bin_dir.join("release.flag");
    let fake_zenity = fake_bin_dir.join("zenity");
    let script = format!(
        "#!/bin/sh\necho $$ > '{}'\nwhile [ ! -f '{}' ]; do sleep 0.02; done\necho '{}'\n",
        pid_file.display(),
        trigger_file.display(),
        kf_png.display(),
    );
    fs::write(&fake_zenity, script).expect("write fake zenity");
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(&fake_zenity, fs::Permissions::from_mode(0o755)).expect("chmod");
    }

    let orig_path = env::var_os("PATH").unwrap_or_default();
    let _path_env = crate::common::ScopedEnv::set(
        "PATH",
        format!("{}:{}", fake_bin_dir.display(), orig_path.to_string_lossy()),
    );

    let mut state = WorkbenchState::load_workspace_with_lang(Some(&ws), Some("ko"));
    state.set_async_io_enabled(true);
    assert!(state.project.sheets.is_empty(), "workspace must have 0 character sheets");

    // Case 1: Unchanged shot in 0-sheet workspace -> KeyframePng succeeds and sets selected_keyframe_path.
    state.apply_action(Action::SelectShot(0));
    state.apply_action(Action::OpenFilePicker(FilePickerKind::KeyframePng));
    state.apply_action(Action::LaunchExternalFilePicker);
    let dl1 = Instant::now() + Duration::from_secs(3);
    while !pid_file.exists() && Instant::now() < dl1 {
        thread::sleep(Duration::from_millis(10));
    }
    assert!(pid_file.exists(), "fake zenity must spawn for Case 1");
    fs::write(&trigger_file, b"go").expect("release zenity 1");
    assert!(wait_until(
        &mut state,
        Duration::from_secs(5),
        |s| !s.is_ext_picker_busy() && s.file_picker.is_none()
    ));
    assert!(
        state.selected_keyframe_path.is_some(),
        "KeyframePng must work in a 0-sheet workspace when shot is unchanged (status: {})",
        state.status_line
    );

    // Case 2: User switches from Shot 0 to Shot 1 before zenity returns -> cancels cleanly, never attaches to Shot 1.
    state.selected_keyframe_path = None;
    let _ = fs::remove_file(&pid_file);
    let _ = fs::remove_file(&trigger_file);
    state.apply_action(Action::SelectShot(0));
    state.apply_action(Action::OpenFilePicker(FilePickerKind::KeyframePng));
    state.apply_action(Action::LaunchExternalFilePicker);
    let dl2 = Instant::now() + Duration::from_secs(3);
    while !pid_file.exists() && Instant::now() < dl2 {
        thread::sleep(Duration::from_millis(10));
    }
    assert!(pid_file.exists(), "fake zenity must spawn for Case 2");
    state.apply_action(Action::SelectShot(1));
    fs::write(&trigger_file, b"go").expect("release zenity 2");
    assert!(wait_until(
        &mut state,
        Duration::from_secs(5),
        |s| !s.is_ext_picker_busy() && s.file_picker.is_none()
    ));
    assert_eq!(
        state.selected_keyframe_path, None,
        "KeyframePng must NOT attach to newly selected shot after switching shots"
    );
    assert_eq!(state.status_line, "External file selection cancelled");

    // Case 3: Replacing picker via OpenFilePicker cancels/kills any running zenity child.
    let _ = fs::remove_file(&pid_file);
    let _ = fs::remove_file(&trigger_file);
    state.apply_action(Action::OpenFilePicker(FilePickerKind::KeyframePng));
    state.apply_action(Action::LaunchExternalFilePicker);
    let dl3 = Instant::now() + Duration::from_secs(3);
    while !pid_file.exists() && Instant::now() < dl3 {
        thread::sleep(Duration::from_millis(10));
    }
    let child_pid: u32 = fs::read_to_string(&pid_file)
        .expect("read pid")
        .trim()
        .parse()
        .expect("parse pid");
    state.apply_action(Action::OpenFilePicker(FilePickerKind::VideoMp4));
    let kill_dl = Instant::now() + Duration::from_secs(2);
    while Path::new(&format!("/proc/{child_pid}")).exists() && Instant::now() < kill_dl {
        thread::sleep(Duration::from_millis(15));
    }
    assert!(
        !Path::new(&format!("/proc/{child_pid}")).exists(),
        "replacing file_picker via OpenFilePicker must kill spawned zenity (pid {child_pid})"
    );

    drop(_path_env);
    let _ = fs::remove_dir_all(&ws);
    let _ = fs::remove_dir_all(&fake_bin_dir);
}
