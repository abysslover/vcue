//! R65 (v0.0.54) regression tests for Characters tab (`2. Characters`) keyboard navigation:
//! 1. `ArrowUp`/`ArrowDown` step `selected_sheet` by `-1`/`+1` (clamped `0..len-1`).
//! 2. `PageUp`/`PageDown` step `selected_sheet` by measured visible row count (fallback 6 before
//!    first paint), clamped `0..len-1`.
//! 3. Auto-scroll keeps the selected character card visibly painted in `paint_sheets` hit targets
//!    at both `1280x720` and narrow `700x460`, while manual `ScrollSheetList` still scrolls freely.
//! 4. Immediately refreshes character reference images (`refresh_selected_sheet_views()`) so each
//!    newly selected character displays its own loaded image right away.
//! 5. Safe no-op on 0-sheet and 1-sheet projects, never hijacks focused text inputs, overlays
//!    (lightbox / file picker / remarks drawer), or other tabs, and preserves all other shortcuts.

use cosmic_text::SwashCache;
use std::env;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use vcue_core::save_v4_workspace_pair;
use vcue_gui::{map_non_text_shortcut_key, render_to_buffer, WorkbenchState, WorkbenchTab};
use vcue_gui_primitives::controls::{Action, Controls, FilePickerKind, Rect, TextInputTarget};
use vcue_model::{
    sha256_file, Chapter, FileRef, FourViews, ProjectHistoryV4, ProjectV4, Sheet,
    SCHEMA_PROJECT_V4,
};
use winit::keyboard::{Key, KeyCode, NamedKey, PhysicalKey};

static NEXT_ID: AtomicU64 = AtomicU64::new(1);

fn temp_ws(tag: &str) -> PathBuf {
    let n = NEXT_ID.fetch_add(1, Ordering::Relaxed);
    let base = env::var_os("TMPDIR")
        .map(PathBuf::from)
        .unwrap_or_else(env::temp_dir);
    let dir = base.join(format!("vcue_r65_{tag}_{}_{n}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).expect("mkdir temp_ws");
    dir
}

fn sheet_color(idx: usize) -> [u8; 3] {
    [
        (20 + idx * 15) as u8,
        (230 - idx * 10) as u8,
        (40 + idx * 12) as u8,
    ]
}

fn write_solid_png(path: &Path, w: u32, h: u32, rgb: [u8; 3]) -> FileRef {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).expect("mkdir sheets");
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
        sha256: sha256_file(path).expect("sha256 png"),
    }
}

fn build_n_sheet_workspace(ws: &Path, count: usize) {
    let mut sheets = Vec::with_capacity(count);
    for i in 0..count {
        let rgb = sheet_color(i);
        let face = write_solid_png(
            &ws.join(format!("sheets/char_{i:02}_face.png")),
            48,
            64,
            rgb,
        );
        let front = write_solid_png(
            &ws.join(format!("sheets/char_{i:02}_front.png")),
            48,
            80,
            [rgb[2], rgb[0], rgb[1]],
        );
        sheets.push(Sheet {
            id: format!("sheet_{i:02}"),
            character_id: format!("chr_{i:02}"),
            age: format!("{}s", 20 + (i % 5) * 10),
            display_name: Some(format!("캐릭터{:02}", i + 1)),
            age_label: Some(format!("{}세", 25 + i)),
            outfit: format!("robe style {:02}", i + 1),
            views: FourViews {
                face: Some(face),
                front: Some(front),
                left: None,
                right: None,
                back: None,
            },
            forbid: vec![format!("prop_{i:02}")],
            locked: i % 3 == 0,
        });
    }

    let proj = ProjectV4 {
        schema: SCHEMA_PROJECT_V4.to_string(),
        chapter: Chapter {
            schema: "vcue.chapter/v4".to_string(),
            id: "ch09_r65".to_string(),
            title: "Characters Keyboard Nav".to_string(),
            fps: 24,
            width: 1280,
            height: 720,
            shot_ids: Vec::new(),
            bgm_regions: Vec::new(),
            bgm_candidates: Vec::new(),
            selected_bgm_candidate_id: None,
            script: Vec::new(),
            bgm_mix: None,
            bgm_dips: Vec::new(),
        },
        sheets,
        sets: Vec::new(),
        objects: Vec::new(),
        lines: Vec::new(),
        shots: Vec::new(),
        takes: Vec::new(),
        repairs: Vec::new(),
    };
    save_v4_workspace_pair(ws, &proj, &ProjectHistoryV4::new()).expect("save r65 workspace");
}

fn render_sheets_and_find_hit(
    state: &WorkbenchState,
    width: usize,
    height: usize,
    sheet_idx: usize,
) -> (Controls, Option<Rect>) {
    let mut controls = Controls::default();
    let mut fs_ctx = crate::common::font_system();
    let mut swash = SwashCache::new();
    let mut buf = vec![0u32; width * height];
    render_to_buffer(state, &mut controls, &mut fs_ctx, &mut swash, &mut buf, width, height);
    let hit_rect = controls
        .hits
        .iter()
        .find(|h| h.action == Action::SelectSheet(sheet_idx))
        .map(|h| h.rect);
    (controls, hit_rect)
}

fn assert_sheet_visible_at(state: &WorkbenchState, width: usize, height: usize, idx: usize, ctx: &str) {
    let (controls, maybe_rect) = render_sheets_and_find_hit(state, width, height, idx);
    let r = maybe_rect.unwrap_or_else(|| {
        let visible: Vec<usize> = controls
            .hits
            .iter()
            .filter_map(|h| match h.action {
                Action::SelectSheet(i) => Some(i),
                _ => None,
            })
            .collect();
        panic!(
            "[{ctx}] SelectSheet({idx}) not visible at {width}x{height}; visible={visible:?}, scroll={}, effective={}, slots={}",
            state.v0.sheet_list_scroll,
            state.v0.sheet_list_effective_scroll.get(),
            state.v0.sheet_list_visible_slots.get(),
        );
    });
    assert!(
        r[0] >= 0.0
            && r[1] >= 52.0
            && r[2] <= width as f32
            && r[3] <= height as f32 - 34.0
            && (r[2] - r[0]) > 100.0
            && (r[3] - r[1]) >= 60.0,
        "[{ctx}] SelectSheet({idx}) rect {r:?} out of bounds at {width}x{height}"
    );
}

fn assert_loaded_image_matches(state: &WorkbenchState, idx: usize) {
    let expected_id = format!("sheet_{idx:02}");
    let expected_rgb = sheet_color(idx);
    assert_eq!(
        state.sheet_view_cache.len(),
        2,
        "only the currently selected sheet's 2 views should be cached for sheet {idx}"
    );
    let face = state
        .sheet_view_cache
        .get(&(expected_id.clone(), 0))
        .unwrap_or_else(|| panic!("expected face image cached for {expected_id}"));
    assert_eq!(
        &face.pixels[0..3],
        &expected_rgb,
        "face pixel RGB must immediately match sheet {idx}"
    );
    let front = state
        .sheet_view_cache
        .get(&(expected_id.clone(), 1))
        .unwrap_or_else(|| panic!("expected front image cached for {expected_id}"));
    assert_eq!(
        &front.pixels[0..3],
        &[expected_rgb[2], expected_rgb[0], expected_rgb[1]],
        "front pixel RGB must immediately match sheet {idx}"
    );
}

fn press_named_key(state: &mut WorkbenchState, key: NamedKey, code: KeyCode) {
    let act = map_non_text_shortcut_key(
        Key::Named(key),
        PhysicalKey::Code(code),
        state.active_tab,
        state.is_video_expanded(),
        state.project.chapter.fps,
        false,
        false,
    );
    if let Some(a) = act {
        state.apply_action(a);
    }
}

#[test]
fn r65_shortcut_mapping_characters_tab_and_other_tabs() {
    // Characters tab maps ArrowUp/ArrowDown/PageUp/PageDown cleanly.
    assert_eq!(
        map_non_text_shortcut_key(
            Key::Named(NamedKey::ArrowUp),
            PhysicalKey::Code(KeyCode::ArrowUp),
            WorkbenchTab::Characters,
            false,
            24,
            false,
            false,
        ),
        Some(Action::StepSheet(-1))
    );
    assert_eq!(
        map_non_text_shortcut_key(
            Key::Named(NamedKey::ArrowDown),
            PhysicalKey::Code(KeyCode::ArrowDown),
            WorkbenchTab::Characters,
            false,
            24,
            false,
            false,
        ),
        Some(Action::StepSheet(1))
    );
    assert_eq!(
        map_non_text_shortcut_key(
            Key::Named(NamedKey::PageUp),
            PhysicalKey::Code(KeyCode::PageUp),
            WorkbenchTab::Characters,
            false,
            24,
            false,
            false,
        ),
        Some(Action::PageSheet(-1))
    );
    assert_eq!(
        map_non_text_shortcut_key(
            Key::Named(NamedKey::PageDown),
            PhysicalKey::Code(KeyCode::PageDown),
            WorkbenchTab::Characters,
            false,
            24,
            false,
            false,
        ),
        Some(Action::PageSheet(1))
    );

    // Modifiers (Ctrl / Alt) or expanded video mode suppress sheet navigation.
    for (ctrl, alt, expanded) in [(true, false, false), (false, true, false), (false, false, true)] {
        for (nk, kc) in [
            (NamedKey::ArrowUp, KeyCode::ArrowUp),
            (NamedKey::ArrowDown, KeyCode::ArrowDown),
            (NamedKey::PageUp, KeyCode::PageUp),
            (NamedKey::PageDown, KeyCode::PageDown),
        ] {
            assert_eq!(
                map_non_text_shortcut_key(
                    Key::Named(nk),
                    PhysicalKey::Code(kc),
                    WorkbenchTab::Characters,
                    expanded,
                    24,
                    ctrl,
                    alt,
                ),
                None,
                "key {nk:?} must be None for ctrl={ctrl} alt={alt} expanded={expanded}"
            );
        }
    }

    // Other tabs must NOT receive sheet navigation actions.
    for tab in [
        WorkbenchTab::Main,
        WorkbenchTab::Chapter,
        WorkbenchTab::Blocking,
        WorkbenchTab::Sound,
        WorkbenchTab::Video,
        WorkbenchTab::Export,
    ] {
        for (nk, kc) in [
            (NamedKey::ArrowUp, KeyCode::ArrowUp),
            (NamedKey::ArrowDown, KeyCode::ArrowDown),
            (NamedKey::PageUp, KeyCode::PageUp),
            (NamedKey::PageDown, KeyCode::PageDown),
        ] {
            assert_eq!(
                map_non_text_shortcut_key(
                    Key::Named(nk),
                    PhysicalKey::Code(kc),
                    tab,
                    false,
                    24,
                    false,
                    false,
                ),
                None,
                "{nk:?} must not trigger sheet navigation on tab {tab:?}"
            );
        }
    }

    // Existing shortcuts remain intact.
    assert_eq!(
        map_non_text_shortcut_key(
            Key::Named(NamedKey::Space),
            PhysicalKey::Code(KeyCode::Space),
            WorkbenchTab::Characters,
            false,
            24,
            false,
            false,
        ),
        Some(Action::TogglePlay)
    );
    assert_eq!(
        map_non_text_shortcut_key(
            Key::Named(NamedKey::ArrowLeft),
            PhysicalKey::Code(KeyCode::ArrowLeft),
            WorkbenchTab::Main,
            false,
            24,
            false,
            false,
        ),
        Some(Action::StepFrame(-1))
    );
    assert_eq!(
        map_non_text_shortcut_key(
            Key::Named(NamedKey::ArrowRight),
            PhysicalKey::Code(KeyCode::ArrowRight),
            WorkbenchTab::Main,
            false,
            24,
            false,
            false,
        ),
        Some(Action::StepFrame(1))
    );
    assert_eq!(
        map_non_text_shortcut_key(
            Key::Named(NamedKey::Escape),
            PhysicalKey::Code(KeyCode::Escape),
            WorkbenchTab::Characters,
            false,
            24,
            false,
            false,
        ),
        Some(Action::CancelActive)
    );
    assert_eq!(
        map_non_text_shortcut_key(
            Key::Character("3"),
            PhysicalKey::Code(KeyCode::Digit3),
            WorkbenchTab::Main,
            false,
            24,
            false,
            false,
        ),
        Some(Action::SelectTab(2))
    );
}

#[test]
fn r65_arrow_and_page_navigation_15_characters_autoscroll_and_refresh() {
    let _env_read = crate::common::env_read_guard();
    let ws = temp_ws("15_chars");
    build_n_sheet_workspace(&ws, 15);

    let mut state = WorkbenchState::load_workspace_with_lang(Some(&ws), Some("ko"));
    state.use_null_audio_backend();
    state.apply_action(Action::SelectTab(WorkbenchTab::Characters as usize));
    assert_eq!(state.active_tab, WorkbenchTab::Characters);
    assert_eq!(state.selected_sheet, 0);
    assert_loaded_image_matches(&state, 0);

    // 1. Before any paint: PageDown uses fallback default (6), then renders visibly at both sizes.
    press_named_key(&mut state, NamedKey::PageDown, KeyCode::PageDown);
    assert_eq!(state.selected_sheet, 6, "unpainted PageDown should step by fallback 6");
    assert_loaded_image_matches(&state, 6);
    assert_sheet_visible_at(&state, 1280, 720, 6, "pre-paint pagedown 1280x720");
    assert_sheet_visible_at(&state, 700, 460, 6, "pre-paint pagedown 700x460");

    // Reset back to sheet 0 and measure 1280x720 viewport.
    state.apply_action(Action::SelectSheet(0));
    assert_sheet_visible_at(&state, 1280, 720, 0, "init 1280x720");
    let slots_1280 = state.v0.sheet_list_visible_slots.get();
    assert!(
        slots_1280 >= 5 && slots_1280 < 15,
        "1280x720 should show a partial page of 15 sheets, got {slots_1280}"
    );

    // 2. Step ArrowDown through all 15 characters (0 -> 14), verifying image refresh & visibility.
    for expected in 1..15 {
        press_named_key(&mut state, NamedKey::ArrowDown, KeyCode::ArrowDown);
        assert_eq!(state.selected_sheet, expected);
        assert_loaded_image_matches(&state, expected);
        assert!(
            state.status_line.contains(&format!("캐릭터{:02}", expected + 1)),
            "status_line should reflect selected character {}, got: {}",
            expected + 1,
            state.status_line
        );
        assert_sheet_visible_at(&state, 1280, 720, expected, "arrow_down 1280x720");
        assert_sheet_visible_at(&state, 700, 460, expected, "arrow_down 700x460");
        // Re-measure 1280x720 so viewport stays consistent for next step.
        assert_sheet_visible_at(&state, 1280, 720, expected, "arrow_down re-1280x720");
    }

    // Boundary clamp at bottom (14).
    press_named_key(&mut state, NamedKey::ArrowDown, KeyCode::ArrowDown);
    assert_eq!(state.selected_sheet, 14);
    assert_loaded_image_matches(&state, 14);
    assert_sheet_visible_at(&state, 1280, 720, 14, "bottom clamp 1280x720");

    // 3. Step ArrowUp back to 0 and test top boundary clamp.
    for expected in (0..14).rev() {
        press_named_key(&mut state, NamedKey::ArrowUp, KeyCode::ArrowUp);
        assert_eq!(state.selected_sheet, expected);
        assert_loaded_image_matches(&state, expected);
        assert_sheet_visible_at(&state, 1280, 720, expected, "arrow_up 1280x720");
    }
    press_named_key(&mut state, NamedKey::ArrowUp, KeyCode::ArrowUp);
    assert_eq!(state.selected_sheet, 0);
    assert_loaded_image_matches(&state, 0);
    assert_sheet_visible_at(&state, 1280, 720, 0, "top clamp 1280x720");

    // 4. PageDown / PageUp at 1280x720 using actual measured visible row count.
    press_named_key(&mut state, NamedKey::PageDown, KeyCode::PageDown);
    assert_eq!(state.selected_sheet, slots_1280);
    assert_loaded_image_matches(&state, slots_1280);
    assert_sheet_visible_at(&state, 1280, 720, slots_1280, "pagedown1 1280x720");

    press_named_key(&mut state, NamedKey::PageDown, KeyCode::PageDown);
    let after_pd2 = (slots_1280 * 2).min(14);
    assert_eq!(state.selected_sheet, after_pd2);
    assert_loaded_image_matches(&state, after_pd2);
    assert_sheet_visible_at(&state, 1280, 720, after_pd2, "pagedown2 1280x720");

    // Extra PageDown clamps cleanly at 14.
    press_named_key(&mut state, NamedKey::PageDown, KeyCode::PageDown);
    assert_eq!(state.selected_sheet, 14);
    assert_sheet_visible_at(&state, 1280, 720, 14, "pagedown clamp 1280x720");

    // PageUp steps back by measured slots_1280 until 0.
    press_named_key(&mut state, NamedKey::PageUp, KeyCode::PageUp);
    let after_pu1 = 14usize.saturating_sub(slots_1280);
    assert_eq!(state.selected_sheet, after_pu1);
    assert_loaded_image_matches(&state, after_pu1);
    assert_sheet_visible_at(&state, 1280, 720, after_pu1, "pageup1 1280x720");

    press_named_key(&mut state, NamedKey::PageUp, KeyCode::PageUp);
    let after_pu2 = after_pu1.saturating_sub(slots_1280);
    assert_eq!(state.selected_sheet, after_pu2);
    assert_loaded_image_matches(&state, after_pu2);
    assert_sheet_visible_at(&state, 1280, 720, after_pu2, "pageup2 1280x720");

    press_named_key(&mut state, NamedKey::PageUp, KeyCode::PageUp);
    assert_eq!(state.selected_sheet, 0);
    assert_sheet_visible_at(&state, 1280, 720, 0, "pageup clamp 1280x720");

    // 5. PageDown / PageUp at narrow 700x460 uses its smaller measured visible row count.
    assert_sheet_visible_at(&state, 700, 460, 0, "init 700x460");
    let slots_700 = state.v0.sheet_list_visible_slots.get();
    assert!(
        slots_700 >= 2 && slots_700 < slots_1280,
        "700x460 should measure fewer visible rows ({slots_700}) than 1280x720 ({slots_1280})"
    );
    press_named_key(&mut state, NamedKey::PageDown, KeyCode::PageDown);
    assert_eq!(state.selected_sheet, slots_700);
    assert_loaded_image_matches(&state, slots_700);
    assert_sheet_visible_at(&state, 700, 460, slots_700, "pagedown1 700x460");

    press_named_key(&mut state, NamedKey::PageDown, KeyCode::PageDown);
    assert_eq!(state.selected_sheet, slots_700 * 2);
    assert_loaded_image_matches(&state, slots_700 * 2);
    assert_sheet_visible_at(&state, 700, 460, slots_700 * 2, "pagedown2 700x460");

    // Manual ScrollSheetList after keyboard nav scrolls freely without snapping back.
    let before_manual = state.v0.sheet_list_effective_scroll.get();
    state.apply_action(Action::ScrollSheetList(3));
    let expected_manual = (before_manual + 3).min(state.v0.sheet_list_max_scroll.get());
    assert_eq!(state.v0.sheet_list_scroll, expected_manual);
    let (controls, _) = render_sheets_and_find_hit(&state, 700, 460, expected_manual);
    assert_eq!(state.v0.sheet_list_effective_scroll.get(), expected_manual);
    assert!(
        controls
            .hits
            .iter()
            .any(|h| h.action == Action::SelectSheet(expected_manual)),
        "manual scroll must stay at {expected_manual} without snapping back"
    );

    let _ = fs::remove_dir_all(&ws);
}

#[test]
fn r65_empty_and_single_sheet_projects_are_safe_no_ops() {
    let _env_read = crate::common::env_read_guard();
    // 0-sheet project
    let ws0 = temp_ws("zero_sheets");
    build_n_sheet_workspace(&ws0, 0);
    let mut s0 = WorkbenchState::load_workspace_with_lang(Some(&ws0), Some("ko"));
    s0.use_null_audio_backend();
    s0.apply_action(Action::SelectTab(WorkbenchTab::Characters as usize));
    for (nk, kc) in [
        (NamedKey::ArrowDown, KeyCode::ArrowDown),
        (NamedKey::ArrowUp, KeyCode::ArrowUp),
        (NamedKey::PageDown, KeyCode::PageDown),
        (NamedKey::PageUp, KeyCode::PageUp),
    ] {
        press_named_key(&mut s0, nk, kc);
        assert_eq!(s0.selected_sheet, 0);
        assert_eq!(s0.v0.sheet_list_scroll, 0);
    }
    for (w, h) in [(1280usize, 720usize), (700usize, 460usize)] {
        let (_, hit) = render_sheets_and_find_hit(&s0, w, h, 0);
        assert!(hit.is_none());
    }
    let _ = fs::remove_dir_all(&ws0);

    // 1-sheet project
    let ws1 = temp_ws("one_sheet");
    build_n_sheet_workspace(&ws1, 1);
    let mut s1 = WorkbenchState::load_workspace_with_lang(Some(&ws1), Some("ko"));
    s1.use_null_audio_backend();
    s1.apply_action(Action::SelectTab(WorkbenchTab::Characters as usize));
    assert_loaded_image_matches(&s1, 0);
    for (nk, kc) in [
        (NamedKey::ArrowDown, KeyCode::ArrowDown),
        (NamedKey::PageDown, KeyCode::PageDown),
        (NamedKey::ArrowUp, KeyCode::ArrowUp),
        (NamedKey::PageUp, KeyCode::PageUp),
    ] {
        press_named_key(&mut s1, nk, kc);
        assert_eq!(s1.selected_sheet, 0);
        assert_eq!(s1.v0.sheet_list_scroll, 0);
        assert_loaded_image_matches(&s1, 0);
    }
    assert_sheet_visible_at(&s1, 1280, 720, 0, "1-sheet 1280x720");
    assert_sheet_visible_at(&s1, 700, 460, 0, "1-sheet 700x460");
    let _ = fs::remove_dir_all(&ws1);
}

#[test]
fn r65_no_hijack_when_text_focused_overlay_open_or_other_tab() {
    let _env_read = crate::common::env_read_guard();
    let ws = temp_ws("guards");
    build_n_sheet_workspace(&ws, 15);

    let mut state = WorkbenchState::load_workspace_with_lang(Some(&ws), Some("ko"));
    state.use_null_audio_backend();
    state.apply_action(Action::SelectTab(WorkbenchTab::Characters as usize));
    state.apply_action(Action::SelectSheet(3));
    assert_eq!(state.selected_sheet, 3);

    // 1. Focused text inputs (CharacterName & RemarkInput) must NEVER be hijacked.
    for target in [TextInputTarget::CharacterName, TextInputTarget::RemarkInput] {
        state.apply_action(Action::FocusTextInput(target));
        assert!(state.is_text_input_active());
        state.apply_action(Action::StepSheet(1));
        state.apply_action(Action::StepSheet(-1));
        state.apply_action(Action::PageSheet(1));
        state.apply_action(Action::PageSheet(-1));
        assert_eq!(
            state.selected_sheet, 3,
            "sheet navigation must not hijack focused {target:?}"
        );
        state.apply_action(Action::BlurTextInput);
    }

    // 2. Open sheet lightbox must stay untouched by sheet navigation until closed.
    state.apply_action(Action::OpenSheetLightbox(3, 0));
    assert_eq!(state.v0.sheet_lightbox, Some((3, 0)));
    press_named_key(&mut state, NamedKey::ArrowDown, KeyCode::ArrowDown);
    press_named_key(&mut state, NamedKey::PageDown, KeyCode::PageDown);
    assert_eq!(state.selected_sheet, 3);
    assert_eq!(state.v0.sheet_lightbox, Some((3, 0)));
    state.apply_action(Action::CancelActive);
    assert_eq!(state.v0.sheet_lightbox, None);

    // 3. Open File Picker or Remarks drawer must suppress sheet navigation.
    state.apply_action(Action::OpenFilePicker(FilePickerKind::Script));
    assert!(state.file_picker.is_some());
    press_named_key(&mut state, NamedKey::ArrowDown, KeyCode::ArrowDown);
    assert_eq!(state.selected_sheet, 3);
    state.apply_action(Action::CloseFilePicker);

    state.apply_action(Action::ToggleRemarksDrawer);
    assert!(state.remarks.show_drawer);
    press_named_key(&mut state, NamedKey::PageDown, KeyCode::PageDown);
    assert_eq!(state.selected_sheet, 3);
    state.apply_action(Action::ToggleRemarksDrawer);

    // 4. After overlays close, ArrowDown works immediately again.
    press_named_key(&mut state, NamedKey::ArrowDown, KeyCode::ArrowDown);
    assert_eq!(state.selected_sheet, 4);
    assert_loaded_image_matches(&state, 4);

    // 5. On other tabs (e.g. Watch / Plan / Video), sheet navigation is completely inactive.
    for tab in [WorkbenchTab::Main, WorkbenchTab::Chapter, WorkbenchTab::Video] {
        state.apply_action(Action::SelectTab(tab as usize));
        press_named_key(&mut state, NamedKey::ArrowDown, KeyCode::ArrowDown);
        press_named_key(&mut state, NamedKey::PageDown, KeyCode::PageDown);
        state.apply_action(Action::StepSheet(1));
        state.apply_action(Action::PageSheet(1));
        assert_eq!(
            state.selected_sheet, 4,
            "sheet navigation must be a no-op on tab {tab:?}"
        );
    }

    let _ = fs::remove_dir_all(&ws);
}
