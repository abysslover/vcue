//! R72 (v0.0.61) Korean IME / 2-beolsik shortcut resilience regression tests.

use std::time::Duration;
use vcue_gui::{
    map_non_text_ime_shortcut, map_non_text_shortcut_key, NonTextImeShortcutGate, WorkbenchState,
    WorkbenchTab,
};
use vcue_gui_primitives::controls::{Action, TextInputTarget};
use winit::event::Ime;
use winit::keyboard::{Key, KeyCode, NativeKey, NativeKeyCode, PhysicalKey};

fn unidentified() -> PhysicalKey {
    PhysicalKey::Unidentified(NativeKeyCode::Unidentified)
}

#[test]
fn r72_korean_2beolsik_f_and_modifiers() {
    assert_eq!(
        map_non_text_shortcut_key(
            Key::Character("ㄹ"),
            PhysicalKey::Code(KeyCode::KeyF),
            WorkbenchTab::Main,
            false,
            24,
            false,
            false,
        ),
        Some(Action::ToggleVideoExpand)
    );
    assert_eq!(
        map_non_text_shortcut_key(
            Key::Character("ㄹ"),
            unidentified(),
            WorkbenchTab::Video,
            true,
            24,
            false,
            false,
        ),
        Some(Action::ToggleVideoExpand)
    );
    for (ch, phys) in [
        ("f", PhysicalKey::Code(KeyCode::KeyF)),
        ("F", PhysicalKey::Code(KeyCode::KeyF)),
        ("ㄹ", PhysicalKey::Code(KeyCode::KeyF)),
        ("ㄹ", unidentified()),
    ] {
        assert_eq!(
            map_non_text_shortcut_key(
                Key::Character(ch),
                phys,
                WorkbenchTab::Main,
                false,
                24,
                true,
                false,
            ),
            None,
            "Ctrl+{ch} must return None"
        );
        assert_eq!(
            map_non_text_shortcut_key(
                Key::Character(ch),
                phys,
                WorkbenchTab::Main,
                false,
                24,
                false,
                true,
            ),
            None,
            "Alt+{ch} must return None"
        );
    }
}

#[test]
fn r72_all_korean_2beolsik_shortcuts_and_physical_fallbacks() {
    let cases = [
        ("ㅇ", KeyCode::KeyD, WorkbenchTab::Main, false, false, Action::ToggleDiagnostics),
        ("ㅡ", KeyCode::KeyM, WorkbenchTab::Main, false, false, Action::MarkHere),
        ("ㅋ", KeyCode::KeyZ, WorkbenchTab::Main, false, false, Action::Undo),
        ("ㅛ", KeyCode::KeyY, WorkbenchTab::Main, false, false, Action::Redo),
        ("ㄴ", KeyCode::KeyS, WorkbenchTab::Main, false, false, Action::SaveTimeline),
        ("ㅅ", KeyCode::KeyT, WorkbenchTab::Main, false, false, Action::ToggleTheme),
        ("ㅆ", KeyCode::KeyT, WorkbenchTab::Main, false, false, Action::ToggleTheme),
        (
            "ㅎ",
            KeyCode::KeyG,
            WorkbenchTab::Main,
            false,
            false,
            Action::FocusTextInput(TextInputTarget::ReviewJumpInput),
        ),
        ("ㅊ", KeyCode::KeyC, WorkbenchTab::Video, false, false, Action::CopyReviewRef),
        ("ㅂ", KeyCode::KeyQ, WorkbenchTab::Main, false, false, Action::Quit),
        ("ㅃ", KeyCode::KeyQ, WorkbenchTab::Main, false, false, Action::Quit),
        ("ㅂ", KeyCode::KeyQ, WorkbenchTab::Main, false, true, Action::ForceQuit),
    ];

    for (jamo, code, tab, expanded, ctrl, expected) in cases {
        assert_eq!(
            map_non_text_shortcut_key(
                Key::Character(jamo),
                unidentified(),
                tab,
                expanded,
                24,
                ctrl,
                false,
            ),
            Some(expected.clone()),
            "jamo {jamo} (unidentified, ctrl={ctrl}) mismatch"
        );
        assert_eq!(
            map_non_text_shortcut_key(
                Key::Unidentified(NativeKey::Unidentified),
                PhysicalKey::Code(code),
                tab,
                expanded,
                24,
                ctrl,
                false,
            ),
            Some(expected),
            "physical {code:?} (ctrl={ctrl}) mismatch"
        );
    }

    // Expanded mode still suppresses `ㅎ` (ReviewJumpInput).
    assert_eq!(
        map_non_text_shortcut_key(
            Key::Character("ㅎ"),
            unidentified(),
            WorkbenchTab::Main,
            true,
            24,
            false,
            false,
        ),
        None
    );

    // Physical Digit1..Digit8 and BracketLeft/Right fallbacks work.
    for (idx, code) in [
        KeyCode::Digit1,
        KeyCode::Digit2,
        KeyCode::Digit3,
        KeyCode::Digit4,
        KeyCode::Digit5,
        KeyCode::Digit6,
        KeyCode::Digit7,
        KeyCode::Digit8,
    ]
    .into_iter()
    .enumerate()
    {
        assert_eq!(
            map_non_text_shortcut_key(
                Key::Unidentified(NativeKey::Unidentified),
                PhysicalKey::Code(code),
                WorkbenchTab::Main,
                false,
                24,
                false,
                false,
            ),
            Some(Action::SelectTab(idx))
        );
    }
    assert_eq!(
        map_non_text_shortcut_key(
            Key::Unidentified(NativeKey::Unidentified),
            PhysicalKey::Code(KeyCode::BracketLeft),
            WorkbenchTab::Main,
            false,
            24,
            false,
            false,
        ),
        Some(Action::SetReviewRangeIn)
    );
    assert_eq!(
        map_non_text_shortcut_key(
            Key::Unidentified(NativeKey::Unidentified),
            PhysicalKey::Code(KeyCode::BracketRight),
            WorkbenchTab::Video,
            false,
            24,
            false,
            false,
        ),
        Some(Action::SetReviewRangeOut)
    );

    // Exact shifted ASCII characters must NOT fall back to unshifted physical keys.
    assert_eq!(
        map_non_text_shortcut_key(
            Key::Character("{"),
            PhysicalKey::Code(KeyCode::BracketLeft),
            WorkbenchTab::Main,
            false,
            24,
            false,
            false,
        ),
        None
    );
    assert_eq!(
        map_non_text_shortcut_key(
            Key::Character("}"),
            PhysicalKey::Code(KeyCode::BracketRight),
            WorkbenchTab::Main,
            false,
            24,
            false,
            false,
        ),
        None
    );
    assert_eq!(
        map_non_text_shortcut_key(
            Key::Character("!"),
            PhysicalKey::Code(KeyCode::Digit1),
            WorkbenchTab::Main,
            false,
            24,
            false,
            false,
        ),
        None
    );
}

#[test]
fn r72_ime_gate_dedup_post_blur_suppress_multichar_and_focused_guard() {
    let mut state = WorkbenchState::demo(None);
    state.active_tab = WorkbenchTab::Main;
    state.focused_text_input = None;
    let mut gate = NonTextImeShortcutGate::default();

    // Multi-char strings never match as shortcuts.
    assert_eq!(
        map_non_text_ime_shortcut("한글", WorkbenchTab::Main, false, 24, false, false),
        None
    );
    assert_eq!(
        gate.handle_ime(&mut state, &Ime::Commit("한글".to_string()), false, false),
        None
    );

    // Preedit("ㄹ") -> Commit("ㄹ") within 250ms triggers ToggleVideoExpand ONCE.
    assert_eq!(
        gate.handle_ime(
            &mut state,
            &Ime::Preedit("ㄹ".to_string(), Some((0, 3))),
            false,
            false,
        ),
        Some(Action::ToggleVideoExpand)
    );
    assert_eq!(
        gate.handle_ime(&mut state, &Ime::Preedit(String::new(), None), false, false),
        None
    );
    assert_eq!(
        gate.handle_ime(&mut state, &Ime::Commit("ㄹ".to_string()), false, false),
        None
    );

    // Next distinct Preedit("ㄹ") fires again normally.
    assert_eq!(
        gate.handle_ime(
            &mut state,
            &Ime::Preedit("ㄹ".to_string(), Some((0, 3))),
            false,
            false,
        ),
        Some(Action::ToggleVideoExpand)
    );
    std::thread::sleep(Duration::from_millis(270));
    assert_eq!(
        gate.handle_ime(&mut state, &Ime::Commit("ㄹ".to_string()), false, false),
        Some(Action::ToggleVideoExpand)
    );

    // Delayed Commit("ㄹ") after blurring a text input is suppressed via suppressed_ime_commit.
    state.apply_action(Action::FocusTextInput(TextInputTarget::RemarkInput));
    state.apply_action(Action::SetImePreedit(Some("ㄹ".to_string())));
    assert!(state.commit_active_ime_preedit_before_transition());
    state.apply_action(Action::BlurTextInput);
    assert!(state.focused_text_input.is_none());
    assert_eq!(
        gate.handle_ime(&mut state, &Ime::Commit("ㄹ".to_string()), false, false),
        None
    );

    // When a text input is focused, gate always returns None.
    state.apply_action(Action::FocusTextInput(TextInputTarget::RemarkInput));
    assert!(state.focused_text_input.is_some());
    assert_eq!(
        gate.handle_ime(
            &mut state,
            &Ime::Preedit("ㄹ".to_string(), Some((0, 3))),
            false,
            false,
        ),
        None
    );
    assert_eq!(
        gate.handle_ime(&mut state, &Ime::Commit("ㄹ".to_string()), false, false),
        None
    );

    // Ctrl+ㄹ / Alt+ㄹ through the IME shortcut mapper return None.
    assert_eq!(
        map_non_text_ime_shortcut("ㄹ", WorkbenchTab::Main, false, 24, true, false),
        None
    );
    assert_eq!(
        map_non_text_ime_shortcut("ㄹ", WorkbenchTab::Main, false, 24, false, true),
        None
    );
}
