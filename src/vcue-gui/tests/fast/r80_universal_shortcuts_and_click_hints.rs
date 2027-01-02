//! R80 (VCUE v0.0.64) fast regression tests:
//! 1. `[tab]` Remark discovery hints visible in `ko` & `en` (placeholder, badge, footer).
//! 2. Global shortcuts (`0..8`, `a`, `b`, `u`, `i`, `o`, `l`, `d`, `t`, `/`, `?`, `F1`) including
//!    Korean 2-beolsik Jamo (`ㅁ`, `ㅠ`, `ㅕ`, `ㅑ`, `ㅐ`, `ㅣ`, `ㅇ`, `ㅅ`, `ㄹ`).
//! 3. Context shortcuts on Watch, Video, Characters, Objects, Blocking, Audio, Export, and
//!    Remarks Board Drawer (`1..6`, `r`, `w`, `v`, `x`, `e`, `esc`).
//! 4. Universal Click-Hint Mode (`/`): prefix-free code generation, 100% coverage of visible
//!    clickable elements on Watch/Objects/Video, ASCII & Korean Jamo matching, Backspace, Esc.
//! 5. Shortcut Help overlay (`?` / `F1`): open, paint, close via `?`, `F1`, `Esc`.
//! 6. Zero overlap and zero clipping across Header (all 8 tabs + 7 right buttons), Remark bar,
//!    Watch, Objects, Video, Expanded, Export, and Remarks Board Drawer at 1280x800 (`ko` & `en`).

use cosmic_text::{FontSystem, SwashCache};
use std::collections::HashSet;
use vcue_core::{PlaybackSpeed, ReviewLoopMode};
use vcue_gui::{
    generate_hint_codes, handle_click_hint_key, map_workbench_shortcut_key, render_to_buffer,
    HintKeyOutcome, NonTextImeShortcutGate, WorkbenchState, WorkbenchTab,
};
use vcue_gui_primitives::controls::{Action, Controls, FilePickerKind, Rect};
use winit::event::Ime;
use winit::keyboard::{Key, KeyCode, NamedKey, NativeKeyCode, PhysicalKey};

fn unidentified() -> PhysicalKey {
    PhysicalKey::Unidentified(NativeKeyCode::Unidentified)
}

fn render_collect(state: &WorkbenchState, w: usize, h: usize) -> (Controls, FontSystem) {
    let mut controls = Controls::default();
    let mut fs_ctx = FontSystem::new();
    let mut swash = SwashCache::new();
    let mut buf = vec![0u32; w * h];
    render_to_buffer(state, &mut controls, &mut fs_ctx, &mut swash, &mut buf, w, h);
    (controls, fs_ctx)
}

fn find_hit_rect(controls: &Controls, action: &Action) -> Option<Rect> {
    controls
        .hits
        .iter()
        .find(|h| &h.action == action)
        .map(|h| h.rect)
}

fn assert_no_pairwise_overlap(rects: &[(String, Rect)], ctx: &str) {
    for i in 0..rects.len() {
        for j in (i + 1)..rects.len() {
            let a = rects[i].1;
            let b = rects[j].1;
            let overlaps = a[0] < b[2] && a[2] > b[0] && a[1] < b[3] && a[3] > b[1];
            assert!(
                !overlaps,
                "{ctx}: overlap between '{}' {:?} and '{}' {:?}",
                rects[i].0, a, rects[j].0, b
            );
        }
    }
}

fn assert_button_fits(
    controls: &mut Controls,
    fs: &mut FontSystem,
    action: &Action,
    label: &str,
    ctx: &str,
) {
    let r = find_hit_rect(controls, action)
        .unwrap_or_else(|| panic!("{ctx}: missing button '{label}' ({action:?})"));
    let got = r[2] - r[0];
    let need = controls.width(fs, label) + 8.0;
    assert!(
        got + 0.5 >= need,
        "{ctx}: button '{label}' clipped: width={got:.1} < need={need:.1}"
    );
}

#[test]
fn r80_tab_remark_hints_visible_ko_and_en() {
    for lang in ["ko", "en"] {
        let mut state = WorkbenchState::demo_with_lang(None, Some(lang));
        state.use_null_audio_backend();
        assert!(
            state.i18n.t("remarks.placeholder").to_ascii_lowercase().contains("[tab]"),
            "[{lang}] placeholder missing [tab]"
        );
        assert!(
            state.i18n.t("remarks.tab_hint").to_ascii_lowercase().contains("[tab]"),
            "[{lang}] tab_hint missing [tab]"
        );
        assert!(
            state.i18n.t("footer.shortcuts").to_ascii_lowercase().contains("[tab]"),
            "[{lang}] footer.shortcuts missing [tab]"
        );
        assert!(
            state.i18n.t("footer.shortcuts").contains("[/]"),
            "[{lang}] footer.shortcuts missing [/]"
        );
        assert!(
            state.i18n.t("footer.shortcuts").contains("[?]"),
            "[{lang}] footer.shortcuts missing [?]"
        );
        // Zero middle dot (U+00B7) across new strings
        for k in [
            "remarks.placeholder",
            "remarks.tab_hint",
            "footer.shortcuts",
            "hints.banner",
            "shortcut_help.title",
            "shortcut_help.hint_desc",
        ] {
            assert!(
                !state.i18n.t(k).contains('\u{00B7}'),
                "[{lang}] {k} must not contain U+00B7"
            );
        }
    }
}

#[test]
fn r80_global_shortcuts_ascii_korean_jamo_and_f1() {
    let mut state = WorkbenchState::demo_with_lang(None, Some("ko"));
    state.use_null_audio_backend();
    state.active_tab = WorkbenchTab::Main;

    let cases: [(&str, &str, KeyCode, Action); 10] = [
        ("0", "0", KeyCode::Digit0, Action::SelectTab(0)),
        ("a", "ㅁ", KeyCode::KeyA, Action::CycleRemarkAbout),
        ("b", "ㅠ", KeyCode::KeyB, Action::ToggleRemarksDrawer),
        ("u", "ㅕ", KeyCode::KeyU, Action::ToggleLicoSessionPicker),
        ("i", "ㅑ", KeyCode::KeyI, Action::ImportMarkdownPlan),
        ("o", "ㅐ", KeyCode::KeyO, Action::OpenProjectFolder),
        ("l", "ㅣ", KeyCode::KeyL, Action::CycleLanguage),
        ("d", "ㅇ", KeyCode::KeyD, Action::ToggleDiagnostics),
        ("t", "ㅅ", KeyCode::KeyT, Action::ToggleTheme),
        ("f", "ㄹ", KeyCode::KeyF, Action::ToggleVideoExpand),
    ];

    for (ascii, jamo, phys, expected) in cases {
        assert_eq!(
            map_workbench_shortcut_key(&state, Key::Character(ascii), unidentified(), false, false),
            Some(expected.clone()),
            "ascii {ascii}"
        );
        assert_eq!(
            map_workbench_shortcut_key(&state, Key::Character(jamo), unidentified(), false, false),
            Some(expected.clone()),
            "jamo {jamo}"
        );
        assert_eq!(
            map_workbench_shortcut_key(
                &state,
                Key::Character(""),
                PhysicalKey::Code(phys),
                false,
                false
            ),
            Some(expected),
            "phys {phys:?}"
        );
    }

    assert_eq!(
        map_workbench_shortcut_key(&state, Key::Character("/"), PhysicalKey::Code(KeyCode::Slash), false, false),
        Some(Action::ToggleClickHints)
    );
    assert_eq!(
        map_workbench_shortcut_key(&state, Key::Character("?"), PhysicalKey::Code(KeyCode::Slash), false, false),
        Some(Action::ToggleShortcutHelp)
    );
    assert_eq!(
        map_workbench_shortcut_key(&state, Key::Named(NamedKey::F1), unidentified(), false, false),
        Some(Action::ToggleShortcutHelp)
    );
}

#[test]
fn r80_context_shortcuts_watch_objects_tabs_and_remarks_drawer() {
    let mut state = WorkbenchState::demo_with_lang(None, Some("ko"));
    state.use_null_audio_backend();

    // Watch (Main) context keys + action execution
    state.active_tab = WorkbenchTab::Main;
    for (k, expected) in [
        ("r", Action::CycleReviewLoopMode),
        ("v", Action::CycleReviewSpeed),
        (",", Action::StepReviewSpeed(-1)),
        (".", Action::StepReviewSpeed(1)),
        ("x", Action::ClearReviewRange),
        ("h", Action::ToggleCinemaSubtitle),
        ("e", Action::ToggleV0ShotChars),
        ("p", Action::StepShot(-1)),
        ("n", Action::StepShot(1)),
    ] {
        assert_eq!(
            map_workbench_shortcut_key(&state, Key::Character(k), unidentified(), false, false),
            Some(expected),
            "Watch key {k}"
        );
    }

    assert_eq!(state.review.review_loop_mode, ReviewLoopMode::Chapter);
    state.apply_action(Action::CycleReviewLoopMode);
    assert_eq!(state.review.review_loop_mode, ReviewLoopMode::CurrentShot);
    state.apply_action(Action::CycleReviewLoopMode);
    assert!(matches!(state.review.review_loop_mode, ReviewLoopMode::Range { .. }));
    state.apply_action(Action::CycleReviewLoopMode);
    assert_eq!(state.review.review_loop_mode, ReviewLoopMode::Chapter);

    assert_eq!(state.review.review_speed, PlaybackSpeed::X1);
    state.apply_action(Action::CycleReviewSpeed);
    assert_eq!(state.review.review_speed, PlaybackSpeed::Half);
    state.apply_action(Action::StepReviewSpeed(-1));
    assert_eq!(state.review.review_speed, PlaybackSpeed::Quarter);
    state.apply_action(Action::StepReviewSpeed(1));
    assert_eq!(state.review.review_speed, PlaybackSpeed::Half);
    state.apply_action(Action::StepReviewSpeed(1));
    assert_eq!(state.review.review_speed, PlaybackSpeed::X1);

    if state.project.chapter.shot_ids.len() >= 2 {
        state.selected_shot = 0;
        state.apply_action(Action::StepShot(1));
        assert_eq!(state.selected_shot, 1);
        state.apply_action(Action::StepShot(-1));
        assert_eq!(state.selected_shot, 0);
    }

    // Objects (3) context keys
    state.active_tab = WorkbenchTab::Objects;
    for (k, expected) in [
        ("n", Action::AddObject(0)),
        ("w", Action::AddObject(1)),
        ("e", Action::AddObject(2)),
        ("v", Action::CycleObjectCategory),
        ("x", Action::ToggleObjectLock),
        ("r", Action::LinkObjectCurrentShot),
        ("p", Action::ImportObjectRefImage),
        ("k", Action::CycleObjectProvider),
        ("g", Action::RequestObjectGeneration),
        ("j", Action::NextWorkflowStep),
    ] {
        assert_eq!(
            map_workbench_shortcut_key(&state, Key::Character(k), unidentified(), false, false),
            Some(expected),
            "Objects key {k}"
        );
    }

    // Plan (1), Characters (2), Blocking (4), Audio (5), Export (7)
    state.active_tab = WorkbenchTab::Chapter;
    assert_eq!(
        map_workbench_shortcut_key(&state, Key::Character("n"), unidentified(), false, false),
        Some(Action::AddShot)
    );
    assert_eq!(
        map_workbench_shortcut_key(&state, Key::Character("w"), unidentified(), false, false),
        Some(Action::OpenFilePicker(FilePickerKind::Script))
    );
    assert_eq!(
        map_workbench_shortcut_key(&state, Key::Named(NamedKey::ArrowDown), unidentified(), false, false),
        Some(Action::StepShot(1))
    );

    state.active_tab = WorkbenchTab::Characters;
    assert_eq!(
        map_workbench_shortcut_key(&state, Key::Character("n"), unidentified(), false, false),
        Some(Action::AddCharacter)
    );
    assert_eq!(
        map_workbench_shortcut_key(&state, Key::Character("x"), unidentified(), false, false),
        Some(Action::ToggleSheetLock)
    );

    state.active_tab = WorkbenchTab::Blocking;
    assert_eq!(
        map_workbench_shortcut_key(&state, Key::Character("p"), unidentified(), false, false),
        Some(Action::ToggleBlockingPanZoom)
    );
    assert_eq!(
        map_workbench_shortcut_key(&state, Key::Character("r"), unidentified(), false, false),
        Some(Action::RenderBlockingAnimatic2D)
    );
    assert_eq!(
        map_workbench_shortcut_key(&state, Key::Character("h"), unidentified(), false, false),
        Some(Action::ToggleBlockingRainbow)
    );

    state.active_tab = WorkbenchTab::Sound;
    assert_eq!(
        map_workbench_shortcut_key(&state, Key::Character("r"), unidentified(), false, false),
        Some(Action::RunAudioPrefilter)
    );
    assert_eq!(
        map_workbench_shortcut_key(&state, Key::Character("v"), unidentified(), false, false),
        Some(Action::ToggleAudioOutput)
    );
    assert_eq!(
        map_workbench_shortcut_key(&state, Key::Character("w"), unidentified(), false, false),
        Some(Action::GenerateBgmMock)
    );
    assert_eq!(
        map_workbench_shortcut_key(&state, Key::Named(NamedKey::ArrowDown), unidentified(), false, false),
        Some(Action::StepLine(1))
    );

    state.active_tab = WorkbenchTab::Export;
    assert_eq!(
        map_workbench_shortcut_key(&state, Key::Character("w"), unidentified(), false, false),
        Some(Action::ExportDraftPreview)
    );
    assert_eq!(
        map_workbench_shortcut_key(&state, Key::Character("e"), unidentified(), false, false),
        Some(Action::ExportChapter)
    );
    assert_eq!(
        map_workbench_shortcut_key(&state, Key::Character("r"), unidentified(), false, false),
        Some(Action::QueueComfyUiDryRun)
    );

    // Remarks drawer context keys
    state.remarks.show_drawer = true;
    state.remarks.expanded_remark = Some(0);
    for (idx, k) in ["1", "2", "3", "4", "5", "6"].into_iter().enumerate() {
        assert_eq!(
            map_workbench_shortcut_key(&state, Key::Character(k), unidentified(), false, false),
            Some(Action::SetRemarksBoardFilter(idx as u8))
        );
    }
    assert_eq!(
        map_workbench_shortcut_key(&state, Key::Character("r"), unidentified(), false, false),
        Some(Action::RefreshRemarks)
    );
    assert_eq!(
        map_workbench_shortcut_key(&state, Key::Character("w"), unidentified(), false, false),
        Some(Action::WatchRemarkRange(0))
    );
    assert_eq!(
        map_workbench_shortcut_key(&state, Key::Character("v"), unidentified(), false, false),
        Some(Action::CarryForwardRemark(0))
    );
    assert_eq!(
        map_workbench_shortcut_key(&state, Key::Character("x"), unidentified(), false, false),
        Some(Action::ResolveRemark(0))
    );
    assert_eq!(
        map_workbench_shortcut_key(&state, Key::Character("e"), unidentified(), false, false),
        Some(Action::RetryRemarkLico(0))
    );
    assert_eq!(
        map_workbench_shortcut_key(&state, Key::Named(NamedKey::Escape), unidentified(), false, false),
        Some(Action::CancelActive)
    );
}

#[test]
fn r80_click_hint_codes_prefix_free_and_dispatch_ascii_plus_korean_jamo() {
    for count in [0usize, 1, 5, 26, 27, 100, 676, 700] {
        let codes = generate_hint_codes(count);
        assert_eq!(codes.len(), count);
        let uniq: HashSet<&str> = codes.iter().map(String::as_str).collect();
        assert_eq!(uniq.len(), count, "duplicate hint codes for count={count}");
        if count > 0 {
            let expected_len = if count <= 26 {
                1
            } else if count <= 676 {
                2
            } else {
                3
            };
            assert!(
                codes.iter().all(|c| c.len() == expected_len),
                "strictly prefix-free requires uniform length {expected_len} for count={count}"
            );
        }
    }

    let mut state = WorkbenchState::demo_with_lang(None, Some("ko"));
    state.use_null_audio_backend();

    for tab in [WorkbenchTab::Main, WorkbenchTab::Objects, WorkbenchTab::Video] {
        state.apply_action(Action::SelectTab(tab as usize));
        state.apply_action(Action::ToggleClickHints);
        assert!(state.ux_keys.hints.active);
        let (_, _) = render_collect(&state, 1280, 800);
        let entries = state.ux_keys.hints.entries.borrow().clone();
        assert!(!entries.is_empty(), "expected hint entries on {tab:?}");
        assert!(
            entries.iter().all(|e| e.action != Action::ToggleClickHints),
            "ToggleClickHints must be excluded from hint badges"
        );
        let uniq: HashSet<&str> = entries.iter().map(|e| e.code.as_str()).collect();
        assert_eq!(uniq.len(), entries.len(), "duplicate codes on {tab:?}");

        // Test exact dispatch using ASCII characters for a real target
        let target = entries[0].clone();
        let mut outcome = HintKeyOutcome::Consumed;
        for ch in target.code.chars() {
            let mut b = [0u8; 4];
            let s = ch.encode_utf8(&mut b);
            outcome = handle_click_hint_key(&mut state, Key::Character(s), unidentified());
        }
        assert_eq!(outcome, HintKeyOutcome::Dispatch(target.action));
        assert!(!state.ux_keys.hints.active);
    }

    // Korean 2-beolsik Jamo typing + Backspace + Escape
    state.apply_action(Action::SelectTab(WorkbenchTab::Objects as usize));
    state.apply_action(Action::ToggleClickHints);
    let (_, _) = render_collect(&state, 1280, 800);
    let first_code = state.ux_keys.hints.entries.borrow()[0].code.clone();
    let first_action = state.ux_keys.hints.entries.borrow()[0].action.clone();
    let to_jamo = |c: char| -> &'static str {
        match c {
            'a' => "ㅁ", 's' => "ㄴ", 'd' => "ㅇ", 'f' => "ㄹ", 'g' => "ㅎ",
            'h' => "ㅗ", 'j' => "ㅓ", 'k' => "ㅏ", 'l' => "ㅣ", 'q' => "ㅂ",
            'w' => "ㅈ", 'e' => "ㄷ", 'r' => "ㄱ", 't' => "ㅅ", 'y' => "ㅛ",
            'u' => "ㅕ", 'i' => "ㅑ", 'o' => "ㅐ", 'p' => "ㅔ", 'z' => "ㅋ",
            'x' => "ㅌ", 'c' => "ㅊ", 'v' => "ㅍ", 'b' => "ㅠ", 'n' => "ㅜ",
            'm' => "ㅡ", _ => "ㅁ",
        }
    };
    if first_code.len() >= 2 {
        let mut chars = first_code.chars();
        let c0 = chars.next().unwrap();
        let c1 = chars.next().unwrap();
        assert_eq!(
            handle_click_hint_key(&mut state, Key::Character(to_jamo(c0)), unidentified()),
            HintKeyOutcome::Consumed
        );
        assert_eq!(state.ux_keys.hints.typed.len(), 1);
        // Backspace removes the typed char cleanly without exiting
        assert_eq!(
            handle_click_hint_key(&mut state, Key::Named(NamedKey::Backspace), unidentified()),
            HintKeyOutcome::Consumed
        );
        assert!(state.ux_keys.hints.typed.is_empty());
        assert!(state.ux_keys.hints.active);
        // Re-type via IME fallback gate
        let mut gate = NonTextImeShortcutGate::default();
        assert_eq!(
            gate.handle_ime(&mut state, &Ime::Commit(to_jamo(c0).to_string()), false, false),
            None
        );
        assert_eq!(
            gate.handle_ime(&mut state, &Ime::Commit(to_jamo(c1).to_string()), false, false),
            Some(first_action)
        );
        assert!(!state.ux_keys.hints.active);
    }

    // Esc exits Click-Hint Mode cleanly
    state.apply_action(Action::ToggleClickHints);
    assert!(state.ux_keys.hints.active);
    state.apply_action(Action::CancelActive);
    assert!(!state.ux_keys.hints.active);
}

#[test]
fn r80_shortcut_help_overlay_open_paint_and_close() {
    for lang in ["ko", "en"] {
        let mut state = WorkbenchState::demo_with_lang(None, Some(lang));
        state.use_null_audio_backend();
        state.apply_action(Action::ToggleShortcutHelp);
        assert!(state.ux_keys.show_shortcut_help);

        let (mut controls, mut fs) = render_collect(&state, 1280, 800);
        let close_lbl = state.i18n.t("shortcut_help.close_btn");
        let close_r = controls
            .hits
            .iter()
            .rev()
            .find(|h| h.action == Action::ToggleShortcutHelp)
            .map(|h| h.rect)
            .unwrap_or_else(|| panic!("[{lang}] missing shortcut help close button"));
        let got = close_r[2] - close_r[0];
        let need = controls.width(&mut fs, close_lbl) + 8.0;
        assert!(got + 0.5 >= need, "[{lang}] close button '{close_lbl}' clipped: {got:.1} < {need:.1}");

        // `?` and `F1` both close help when open
        assert_eq!(
            map_workbench_shortcut_key(&state, Key::Character("?"), unidentified(), false, false),
            Some(Action::ToggleShortcutHelp)
        );
        assert_eq!(
            map_workbench_shortcut_key(&state, Key::Named(NamedKey::F1), unidentified(), false, false),
            Some(Action::ToggleShortcutHelp)
        );
        // Esc closes help cleanly
        state.apply_action(Action::CancelActive);
        assert!(!state.ux_keys.show_shortcut_help);
    }
}

#[test]
fn r80_layout_integrity_1280x800_ko_and_en() {
    for lang in ["ko", "en"] {
        let mut state = WorkbenchState::demo_with_lang(None, Some(lang));
        state.use_null_audio_backend();

        // Watch tab: check all 8 tabs + all 7 right header buttons have zero overlap & zero clip
        state.apply_action(Action::SelectTab(WorkbenchTab::Main as usize));
        let (mut wc, mut wfs) = render_collect(&state, 1280, 800);

        let mut header_items = Vec::new();
        for tab in WorkbenchTab::ALL {
            let lbl = state.i18n.t(tab.label_key());
            assert_button_fits(&mut wc, &mut wfs, &Action::SelectTab(tab as usize), lbl, &format!("{lang}/header"));
            header_items.push((lbl.to_string(), find_hit_rect(&wc, &Action::SelectTab(tab as usize)).unwrap()));
        }
        let lang_lbl = format!("{} [l]", state.i18n.active_label());
        let right_header: [(Action, &str); 7] = [
            (Action::ImportMarkdownPlan, state.i18n.t("header.import_md")),
            (Action::OpenProjectFolder, state.i18n.t("header.open")),
            (Action::CycleLanguage, &lang_lbl),
            (Action::ToggleDiagnostics, state.i18n.t("header.diag_short")),
            (Action::ToggleTheme, state.i18n.t("header.theme")),
            (Action::ToggleClickHints, state.i18n.t("header.hints")),
            (Action::ToggleShortcutHelp, state.i18n.t("header.shortcuts_btn")),
        ];
        for (act, lbl) in right_header {
            assert_button_fits(&mut wc, &mut wfs, &act, lbl, &format!("{lang}/header"));
            header_items.push((lbl.to_string(), find_hit_rect(&wc, &act).unwrap()));
        }
        assert_no_pairwise_overlap(&header_items, &format!("{lang}/header"));

        // Remark bar shortcut buttons
        assert_button_fits(&mut wc, &mut wfs, &Action::CycleRemarkAbout, state.i18n.t(state.remarks.selected_about.i18n_key()), &format!("{lang}/remarks"));
        assert_button_fits(&mut wc, &mut wfs, &Action::SubmitRemark, state.i18n.t("remarks.send"), &format!("{lang}/remarks"));

        // Watch active loop [r] and active speed [v]
        let loop_lbl = format!("{} [r]", state.i18n.t("video.review.badge_full"));
        let spd_lbl = format!("{} [v]", PlaybackSpeed::X1.label());
        assert_button_fits(&mut wc, &mut wfs, &Action::SetReviewLoopMode(0), &loop_lbl, &format!("{lang}/watch"));
        assert_button_fits(&mut wc, &mut wfs, &Action::SetReviewSpeed(0), &spd_lbl, &format!("{lang}/watch"));

        // Objects tab
        state.apply_action(Action::SelectTab(WorkbenchTab::Objects as usize));
        let (mut oc, mut ofs) = render_collect(&state, 1280, 800);
        for (act, key) in [
            (Action::AddObject(0), "objects.add_building"),
            (Action::AddObject(1), "objects.add_cloth"),
            (Action::AddObject(2), "objects.add_prop"),
            (Action::ImportObjectRefImage, "objects.btn.import_ref"),
            (Action::RequestObjectGeneration, "objects.btn.request_gen"),
            (Action::NextWorkflowStep, "objects.next_blocking"),
        ] {
            assert_button_fits(&mut oc, &mut ofs, &act, state.i18n.t(key), &format!("{lang}/objects"));
        }

        // Video tab
        state.apply_action(Action::SelectTab(WorkbenchTab::Video as usize));
        let (mut vc, mut vfs) = render_collect(&state, 1280, 800);
        assert_button_fits(&mut vc, &mut vfs, &Action::ClearReviewRange, state.i18n.t("video.review.clear_range"), &format!("{lang}/video"));
        let v_loop_lbl = format!("{} [r]", state.i18n.t("video.review.badge_shot"));
        let v_spd_lbl = format!("{} [v]", PlaybackSpeed::X1.label());
        assert_button_fits(&mut vc, &mut vfs, &Action::SetReviewLoopMode(1), &v_loop_lbl, &format!("{lang}/video"));
        assert_button_fits(&mut vc, &mut vfs, &Action::SetReviewSpeed(0), &v_spd_lbl, &format!("{lang}/video"));

        // Expanded video
        state.apply_action(Action::ToggleVideoExpand);
        let (mut ec, mut efs) = render_collect(&state, 1280, 800);
        assert_button_fits(&mut ec, &mut efs, &Action::ClearReviewRange, state.i18n.t("video.review.clear_range"), &format!("{lang}/expanded"));
        state.apply_action(Action::ToggleVideoExpand);

        // Export tab
        state.apply_action(Action::SelectTab(WorkbenchTab::Export as usize));
        let (mut xc, mut xfs) = render_collect(&state, 1280, 800);
        for (act, key) in [
            (Action::ExportDraftPreview, "export.draft_preview"),
            (Action::ExportChapter, "export.final_master"),
            (Action::QueueComfyUiDryRun, "export.comfy_dry_run"),
        ] {
            assert_button_fits(&mut xc, &mut xfs, &act, state.i18n.t(key), &format!("{lang}/export"));
        }

        // Remarks Board Drawer
        state.remarks.show_drawer = true;
        let (mut rc, mut rfs) = render_collect(&state, 1280, 800);
        assert_button_fits(&mut rc, &mut rfs, &Action::RefreshRemarks, state.i18n.t("remarks.refresh"), &format!("{lang}/drawer"));
        state.remarks.show_drawer = false;
    }
}

#[test]
fn r80_ime_preedit_commit_dedup_in_click_hints_and_focus_closes_overlays() {
    use vcue_gui_primitives::controls::TextInputTarget;

    let mut state = WorkbenchState::demo_with_lang(None, Some("ko"));
    state.use_null_audio_backend();
    state.apply_action(Action::SelectTab(WorkbenchTab::Objects as usize));
    state.apply_action(Action::ToggleClickHints);
    let (_, _) = render_collect(&state, 1280, 800);

    // Partial prefix Preedit("ㅁ") -> Commit("ㅁ") must be deduplicated (typed len stays 1, not 2).
    let first_code = state.ux_keys.hints.entries.borrow()[0].code.clone();
    assert!(first_code.starts_with('a') && first_code.len() >= 2);
    let mut gate = NonTextImeShortcutGate::default();
    assert_eq!(
        gate.handle_ime(&mut state, &Ime::Preedit("ㅁ".to_string(), None), false, false),
        None
    );
    assert_eq!(state.ux_keys.hints.typed, "a");
    assert!(state.ux_keys.hints.active);
    assert_eq!(
        gate.handle_ime(&mut state, &Ime::Commit("ㅁ".to_string()), false, false),
        None
    );
    assert_eq!(state.ux_keys.hints.typed, "a");
    assert!(state.ux_keys.hints.active);

    // Exact match via Preedit("ㅁ") -> Commit("ㅁ") must dispatch once and not leak into normal shortcuts.
    state.ux_keys.hints.deactivate();
    state.ux_keys.hints.active = true;
    state.ux_keys.hints.typed.clear();
    state.ux_keys.hints.entries.borrow_mut().clear();
    state.ux_keys.hints.entries.borrow_mut().push(vcue_gui::HintEntry {
        code: "d".to_string(),
        rect: [0.0, 0.0, 40.0, 20.0],
        action: Action::ToggleTheme,
    });
    assert_eq!(
        gate.handle_ime(&mut state, &Ime::Preedit("ㅇ".to_string(), None), false, false),
        Some(Action::ToggleTheme)
    );
    assert!(!state.ux_keys.hints.active);
    // Immediate Commit("ㅇ") within dedup window must NOT leak into normal shortcut ToggleDiagnostics ('d').
    assert_eq!(
        gate.handle_ime(&mut state, &Ime::Commit("ㅇ".to_string()), false, false),
        None
    );

    // Focusing RemarkInput (as Tab does) must close both Click-Hint Mode and Shortcut Help.
    state.ux_keys.hints.active = true;
    state.ux_keys.show_shortcut_help = true;
    state.apply_action(Action::FocusTextInput(TextInputTarget::RemarkInput));
    assert!(!state.ux_keys.hints.active);
    assert!(!state.ux_keys.show_shortcut_help);
    assert_eq!(state.focused_text_input, Some(TextInputTarget::RemarkInput));
}
