//! V13, V14, and V15-2 Native GUI integration tests (synthetic fixtures only).

use cosmic_text::SwashCache;
use std::fs;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};
use vcue_core::{add_remark, reply_remark, save_v4_workspace_pair};
use vcue_gui::{render_to_buffer, WorkbenchState, WorkbenchTab};
use vcue_gui_primitives::controls::{Action, Controls};
use vcue_gui_primitives::prefs::{is_test_harness_process, should_use_user_prefs, UserPrefs};
use vcue_model::{
    count_remark_board_statuses, remark_board_status, sha256_file, sheet_age_display,
    sheet_display_name, sheet_title_display, Chapter, FileRef, FourViews, ProjectHistoryV4,
    ProjectV4, QualityTier, RemarkBoardStatus, RemarkContext, RemarkStatus, Sheet, Shot,
    SCHEMA_PROJECT_V4,
};

struct TempDirGuard(PathBuf);

impl TempDirGuard {
    fn new(tag: &str) -> Self {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0);
        let dir = std::env::temp_dir().join(format!(
            "vcue_v13_v14_v15_gui_{tag}_{}_{}",
            std::process::id(),
            nanos
        ));
        fs::create_dir_all(&dir).expect("create temp dir");
        Self(dir)
    }
    fn path(&self) -> &Path {
        &self.0
    }
}

impl Drop for TempDirGuard {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn write_solid_png(path: &Path, w: u32, h: u32, rgb: [u8; 3]) -> FileRef {
    if let Some(p) = path.parent() {
        fs::create_dir_all(p).expect("mkdir");
    }
    let file = fs::File::create(path).expect("create png");
    let mut enc = png::Encoder::new(std::io::BufWriter::new(file), w, h);
    enc.set_color(png::ColorType::Rgb);
    enc.set_depth(png::BitDepth::Eight);
    let mut writer = enc.write_header().expect("png header");
    let mut pixels = Vec::with_capacity((w * h * 3) as usize);
    for _ in 0..(w * h) {
        pixels.extend_from_slice(&rgb);
    }
    writer.write_image_data(&pixels).expect("png data");
    drop(writer);
    let rel = path
        .file_name()
        .and_then(|n| n.to_str())
        .map(|n| format!("sheets/{n}"))
        .unwrap_or_default();
    FileRef {
        path: rel,
        sha256: sha256_file(path).expect("sha"),
    }
}

fn build_v13_v14_workspace(ws: &Path) {
    let face_noah = write_solid_png(&ws.join("sheets/noah_face.png"), 64, 80, [190, 150, 120]);
    let front_noah = write_solid_png(&ws.join("sheets/noah_front.png"), 64, 96, [150, 130, 110]);
    let face_shem = write_solid_png(&ws.join("sheets/shem_face.png"), 64, 80, [210, 190, 160]);

    let specs = [
        ("sheet_ham_30s", "chr_era1_ham", "30s", None, None),
        ("sheet_ham_late20s", "chr_era1_ham", "late20s", None, None),
        ("sheet_japheth_30s", "chr_era1_japheth", "30s", None, None),
        ("sheet_japheth_late20s", "chr_era1_japheth", "late20s", None, None),
        ("sheet_noah_graying", "chr_era1_noah", "graying", None, None),
        ("sheet_noah_white80", "chr_era1_noah", "white80", None, None),
        ("sheet_noah_young33", "chr_era1_noah", "young33", None, None),
        (
            "sheet_noah_young33_2",
            "chr_era1_noah",
            "young33",
            Some("노아".to_string()),
            Some("노아 33세 외형".to_string()),
        ),
        ("sheet_shem_30s", "chr_era1_shem", "30s", None, None),
        ("sheet_shem_60s", "chr_era1_shem", "60s", None, None),
        ("sheet_shem_late20s", "chr_era1_shem", "late20s", None, None),
    ];

    let sheets: Vec<Sheet> = specs
        .into_iter()
        .map(|(id, cid, age, dn, al)| Sheet {
            id: id.to_string(),
            character_id: cid.to_string(),
            age: age.to_string(),
            display_name: dn,
            age_label: al,
            outfit: format!("hemp robe {age}"),
            views: FourViews {
                face: Some(if cid.contains("shem") {
                    face_shem.clone()
                } else {
                    face_noah.clone()
                }),
                front: Some(front_noah.clone()),
                left: None,
                right: None,
                back: None,
            },
            forbid: Vec::new(),
            locked: false,
        })
        .collect();

    let project = ProjectV4 {
        schema: SCHEMA_PROJECT_V4.to_string(),
        chapter: Chapter {
            schema: SCHEMA_PROJECT_V4.to_string(),
            id: "ch_test".to_string(),
            title: "Synthetic Chapter".to_string(),
            fps: 24,
            width: 1344,
            height: 768,
            shot_ids: vec!["sh_01".to_string(), "sh_02".to_string()],
            bgm_regions: Vec::new(),
            bgm_candidates: Vec::new(),
            selected_bgm_candidate_id: None,
            script: Vec::new(),
            bgm_mix: None,
            bgm_dips: Vec::new(),
        },
        lines: Vec::new(),
        shots: vec![
            Shot {
                id: "sh_01".to_string(),
                title: "Opening".to_string(),
                direction: "Opening wide".to_string(),
                duration_frames: 120,
                quality_tier: QualityTier::Standard,
                lines: Vec::new(),
                sheet_ids: vec!["sheet_noah_graying".to_string(), "sheet_shem_30s".to_string()],
                selected_take_id: None,
                approved_take_id: None,
                blocking: None,
                first_frames: Vec::new(),
                selected_first_frame_id: None,
                approved_first_frame_id: None,
                no_first_frame: false,
                part_label: None,
                act_label: Some("Act 1".to_string()),
            },
            Shot {
                id: "sh_02".to_string(),
                title: "Close".to_string(),
                direction: "Close up".to_string(),
                duration_frames: 96,
                quality_tier: QualityTier::Highlight,
                lines: Vec::new(),
                sheet_ids: vec!["sheet_noah_white80".to_string()],
                selected_take_id: None,
                approved_take_id: None,
                blocking: None,
                first_frames: Vec::new(),
                selected_first_frame_id: None,
                approved_first_frame_id: None,
                no_first_frame: false,
                part_label: None,
                act_label: Some("Act 2".to_string()),
            },
        ],
        takes: Vec::new(),
        repairs: Vec::new(),
        sheets,
        sets: Vec::new(),
        objects: Vec::new(),
    };
    let history = ProjectHistoryV4::new();
    save_v4_workspace_pair(ws, &project, &history).expect("save workspace");

    // Seed 24 remarks spanning all 4 bulletin-board status buckets
    for i in 1..=24u32 {
        let e = add_remark(
            ws,
            &format!("Remark #{i} line one\nSecond line details for #{i}"),
            RemarkContext {
                tab: "watch".to_string(),
                shot_id: Some("sh_01".to_string()),
                local_frame: Some((i * 3) % 100),
                global_frame: Some((i * 3) % 100),
                chapter_time_sec: Some((i as f64) * 0.5),
                ..Default::default()
            },
        )
        .expect("add remark");
        match i % 4 {
            1 => {} // waiting (no reply)
            2 => {
                reply_remark(ws, &e.id, "Working on it", RemarkStatus::Open)
                    .expect("reply open");
            }
            3 => {
                reply_remark(ws, &e.id, "Fixed and re-imported", RemarkStatus::Done)
                    .expect("reply done");
                // Mark fixed_watch_again = true
                let mut store = vcue_core::load_remarks(ws).expect("load");
                if let Some(item) = store.remarks.iter_mut().find(|r| r.id == e.id) {
                    item.fixed_watch_again = Some(true);
                }
                store
                    .save_atomic(ws.join(vcue_model::REMARKS_V1_FILENAME))
                    .expect("save fixed");
            }
            _ => {
                reply_remark(ws, &e.id, "Answered explanation", RemarkStatus::Done)
                    .expect("reply answered");
                let mut store = vcue_core::load_remarks(ws).expect("load");
                if let Some(item) = store.remarks.iter_mut().find(|r| r.id == e.id) {
                    item.fixed_watch_again = None;
                }
                store
                    .save_atomic(ws.join(vcue_model::REMARKS_V1_FILENAME))
                    .expect("save answered");
            }
        }
    }
}

#[test]
fn v15_2_integration_test_never_uses_real_user_prefs_without_config_dir() {
    let _guard = crate::common::env_guard();
    assert!(
        is_test_harness_process(),
        "integration test binary under deps/ must be detected as a test harness"
    );
    if std::env::var_os("VCUE_CONFIG_DIR").is_none() {
        assert!(
            !should_use_user_prefs(),
            "tests/*.rs must not read/write real ~/.config/vcue/prefs.json when VCUE_CONFIG_DIR is unset"
        );
        let mut prefs = UserPrefs::default();
        let fake_blender = std::env::temp_dir().join("fake_blender_must_not_persist");
        prefs.set_blender_bin(fake_blender.to_str());
        assert!(prefs.save().is_ok(), "UserPrefs::save() must be a safe no-op in tests");
    }
}

#[test]
fn v13_native_sheets_scroll_display_names_lightbox_and_watch_shot_chars() {
    let _env_read = crate::common::env_read_guard();
    let tmp = TempDirGuard::new("v13");
    build_v13_v14_workspace(tmp.path());

    let mut state = WorkbenchState::load_workspace_with_lang(Some(tmp.path()), Some("ko"));
    assert_eq!(state.project.sheets.len(), 11);

    // V13-2: Friendly localized display names & stage labels (no raw chr_era1_ham / young33)
    assert_eq!(
        sheet_display_name(&state.project, &state.project.sheets[0], "ko"),
        "함"
    );
    assert_eq!(sheet_age_display(&state.project.sheets[0], "ko"), "30대");
    assert_eq!(
        sheet_title_display(&state.project, &state.project.sheets[6], "ko"),
        "노아 (33세 외형)"
    );
    assert_eq!(
        sheet_title_display(&state.project, &state.project.sheets[7], "ko"),
        "노아 (노아 33세 외형)"
    );
    assert_eq!(
        sheet_title_display(&state.project, &state.project.sheets[8], "ko"),
        "셈 (30대)"
    );

    // V13-1: Switch to Characters tab at 1366x840 and scroll to reach Shem's 3 sheets (idx 8, 9, 10)
    state.apply_action(Action::SelectTab(WorkbenchTab::Characters as usize));
    let mut controls = Controls::default();
    let mut fs = crate::common::font_system();
    let mut swash = SwashCache::new();
    let mut buf = vec![0u32; 1366 * 840];
    render_to_buffer(&state, &mut controls, &mut fs, &mut swash, &mut buf, 1366, 840);
    assert!(
        controls
            .hits
            .iter()
            .any(|h| matches!(h.action, Action::ScrollSheetList(3))),
        "Characters tab must expose scroll control for >7 sheets"
    );

    state.apply_action(Action::ScrollSheetList(6));
    render_to_buffer(&state, &mut controls, &mut fs, &mut swash, &mut buf, 1366, 840);
    for shem_idx in [8usize, 9, 10] {
        assert!(
            controls
                .hits
                .iter()
                .any(|h| h.action == Action::SelectSheet(shem_idx)),
            "Scrolled Characters list at 1366x840 must reach Shem sheet index {shem_idx}"
        );
    }

    // V13-3: Clicking a loaded sheet view opens the lightbox modal, Esc closes it
    state.apply_action(Action::SelectSheet(4)); // Noah graying
    render_to_buffer(&state, &mut controls, &mut fs, &mut swash, &mut buf, 1366, 840);
    assert!(
        controls
            .hits
            .iter()
            .any(|h| h.action == Action::OpenSheetLightbox(4, 0)),
        "Clicking face image tile must emit OpenSheetLightbox(4, 0)"
    );
    state.apply_action(Action::OpenSheetLightbox(4, 0));
    assert_eq!(state.v0.sheet_lightbox, Some((4, 0)));
    assert!(state.v0.lightbox_frame.is_some());
    render_to_buffer(&state, &mut controls, &mut fs, &mut swash, &mut buf, 1366, 840);
    assert!(controls.hits.iter().any(|h| h.action == Action::CloseSheetLightbox));
    state.apply_action(Action::CancelActive);
    assert_eq!(state.v0.sheet_lightbox, None);

    // V13-4: Watch screen "Shot Characters" toggle displays canonical faces beside the frame
    state.apply_action(Action::SelectTab(WorkbenchTab::Main as usize));
    render_to_buffer(&state, &mut controls, &mut fs, &mut swash, &mut buf, 1366, 840);
    assert!(controls.hits.iter().any(|h| h.action == Action::ToggleV0ShotChars));
    state.apply_action(Action::ToggleV0ShotChars);
    assert!(state.v0.show_shot_chars);
    assert!(
        state
            .sheet_view_cache
            .contains_key(&("sheet_noah_graying".to_string(), 0)),
        "Toggling Shot Characters must load Noah's canonical face thumbnail"
    );
    render_to_buffer(&state, &mut controls, &mut fs, &mut swash, &mut buf, 1366, 840);
    assert!(
        controls
            .hits
            .iter()
            .any(|h| h.action == Action::OpenSheetLightbox(4, 0)),
        "Shot Characters strip on Watch screen must render clickable Noah canonical face"
    );
}

#[test]
fn v14_native_remarks_bulletin_board_pagination_filters_and_detail() {
    let _env_read = crate::common::env_read_guard();
    let tmp = TempDirGuard::new("v14");
    build_v13_v14_workspace(tmp.path());

    let mut state = WorkbenchState::load_workspace_with_lang(Some(tmp.path()), Some("ko"));
    assert_eq!(state.remarks.items.len(), 24);

    let counts = count_remark_board_statuses(&state.remarks.items);
    assert_eq!(counts.all, 24);
    assert_eq!(counts.waiting, 6);
    assert_eq!(counts.in_progress, 6);
    assert_eq!(counts.fixed, 6);
    assert_eq!(counts.answered, 6);
    assert_eq!(remark_board_status(&state.remarks.items[0]), RemarkBoardStatus::Waiting);
    assert_eq!(remark_board_status(&state.remarks.items[1]), RemarkBoardStatus::InProgress);
    assert_eq!(remark_board_status(&state.remarks.items[2]), RemarkBoardStatus::Fixed);
    assert_eq!(remark_board_status(&state.remarks.items[3]), RemarkBoardStatus::Answered);

    state.apply_action(Action::ToggleRemarksDrawer);
    assert!(state.remarks.show_drawer);

    let mut controls = Controls::default();
    let mut fs = crate::common::font_system();
    let mut swash = SwashCache::new();
    let mut buf = vec![0u32; 1366 * 840];
    render_to_buffer(&state, &mut controls, &mut fs, &mut swash, &mut buf, 1366, 840);

    // Page 0 shows exactly 10 newest rows (indices 23 down to 14)
    let row_hits: Vec<usize> = controls
        .hits
        .iter()
        .filter_map(|h| match h.action {
            Action::ToggleRemarkDetail(idx) => Some(idx),
            _ => None,
        })
        .collect();
    assert_eq!(row_hits.len(), 10, "Bulletin board must show 10 rows per page");
    assert_eq!(row_hits[0], 23, "Newest remark must appear first");
    assert_eq!(row_hits[9], 14);

    // Clicking a row expands detail with WatchRemarkRange jump button
    state.apply_action(Action::ToggleRemarkDetail(22));
    render_to_buffer(&state, &mut controls, &mut fs, &mut swash, &mut buf, 1366, 840);
    assert!(
        controls
            .hits
            .iter()
            .any(|h| h.action == Action::WatchRemarkRange(22)),
        "Expanded detail row must offer jump-to-spot button"
    );

    // Filtering by Fixed (code 3) shows exactly 6 rows
    state.apply_action(Action::SetRemarksBoardFilter(3));
    render_to_buffer(&state, &mut controls, &mut fs, &mut swash, &mut buf, 1366, 840);
    let fixed_hits: Vec<usize> = controls
        .hits
        .iter()
        .filter_map(|h| match h.action {
            Action::ToggleRemarkDetail(idx) => Some(idx),
            _ => None,
        })
        .collect();
    assert_eq!(fixed_hits.len(), 6, "Fixed filter must show only the 6 fixed remarks");
}
