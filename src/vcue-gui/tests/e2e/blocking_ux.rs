//! End-to-end verification tests for Native GUI 6-tab workflow, `3. Blocking` tab
//! (spatial evaluation, stage interaction, Undo/Redo, Blender path prefs, EN & KO PNG renders
//! with RSS <= 100 MiB), and FUSE/symlink-safe `last_plan_dir` / `last_plan_path` memory.

use std::fs;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};
use vcue_core::create_gen09_sample_project;
use vcue_gui::{render_frame_to_png, WorkbenchState as S, WorkbenchTab};
use vcue_gui_primitives::controls::{Action as A, FilePickerKind as K, TextInputTarget as T};
use vcue_gui_primitives::prefs::{UserPrefs, CONFIG_DIR_ENV};
use vcue_model::{GuidanceMode, PosePreset, SpatialElement, SpatialElementKind, SpatialSet};

fn temp_dir(tag: &str) -> PathBuf {
    let n = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    let d = std::env::temp_dir().join(format!(
        "vcue_blocking_ux_{tag}_{}_{}",
        std::process::id(),
        n
    ));
    fs::create_dir_all(&d).expect("mkdir temp");
    d
}

fn verify_png(path: &Path, w: u32, h: u32) {
    let f = fs::File::open(path).expect("open rendered png");
    let dec = png::Decoder::new(std::io::BufReader::new(f));
    let reader = dec.read_info().expect("decode png header");
    assert_eq!(reader.info().width, w);
    assert_eq!(reader.info().height, h);
}

#[test]
fn six_tab_switching_and_blocking_offscreen_render_en_and_ko_under_100_mib() {
    let _g = crate::common::env_guard();
    let dir = temp_dir("six_tabs");

    assert_eq!(WorkbenchTab::ALL.len(), 8);
    assert_eq!(WorkbenchTab::from_index(0), WorkbenchTab::Main);
    assert_eq!(WorkbenchTab::from_index(1), WorkbenchTab::Chapter);
    assert_eq!(WorkbenchTab::from_index(2), WorkbenchTab::Characters);
    assert_eq!(WorkbenchTab::from_index(3), WorkbenchTab::Objects);
    assert_eq!(WorkbenchTab::from_index(4), WorkbenchTab::Blocking);
    assert_eq!(WorkbenchTab::from_index(5), WorkbenchTab::Sound);
    assert_eq!(WorkbenchTab::from_index(6), WorkbenchTab::Video);
    assert_eq!(WorkbenchTab::from_index(7), WorkbenchTab::Export);

    // EN demo render of Tab 3 Blocking (select shot 3 with red-hatched HIDDEN ZONE)
    let mut en_state = S::demo_with_lang(None, Some("en"));
    en_state.use_null_audio_backend();
    for expected in WorkbenchTab::ALL {
        assert_eq!(en_state.active_tab, expected);
        if expected != WorkbenchTab::Export {
            en_state.apply_action(A::NextWorkflowStep);
        }
    }
    en_state.apply_action(A::SelectTab(WorkbenchTab::Blocking as usize));
    assert_eq!(en_state.active_tab, WorkbenchTab::Blocking);
    en_state.apply_action(A::SelectShot(2));
    assert!(!en_state.blocking_ui.eval_cache.checks.is_empty());

    let en_png = dir.join("tab3_blocking_en.png");
    let en_rep = render_frame_to_png(&mut en_state, 1366, 840, &en_png).expect("render EN");
    assert!(
        en_rep.rss_mib <= 100.0,
        "EN Blocking RSS {:.2} MiB exceeded 100 MiB",
        en_rep.rss_mib
    );
    verify_png(&en_png, 1366, 840);

    // KO demo render of Tab 3 Blocking (shot 2 with 42-deg rainbow arc)
    let mut ko_state = S::demo_with_lang(None, Some("ko"));
    ko_state.use_null_audio_backend();
    ko_state.apply_action(A::SelectTab(WorkbenchTab::Blocking as usize));
    ko_state.apply_action(A::SelectShot(1));
    let ko_png = dir.join("tab3_blocking_ko.png");
    let ko_rep = render_frame_to_png(&mut ko_state, 1366, 840, &ko_png).expect("render KO");
    assert!(
        ko_rep.rss_mib <= 100.0,
        "KO Blocking RSS {:.2} MiB exceeded 100 MiB",
        ko_rep.rss_mib
    );
    verify_png(&ko_png, 1366, 840);

    // Also verify 2D Animatic mode renders cleanly without panics
    en_state.apply_action(A::SelectShot(3));
    let a2d_png = dir.join("tab3_blocking_2d.png");
    let a2d_rep = render_frame_to_png(&mut en_state, 1366, 840, &a2d_png).expect("render 2D");
    assert!(a2d_rep.rss_mib <= 100.0);
    verify_png(&a2d_png, 1366, 840);

    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn blocking_stage_interactions_spatial_eval_undo_redo_and_blender_prefs_persist() {
    let _g = crate::common::env_guard();
    let cfg = temp_dir("blk_cfg");
    let ws = temp_dir("blk_ws");
    let _cfg_env = crate::common::ScopedEnv::set(CONFIG_DIR_ENV, &cfg);

    create_gen09_sample_project(&ws).expect("sample project");
    let mut s = S::load_workspace_with_lang(Some(&ws), Some("en"));
    s.use_null_audio_backend();
    assert!(s.project_loaded);

    // Add a SpatialSet with a hidden volume so spatial eval exercises occlusion checks
    s.project.sets.push(SpatialSet {
        id: "set_era1_F_noah_vineyard".to_string(),
        name: "Noah's Vineyard & Shelter".to_string(),
        description: "Test shelter set".to_string(),
        ground_y: 0.0,
        elements: vec![
            SpatialElement {
                id: "shelter_main".to_string(),
                name: "Timber Shelter".to_string(),
                kind: SpatialElementKind::Shelter,
                position: [0.0, 0.0, -4.2],
                size: [5.0, 3.0, 4.0],
                yaw_deg: 0.0,
                is_hidden_volume: false,
                notes: String::new(),
            },
            SpatialElement {
                id: "shelter_hidden".to_string(),
                name: "Hidden Interior".to_string(),
                kind: SpatialElementKind::OcclusionVolume,
                position: [0.0, 0.0, -5.0],
                size: [3.0, 1.6, 1.8],
                yaw_deg: 0.0,
                is_hidden_volume: true,
                notes: String::new(),
            },
        ],
        reference_images: Vec::new(),
    });

    s.apply_action(A::SelectTab(WorkbenchTab::Blocking as usize));
    s.apply_action(A::SelectShot(0));
    s.apply_action(A::SetBlockingMode(2)); // Stage3D
    assert_eq!(
        s.current_shot().and_then(|sh| sh.blocking.as_ref()).map(|b| b.mode),
        Some(GuidanceMode::Stage3D)
    );

    s.apply_action(A::AssignBlockingSet(Some("set_era1_F_noah_vineyard".to_string())));
    assert_eq!(
        s.current_shot()
            .and_then(|sh| sh.blocking.as_ref())
            .and_then(|b| b.set_id.as_deref()),
        Some("set_era1_F_noah_vineyard")
    );
    assert!(s.blocking_ui.eval_cache.checks.len() >= 5);

    // Ensure at least one character exists and move Start/End positions + yaw + pose
    if s.current_shot()
        .and_then(|sh| sh.blocking.as_ref())
        .is_none_or(|b| b.characters.is_empty())
    {
        s.apply_action(A::AddBlockingChar);
    }
    s.apply_action(A::SetBlockingEditEnd(false));
    s.apply_action(A::MoveBlockingCharTo(0, 120, -40));
    s.apply_action(A::SetBlockingEditEnd(true));
    s.apply_action(A::MoveBlockingCharTo(0, 150, -90));
    s.apply_action(A::NudgeBlockingCharYaw(0, 45));
    let pose_before = s
        .current_shot()
        .and_then(|sh| sh.blocking.as_ref())
        .map(|b| b.characters[0].end_pose)
        .unwrap();
    s.apply_action(A::CycleBlockingCharPose(0));
    let pose_after = s
        .current_shot()
        .and_then(|sh| sh.blocking.as_ref())
        .map(|b| b.characters[0].end_pose)
        .unwrap();
    assert_ne!(pose_before, pose_after);
    assert_eq!(pose_after, PosePreset::LookingUp);

    // Drag gesture coalesces into a single Undo entry and saves on CommitBlockingDrag
    let undo_before_drag = s.undo_depth();
    s.apply_action(A::SelectStageHandle(1, 0)); // camera
    s.apply_action(A::MoveBlockingCameraTo(50, 450));
    s.apply_action(A::MoveBlockingCameraTo(80, 420));
    s.apply_action(A::CommitBlockingDrag);
    assert_eq!(s.undo_depth(), undo_before_drag + 1);

    // Undo restores previous camera position cleanly
    s.apply_action(A::Undo);
    let cam_after_undo = s
        .current_shot()
        .and_then(|sh| sh.blocking.as_ref())
        .map(|b| b.camera.end_pos)
        .unwrap();
    assert!((cam_after_undo[0] - 0.8).abs() > 0.1);
    s.apply_action(A::Redo);

    // Reload from disk verifies atomic persistence of blocking state
    let reloaded = S::load_workspace_with_lang(Some(&ws), Some("en"));
    let r_blk = reloaded
        .current_shot()
        .and_then(|sh| sh.blocking.as_ref())
        .expect("reloaded blocking");
    assert_eq!(r_blk.mode, GuidanceMode::Stage3D);
    assert_eq!(r_blk.set_id.as_deref(), Some("set_era1_F_noah_vineyard"));
    assert_eq!(r_blk.characters[0].end_pose, PosePreset::LookingUp);

    // Editable Blender binary path persists to UserPrefs
    s.apply_action(A::FocusTextInput(T::BlenderBinPath));
    s.apply_action(A::CommitText("/opt/custom/blender-5.2".to_string()));
    s.apply_action(A::BlurTextInput);
    let saved_prefs = UserPrefs::load();
    assert_eq!(
        saved_prefs.blender_bin.as_deref(),
        Some("/opt/custom/blender-5.2")
    );

    drop(_cfg_env);
    let _ = fs::remove_dir_all(&ws);
    let _ = fs::remove_dir_all(&cfg);
}

#[cfg(unix)]
#[test]
fn last_plan_dir_preserves_symlink_fuse_path_without_canonicalize() {
    use std::os::unix::fs::symlink;

    let _g = crate::common::env_guard();
    let cfg = temp_dir("fuse_cfg");
    let real_parent = temp_dir("fuse_real");
    let link_root = temp_dir("fuse_link");
    let ws = temp_dir("fuse_ws");
    let _cfg_env = crate::common::ScopedEnv::set(CONFIG_DIR_ENV, &cfg);

    let real_plans = real_parent.join("plans_backing");
    fs::create_dir_all(&real_plans).unwrap();
    let plan_file_real = real_plans.join("chapter09.md");
    fs::write(&plan_file_real, "# Chapter 9\n## Shot 1\nNoah walks.\n").unwrap();

    // Simulate a cloud FUSE mount symlink path
    let fuse_mount = link_root.join("cloud_fuse_mount");
    symlink(&real_plans, &fuse_mount).expect("create symlink");
    let fuse_plan_path = fuse_mount.join("chapter09.md");

    let mut prefs = UserPrefs::default();
    prefs.record_recent_plan(&fuse_plan_path);
    prefs.save().expect("save prefs");

    let mut s = S::load_workspace_with_lang(Some(&ws), Some("en"));
    s.apply_action(A::OpenFilePicker(K::PlanMarkdown));
    let fp = s.file_picker.as_ref().expect("file picker opened");
    assert_eq!(
        fp.current_dir, fuse_mount,
        "picker must preserve FUSE/symlink path verbatim without canonicalizing"
    );

    drop(_cfg_env);
    let _ = fs::remove_dir_all(&ws);
    let _ = fs::remove_dir_all(&link_root);
    let _ = fs::remove_dir_all(&real_parent);
    let _ = fs::remove_dir_all(&cfg);
}

#[test]
fn native_gui_first_frame_picker_gate_and_video_render_under_100mib() {
    let _g = crate::common::env_guard();
    let ws = temp_dir("ff_gui_ws");
    let cfg = temp_dir("ff_gui_cfg");
    let _cfg_env = crate::common::ScopedEnv::set(CONFIG_DIR_ENV, &cfg);

    vcue_core::create_blank_v4_project(&ws, "First Frame Native GUI Test")
        .expect("create blank project");
    let kf_dir = ws.join("keyframes");
    fs::create_dir_all(&kf_dir).unwrap();
    let kf1 = kf_dir.join("kf_alpha.png");
    let kf2 = kf_dir.join("kf_beta.png");
    vcue_splice::synthesize_keyframe_png(&kf1, 160, 90, 10, vcue_splice::SynthTierStyle::Standard)
        .unwrap();
    vcue_splice::synthesize_keyframe_png(&kf2, 160, 90, 20, vcue_splice::SynthTierStyle::Highlight)
        .unwrap();

    let mut s = S::load_workspace_with_lang(Some(&ws), Some("en"));
    s.use_null_audio_backend();
    s.apply_action(A::SelectTab(WorkbenchTab::Video as usize));

    // 1. Standard shot MUST block GenerateShotVideoMock before first-frame approval
    let takes_before = s.project.takes.len();
    s.apply_action(A::GenerateShotVideoMock);
    s.wait_for_background_jobs();
    assert_eq!(
        s.project.takes.len(),
        takes_before,
        "Standard GenerateShotVideoMock must be blocked without approved first frame"
    );
    assert!(
        s.status_line.contains("first frame"),
        "expected first-frame block error in status_line, got: {}",
        s.status_line
    );

    // 2. Import two first-frame candidates via ShotFirstFrame picker -> cached as real thumbnails
    for name in ["kf_alpha.png", "kf_beta.png"] {
        s.apply_action(A::OpenFilePicker(K::ShotFirstFrame));
        let idx = s
            .file_picker
            .as_ref()
            .expect("ShotFirstFrame picker")
            .entries
            .iter()
            .position(|p| p.file_name().and_then(|n| n.to_str()) == Some(name))
            .expect("kf entry found");
        s.apply_action(A::PickBrowserFile(idx));
    }
    assert_eq!(s.current_shot().unwrap().first_frames.len(), 2);
    assert!(s.current_shot().unwrap().approved_first_frame_id.is_none());
    assert_eq!(
        s.first_frame_cache.len(),
        2,
        "expected 2 decoded first-frame thumbnails in bounded cache"
    );

    // 3. Select & Approve candidate 0 -> unlocks GenerateShotVideoMock
    s.apply_action(A::SelectFirstFrame(0));
    let c0_id = s.current_shot().unwrap().first_frames[0].id.clone();
    assert_eq!(
        s.current_shot().unwrap().selected_first_frame_id.as_deref(),
        Some(c0_id.as_str())
    );
    s.apply_action(A::ApproveFirstFrame(0));
    assert_eq!(
        s.current_shot().unwrap().approved_first_frame_id.as_deref(),
        Some(c0_id.as_str())
    );

    s.apply_action(A::GenerateShotVideoMock);
    s.wait_for_background_jobs();
    assert_eq!(s.project.takes.len(), takes_before + 1);

    // 4. Toggle text-only mode and verify Undo restores it
    s.apply_action(A::ToggleNoFirstFrame);
    assert!(s.current_shot().unwrap().no_first_frame);
    s.apply_action(A::Undo);
    assert!(!s.current_shot().unwrap().no_first_frame);

    // 5. Render Video tab offscreen with real first-frame thumbnails <= 100 MiB RSS
    let out_png = ws.join("video_first_frame_tab.png");
    let rep = render_frame_to_png(&mut s, 1280, 800, &out_png).expect("render video tab");
    assert!(out_png.is_file());
    assert!(
        rep.rss_mib <= 100.0,
        "Video tab with first-frame thumbnails exceeded 100 MiB RSS: {:.1} MiB",
        rep.rss_mib
    );

    drop(_cfg_env);
    let _ = fs::remove_dir_all(&ws);
    let _ = fs::remove_dir_all(&cfg);
}
