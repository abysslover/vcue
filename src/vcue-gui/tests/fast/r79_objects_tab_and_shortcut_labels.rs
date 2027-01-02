//! R79 (VCUE v0.0.63) fast regression tests:
//! 1. 8-tab layout (`0. Watch` .. `7. Export`) with `3. Objects` & `4. Blocking` labels,
//!    keyboard `1..8` switching, and `--tab 3`/`--tab 4` initial tab wiring.
//! 2. Real workspace `3. Objects` workflow: quick-add Building / GarmentCloth / Prop,
//!    text editing (name/notes/prompt), verified PNG ref import (SHA-256 + preview),
//!    lightbox open/close (Escape), lock toggle, shot link/unlink, and generation request
//!    emission (`work/object_requests/*.json`).
//! 3. Header tab non-overlap and shortcut-backed button dynamic widths (`ko` and `en` at 1280x800).

use cosmic_text::{FontSystem, SwashCache};
use std::fs;
use std::path::{Path, PathBuf};
use vcue_gui::{map_non_text_shortcut_key, render_to_buffer, WorkbenchState, WorkbenchTab};
use vcue_gui_primitives::controls::{Action, Controls, FilePickerKind, TextInputTarget};
use vcue_model::{
    sha256_file, Chapter, ObjectCategory, ProjectHistoryV4, ProjectV4, QualityTier, Shot,
    HISTORY_V4_FILENAME, PROJECT_V4_FILENAME, SCHEMA_PROJECT_V4,
};
use winit::keyboard::{Key, KeyCode, NativeKeyCode, PhysicalKey};

fn temp_ws(tag: &str) -> PathBuf {
    let base = std::env::temp_dir().join(format!(
        "vcue_r79_{tag}_{}_{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0)
    ));
    let _ = fs::remove_dir_all(&base);
    fs::create_dir_all(&base).expect("mkdir temp ws");
    base
}

fn write_tiny_png(path: &Path) {
    let file = fs::File::create(path).expect("create png");
    let mut enc = png::Encoder::new(file, 4, 4);
    enc.set_color(png::ColorType::Rgb);
    enc.set_depth(png::BitDepth::Eight);
    let mut w = enc.write_header().expect("png header");
    let pixels = vec![120u8; 4 * 4 * 3];
    w.write_image_data(&pixels).expect("png data");
}

fn seed_minimal_ws(ws: &Path) {
    let proj = ProjectV4 {
        schema: SCHEMA_PROJECT_V4.to_string(),
        chapter: Chapter {
            schema: SCHEMA_PROJECT_V4.to_string(),
            id: "ch_r79".to_string(),
            title: "R79 Objects Test".to_string(),
            fps: 24,
            width: 1344,
            height: 768,
            shot_ids: vec!["s1".to_string()],
            bgm_regions: Vec::new(),
            bgm_candidates: Vec::new(),
            selected_bgm_candidate_id: None,
            script: Vec::new(),
            bgm_mix: None,
            bgm_dips: Vec::new(),
        },
        lines: Vec::new(),
        shots: vec![Shot {
            id: "s1".to_string(),
            title: "Shot 1".to_string(),
            duration_frames: 48,
            direction: "Exterior wide establishing shot".to_string(),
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
        sheets: Vec::new(),
        sets: Vec::new(),
        objects: Vec::new(),
    };
    fs::write(
        ws.join(PROJECT_V4_FILENAME),
        serde_json::to_vec_pretty(&proj).expect("ser proj"),
    )
    .expect("save project");
    fs::write(
        ws.join(HISTORY_V4_FILENAME),
        serde_json::to_vec_pretty(&ProjectHistoryV4::new()).expect("ser hist"),
    )
    .expect("save history");
}

fn render_collect(
    state: &WorkbenchState,
    w: usize,
    h: usize,
) -> (Controls, FontSystem) {
    let mut controls = Controls::default();
    let mut fs_ctx = FontSystem::new();
    let mut swash = SwashCache::new();
    let mut buf = vec![0u32; w * h];
    render_to_buffer(state, &mut controls, &mut fs_ctx, &mut swash, &mut buf, w, h);
    (controls, fs_ctx)
}

fn find_hit_width(controls: &Controls, action: &Action) -> Option<f32> {
    controls
        .hits
        .iter()
        .find(|h| &h.action == action)
        .map(|h| h.rect[2] - h.rect[0])
}

#[test]
fn eight_tabs_layout_and_keyboard_switching() {
    assert_eq!(WorkbenchTab::ALL.len(), 8);
    assert_eq!(WorkbenchTab::from_index(3), WorkbenchTab::Objects);
    assert_eq!(WorkbenchTab::from_index(4), WorkbenchTab::Blocking);
    assert_eq!(WorkbenchTab::from_index(5), WorkbenchTab::Sound);
    assert_eq!(WorkbenchTab::from_index(6), WorkbenchTab::Video);
    assert_eq!(WorkbenchTab::from_index(7), WorkbenchTab::Export);

    for (idx, ch) in ['1', '2', '3', '4', '5', '6', '7', '8'].into_iter().enumerate() {
        let mut s = [0u8; 4];
        let k = ch.encode_utf8(&mut s);
        assert_eq!(
            map_non_text_shortcut_key(
                Key::Character(k),
                PhysicalKey::Unidentified(NativeKeyCode::Unidentified),
                WorkbenchTab::Main,
                false,
                24,
                false,
                false,
            ),
            Some(Action::SelectTab(idx)),
        );
    }
    assert_eq!(
        map_non_text_shortcut_key(
            Key::Character("8"),
            PhysicalKey::Code(KeyCode::Digit8),
            WorkbenchTab::Main,
            false,
            24,
            false,
            false,
        ),
        Some(Action::SelectTab(7)),
    );

    let mut ko = WorkbenchState::demo_with_lang(None, Some("ko"));
    ko.use_null_audio_backend();
    assert_eq!(ko.i18n.t(WorkbenchTab::Objects.label_key()), "3. 객체");
    assert_eq!(ko.i18n.t(WorkbenchTab::Blocking.label_key()), "4. 블로킹");
    assert_eq!(ko.i18n.t(WorkbenchTab::Export.label_key()), "7. 내보내기");
    assert_eq!(ko.project.objects.len(), 3);
    ko.set_initial_tab(WorkbenchTab::from_index(3));
    assert_eq!(ko.active_tab, WorkbenchTab::Objects);
    ko.set_initial_tab(WorkbenchTab::from_index(4));
    assert_eq!(ko.active_tab, WorkbenchTab::Blocking);

    let mut en = WorkbenchState::demo_with_lang(None, Some("en"));
    en.use_null_audio_backend();
    assert_eq!(en.i18n.t(WorkbenchTab::Objects.label_key()), "3. Objects");
    assert_eq!(en.i18n.t(WorkbenchTab::Blocking.label_key()), "4. Blocking");
    assert_eq!(en.i18n.t(WorkbenchTab::Export.label_key()), "7. Export");
}

#[test]
fn objects_tab_real_workspace_crud_ref_import_lightbox_and_request_json() {
    let _g = crate::common::env_guard();
    let ws = temp_ws("crud");
    seed_minimal_ws(&ws);
    let sample_png = ws.join("sample_master.png");
    write_tiny_png(&sample_png);
    let expected_sha = sha256_file(&sample_png).expect("sha");

    let mut state = WorkbenchState::load_workspace_with_lang(Some(&ws), Some("ko"));
    state.use_null_audio_backend();
    state.apply_action(Action::SelectTab(WorkbenchTab::Objects as usize));
    assert_eq!(state.active_tab, WorkbenchTab::Objects);

    // Quick-add Building, GarmentCloth, Prop
    state.apply_action(Action::AddObject(0));
    state.apply_action(Action::AddObject(1));
    state.apply_action(Action::AddObject(2));
    assert_eq!(state.project.objects.len(), 3);
    assert_eq!(state.project.objects[0].category, ObjectCategory::Building);
    assert_eq!(state.project.objects[1].category, ObjectCategory::GarmentCloth);
    assert_eq!(state.project.objects[2].category, ObjectCategory::Prop);

    // Select Building and edit name/notes/prompt
    state.apply_action(Action::SelectObject(0));
    state.apply_action(Action::FocusTextInput(TextInputTarget::ObjectName));
    state.apply_action(Action::CommitText(" 테스트".to_string()));
    state.apply_action(Action::BlurTextInput);
    assert!(state.project.objects[0].name.ends_with("테스트"));

    state.apply_action(Action::FocusTextInput(TextInputTarget::ObjectNotes));
    state.apply_action(Action::CommitText(" 메모추가".to_string()));
    state.apply_action(Action::BlurTextInput);
    assert!(state.project.objects[0].description.contains("메모추가"));

    state.apply_action(Action::FocusTextInput(TextInputTarget::ObjectPrompt));
    state.apply_action(Action::CommitText(" canonical_tag".to_string()));
    state.apply_action(Action::BlurTextInput);
    assert!(state.project.objects[0].prompt.contains("canonical_tag"));

    // Import reference master image via picker action + import dispatch
    state.apply_action(Action::ImportObjectRefImage);
    assert_eq!(
        state.file_picker.as_ref().map(|p| p.kind),
        Some(FilePickerKind::ObjectRefPng)
    );
    state.apply_action(Action::CancelActive); // close picker
    // Perform real import via vcue_core helper and verify reload + thumbnail + lightbox
    let obj_id = state.project.objects[0].id.clone();
    vcue_core::add_object_ref_image(
        &ws,
        &vcue_core::ObjectRefInput {
            object_id: obj_id,
            id: None,
            label: "front_master".to_string(),
            image: sample_png,
            notes: String::new(),
            replace: false,
        },
    )
    .expect("import object ref");
    let mut state = WorkbenchState::load_workspace_with_lang(Some(&ws), Some("ko"));
    state.use_null_audio_backend();
    state.apply_action(Action::SelectTab(WorkbenchTab::Objects as usize));
    assert_eq!(state.project.objects[0].reference_images[0].sha256, expected_sha);

    state.apply_action(Action::OpenObjectLightbox(0, 0));
    assert_eq!(state.objects_ui.lightbox, Some((0, 0)));
    let (lb_controls, _) = render_collect(&state, 1280, 800);
    assert!(lb_controls
        .hits
        .iter()
        .any(|h| h.action == Action::CloseObjectLightbox));
    state.apply_action(Action::CancelActive); // Escape closes lightbox
    assert_eq!(state.objects_ui.lightbox, None);

    // Toggle lock & link/unlink current shot
    state.apply_action(Action::ToggleObjectLock);
    assert!(state.project.objects[0].locked);
    state.apply_action(Action::ToggleObjectLock);
    assert!(!state.project.objects[0].locked);

    state.apply_action(Action::LinkObjectCurrentShot);
    assert_eq!(state.project.objects[0].shot_ids, vec!["s1".to_string()]);
    state.apply_action(Action::LinkObjectCurrentShot);
    assert!(state.project.objects[0].shot_ids.is_empty());

    // Cycle provider & create generation request -> verify job JSON emitted
    state.apply_action(Action::CycleObjectProvider);
    assert_eq!(state.objects_ui.provider(), "qwen-edit");
    state.apply_action(Action::RequestObjectGeneration);
    assert_eq!(state.project.objects[0].requests.len(), 1);
    let job_rel = state.project.objects[0].requests[0]
        .job_path
        .clone()
        .expect("job_path");
    let job_abs = ws.join(job_rel);
    assert!(job_abs.is_file(), "expected job JSON at {}", job_abs.display());

    // Stepper from Objects -> Blocking
    state.apply_action(Action::NextWorkflowStep);
    assert_eq!(state.active_tab, WorkbenchTab::Blocking);

    let _ = fs::remove_dir_all(&ws);
}

#[test]
fn header_tabs_no_overlap_and_shortcut_buttons_no_clip_ko_and_en() {
    for lang in ["ko", "en"] {
        let mut state = WorkbenchState::demo_with_lang(None, Some(lang));
        state.use_null_audio_backend();

        // Watch tab (0. 보기 / 0. Watch)
        state.apply_action(Action::SelectTab(WorkbenchTab::Main as usize));
        let (mut wc, mut fs_ctx) = render_collect(&state, 1280, 800);

        // 1. All 8 header tabs exist with zero pairwise overlap and sufficient width
        let mut tab_rects = Vec::new();
        for tab in WorkbenchTab::ALL {
            let lbl = state.i18n.t(tab.label_key());
            let r = wc
                .hits
                .iter()
                .find(|h| h.action == Action::SelectTab(tab as usize))
                .map(|h| h.rect)
                .unwrap_or_else(|| panic!("[{lang}] missing tab {:?}", tab));
            let need = wc.width(&mut fs_ctx, lbl) + 8.0;
            let got = r[2] - r[0];
            assert!(
                got + 0.5 >= need,
                "[{lang}] tab {lbl} clipped: width={got:.1} < need={need:.1}"
            );
            tab_rects.push((lbl.to_string(), r));
        }
        for i in 0..tab_rects.len() {
            for j in (i + 1)..tab_rects.len() {
                let a = tab_rects[i].1;
                let b = tab_rects[j].1;
                let overlaps = a[0] < b[2] && a[2] > b[0] && a[1] < b[3] && a[3] > b[1];
                assert!(
                    !overlaps,
                    "[{lang}] header tab overlap: '{}' {:?} vs '{}' {:?}",
                    tab_rects[i].0, a, tab_rects[j].0, b
                );
            }
        }

        // 2. Header & Watch shortcut buttons are wide enough for their bracketed labels
        for (act, key) in [
            (Action::ToggleDiagnostics, "header.diag_short"),
            (Action::ToggleTheme, "header.theme"),
            (Action::TogglePlay, "video.play"),
            (Action::StepFrame(-1), "video.step_back"),
            (Action::StepFrame(1), "video.step_fwd"),
            (Action::ToggleVideoExpand, "video.expand.open_btn"),
            (Action::CopyReviewRef, "video.review.copy_ref"),
            (Action::ApplyReviewJump, "video.review.jump_btn"),
        ] {
            let lbl = state.i18n.t(key);
            let got = find_hit_width(&wc, &act)
                .unwrap_or_else(|| panic!("[{lang}] missing Watch button {key} ({lbl})"));
            let need = wc.width(&mut fs_ctx, lbl) + 8.0;
            assert!(
                got + 0.5 >= need,
                "[{lang}] Watch button {key} ('{lbl}') clipped: width={got:.1} < need={need:.1}"
            );
        }

        // 3. Expanded video view restore button
        state.apply_action(Action::ToggleVideoExpand);
        let (mut ec, mut efs) = render_collect(&state, 1280, 800);
        for (act, key) in [
            (Action::ToggleVideoExpand, "video.expand.exit_btn"),
            (Action::TogglePlay, "video.play"),
            (Action::StepFrame(-1), "video.step_back"),
            (Action::StepFrame(1), "video.step_fwd"),
        ] {
            let lbl = state.i18n.t(key);
            let got = find_hit_width(&ec, &act)
                .unwrap_or_else(|| panic!("[{lang}] missing Expanded button {key}"));
            let need = ec.width(&mut efs, lbl) + 8.0;
            assert!(
                got + 0.5 >= need,
                "[{lang}] Expanded button {key} ('{lbl}') clipped: width={got:.1} < need={need:.1}"
            );
        }
        state.apply_action(Action::ToggleVideoExpand);

        // 4. Video tab (6. 영상 / 6. Video) shortcut buttons
        state.apply_action(Action::SelectTab(WorkbenchTab::Video as usize));
        let (mut vc, mut vfs) = render_collect(&state, 1280, 800);
        for (act, key) in [
            (Action::TogglePlay, "video.play"),
            (Action::StepFrame(-1), "video.step_back"),
            (Action::StepFrame(1), "video.step_fwd"),
            (Action::MarkHere, "video.mark_defect"),
            (Action::ToggleVideoExpand, "video.expand.open_btn"),
            (Action::ApplyReviewJump, "video.review.jump_btn"),
            (Action::CopyReviewRef, "video.review.copy_ref"),
            (Action::Undo, "video.undo"),
            (Action::Redo, "video.redo"),
            (Action::SaveTimeline, "video.save"),
        ] {
            let lbl = state.i18n.t(key);
            let got = find_hit_width(&vc, &act)
                .unwrap_or_else(|| panic!("[{lang}] missing Video button {key} ({lbl})"));
            let need = vc.width(&mut vfs, lbl) + 8.0;
            assert!(
                got + 0.5 >= need,
                "[{lang}] Video button {key} ('{lbl}') clipped: width={got:.1} < need={need:.1}"
            );
        }

        // 5. Diagnostics overlay close button uses bracketed [d] and fits cleanly
        state.show_diagnostics = true;
        let (mut dc, mut dfs) = render_collect(&state, 1280, 800);
        let close_lbl = state.i18n.t("diag.close");
        assert!(close_lbl.contains("[d]"), "[{lang}] diag.close missing [d]: {close_lbl}");
        let got_close = dc
            .hits
            .iter()
            .rev()
            .find(|h| h.action == Action::ToggleDiagnostics)
            .map(|h| h.rect[2] - h.rect[0])
            .unwrap_or_else(|| panic!("[{lang}] missing diag.close button"));
        let need_close = dc.width(&mut dfs, close_lbl) + 8.0;
        assert!(
            got_close + 0.5 >= need_close,
            "[{lang}] diag.close ('{close_lbl}') clipped: width={got_close:.1} < need={need_close:.1}"
        );
        state.show_diagnostics = false;
    }
}
