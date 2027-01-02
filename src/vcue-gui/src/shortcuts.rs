//! Keyboard and Korean 2-beolsik IME fallback shortcut mapping for non-text contexts.
//!
//! Keeps single-key workbench shortcuts working when the OS input method is switched to
//! Korean (Hangul) outside focused text inputs, whether `winit` delivers:
//! - `WindowEvent::KeyboardInput` with Korean Jamo (`"ㄹ"`, `"ㅇ"`, ...) or a physical `KeyCode`, or
//! - fallback `WindowEvent::Ime(Preedit/Commit)` carrying a single Jamo or ASCII character.

use crate::state::{WorkbenchState, WorkbenchTab};
use std::time::{Duration, Instant};
use vcue_gui_primitives::controls::{Action, TextInputTarget};
use winit::event::Ime;
use winit::keyboard::{Key, KeyCode, NativeKeyCode, PhysicalKey};

/// Window within which a `Commit(c)` following `Preedit(c)` is treated as the same keystroke.
pub const NON_TEXT_IME_DEDUP_WINDOW: Duration = Duration::from_millis(250);

/// Stateful deduplicator for fallback `WindowEvent::Ime` events when no text input is focused.
#[derive(Clone, Debug, Default)]
pub struct NonTextImeShortcutGate {
    last_preedit: Option<(char, Instant)>,
}

impl NonTextImeShortcutGate {
    /// Clear any pending `Preedit` deduplication state.
    pub fn clear(&mut self) {
        self.last_preedit = None;
    }

    /// Map a fallback `WindowEvent::Ime` event to a shortcut `Action` when no text input is focused.
    ///
    /// - Returns `None` immediately when `state.focused_text_input.is_some()`.
    /// - Suppresses delayed post-blur commits via `state.consume_suppressed_ime_commit`.
    /// - Deduplicates `Preedit(c) -> Commit(c)` within `NON_TEXT_IME_DEDUP_WINDOW` (250 ms).
    /// - Matches single-character strings only (multi-character strings return `None`).
    pub fn handle_ime(
        &mut self,
        state: &mut WorkbenchState,
        ime: &Ime,
        ctrl: bool,
        alt: bool,
    ) -> Option<Action> {
        if state.focused_text_input.is_some() {
            self.last_preedit = None;
            return None;
        }
        match ime {
            Ime::Preedit(txt, _) => {
                if txt.is_empty() {
                    return None;
                }
                let ch = single_char(txt)?;
                let action = map_non_text_ime_shortcut(
                    txt,
                    state.active_tab,
                    state.is_video_expanded(),
                    state.project.chapter.fps,
                    ctrl,
                    alt,
                )?;
                self.last_preedit = Some((ch, Instant::now()));
                Some(action)
            }
            Ime::Commit(txt) => {
                if state.consume_suppressed_ime_commit(txt) {
                    self.last_preedit = None;
                    return None;
                }
                if let Some((prev_ch, at)) = self.last_preedit.take() {
                    if single_char(txt) == Some(prev_ch)
                        && at.elapsed() <= NON_TEXT_IME_DEDUP_WINDOW
                    {
                        return None;
                    }
                }
                map_non_text_ime_shortcut(
                    txt,
                    state.active_tab,
                    state.is_video_expanded(),
                    state.project.chapter.fps,
                    ctrl,
                    alt,
                )
            }
            Ime::Enabled | Ime::Disabled => None,
        }
    }
}

fn single_char(text: &str) -> Option<char> {
    let mut chars = text.chars();
    let ch = chars.next()?;
    if chars.next().is_some() {
        return None;
    }
    Some(ch)
}

/// Map a standard Korean 2-beolsik Jamo character to its underlying QWERTY ASCII key.
fn hangul_2beolsik_to_ascii(ch: char) -> Option<char> {
    match ch {
        'ㅂ' | 'ㅃ' => Some('q'),
        'ㅈ' | 'ㅉ' => Some('w'),
        'ㄷ' | 'ㄸ' => Some('e'),
        'ㄱ' | 'ㄲ' => Some('r'),
        'ㅅ' | 'ㅆ' => Some('t'),
        'ㅛ' => Some('y'),
        'ㅕ' => Some('u'),
        'ㅑ' => Some('i'),
        'ㅐ' | 'ㅒ' => Some('o'),
        'ㅔ' | 'ㅖ' => Some('p'),
        'ㅁ' => Some('a'),
        'ㄴ' => Some('s'),
        'ㅇ' => Some('d'),
        'ㄹ' => Some('f'),
        'ㅎ' => Some('g'),
        'ㅗ' => Some('h'),
        'ㅓ' => Some('j'),
        'ㅏ' => Some('k'),
        'ㅣ' => Some('l'),
        'ㅋ' => Some('z'),
        'ㅌ' => Some('x'),
        'ㅊ' => Some('c'),
        'ㅍ' => Some('v'),
        'ㅠ' => Some('b'),
        'ㅜ' => Some('n'),
        'ㅡ' => Some('m'),
        _ => None,
    }
}

/// Map physical QWERTY key codes used by workbench shortcuts to lowercase ASCII equivalents.
fn physical_key_to_ascii(physical_key: PhysicalKey) -> Option<char> {
    let PhysicalKey::Code(code) = physical_key else {
        return None;
    };
    match code {
        KeyCode::KeyA => Some('a'),
        KeyCode::KeyB => Some('b'),
        KeyCode::KeyC => Some('c'),
        KeyCode::KeyD => Some('d'),
        KeyCode::KeyE => Some('e'),
        KeyCode::KeyF => Some('f'),
        KeyCode::KeyG => Some('g'),
        KeyCode::KeyH => Some('h'),
        KeyCode::KeyI => Some('i'),
        KeyCode::KeyJ => Some('j'),
        KeyCode::KeyK => Some('k'),
        KeyCode::KeyL => Some('l'),
        KeyCode::KeyM => Some('m'),
        KeyCode::KeyN => Some('n'),
        KeyCode::KeyO => Some('o'),
        KeyCode::KeyP => Some('p'),
        KeyCode::KeyQ => Some('q'),
        KeyCode::KeyR => Some('r'),
        KeyCode::KeyS => Some('s'),
        KeyCode::KeyT => Some('t'),
        KeyCode::KeyU => Some('u'),
        KeyCode::KeyV => Some('v'),
        KeyCode::KeyW => Some('w'),
        KeyCode::KeyX => Some('x'),
        KeyCode::KeyY => Some('y'),
        KeyCode::KeyZ => Some('z'),
        KeyCode::Digit1 => Some('1'),
        KeyCode::Digit2 => Some('2'),
        KeyCode::Digit3 => Some('3'),
        KeyCode::Digit4 => Some('4'),
        KeyCode::Digit5 => Some('5'),
        KeyCode::Digit6 => Some('6'),
        KeyCode::Digit7 => Some('7'),
        KeyCode::Digit8 => Some('8'),
        KeyCode::BracketLeft => Some('['),
        KeyCode::BracketRight => Some(']'),
        _ => None,
    }
}

/// Resolve a logical/physical key pair into a canonical shortcut character while preserving exact
/// shifted ASCII punctuation (so e.g. `'{'` never falls back to `'['`).
fn shortcut_char(logical_key: &Key<&str>, physical_key: PhysicalKey) -> Option<char> {
    match logical_key {
        Key::Character("\u{1a}") => Some('z'),
        Key::Character(s) => match single_char(s) {
            Some(c) if c.is_ascii_alphabetic() => Some(c.to_ascii_lowercase()),
            Some(c) if c.is_ascii() => Some(c),
            Some(c) => hangul_2beolsik_to_ascii(c).or_else(|| physical_key_to_ascii(physical_key)),
            None if s.is_empty() => physical_key_to_ascii(physical_key),
            None => None,
        },
        Key::Unidentified(_) | Key::Dead(_) => physical_key_to_ascii(physical_key),
        Key::Named(_) => None,
    }
}

/// Map a single-character fallback `WindowEvent::Ime` string (such as `"ㄹ"` or `"f"`) to an
/// `Action` when no text input is focused. Multi-character strings always return `None`.
pub fn map_non_text_ime_shortcut(
    text: &str,
    active_tab: WorkbenchTab,
    video_expanded: bool,
    fps: u32,
    ctrl: bool,
    alt: bool,
) -> Option<Action> {
    let ch = single_char(text)?;
    let mut buf = [0u8; 4];
    let single = ch.encode_utf8(&mut buf);
    map_non_text_shortcut_key(
        Key::Character(single),
        PhysicalKey::Unidentified(NativeKeyCode::Unidentified),
        active_tab,
        video_expanded,
        fps,
        ctrl,
        alt,
    )
}

/// Map a non-text keyboard shortcut press to an `Action`.
///
/// `F` toggles in-window video pane expansion (`Action::ToggleVideoExpand`) and NEVER
/// resizes or maximizes the OS window. Korean 2-beolsik Jamo and physical `KeyCode` fallbacks
/// are accepted so shortcuts work cleanly when a non-Latin input layout (e.g. Hangul) is toggled
/// outside text boxes, while preserving exact shifted ASCII chars and `Ctrl+F` / `Alt+F` = `None`.
pub fn map_non_text_shortcut_key(
    logical_key: Key<&str>,
    physical_key: PhysicalKey,
    active_tab: WorkbenchTab,
    video_expanded: bool,
    fps: u32,
    ctrl: bool,
    alt: bool,
) -> Option<Action> {
    if let Some(ch) = shortcut_char(&logical_key, physical_key) {
        return match ch {
            'f' if !ctrl && !alt => Some(Action::ToggleVideoExpand),
            '1' => Some(Action::SelectTab(0)),
            '2' => Some(Action::SelectTab(1)),
            '3' => Some(Action::SelectTab(2)),
            '4' => Some(Action::SelectTab(3)),
            '5' => Some(Action::SelectTab(4)),
            '6' => Some(Action::SelectTab(5)),
            '7' => Some(Action::SelectTab(6)),
            '8' => Some(Action::SelectTab(7)),
            'd' => Some(Action::ToggleDiagnostics),
            'm' => Some(Action::MarkHere),
            'z' => Some(Action::Undo),
            'y' => Some(Action::Redo),
            's' => Some(Action::SaveTimeline),
            't' => Some(Action::ToggleTheme),
            '[' if matches!(active_tab, WorkbenchTab::Main | WorkbenchTab::Video) => {
                Some(Action::SetReviewRangeIn)
            }
            ']' if matches!(active_tab, WorkbenchTab::Main | WorkbenchTab::Video) => {
                Some(Action::SetReviewRangeOut)
            }
            'g' if !video_expanded
                && matches!(active_tab, WorkbenchTab::Main | WorkbenchTab::Video) =>
            {
                Some(Action::FocusTextInput(TextInputTarget::ReviewJumpInput))
            }
            'c' if matches!(active_tab, WorkbenchTab::Main | WorkbenchTab::Video) => {
                Some(Action::CopyReviewRef)
            }
            'q' => Some(if ctrl {
                Action::ForceQuit
            } else {
                Action::Quit
            }),
            _ => None,
        };
    }

    match logical_key {
        Key::Named(winit::keyboard::NamedKey::Escape) => Some(Action::CancelActive),
        Key::Named(winit::keyboard::NamedKey::Space) => Some(Action::TogglePlay),
        Key::Named(winit::keyboard::NamedKey::ArrowLeft) => {
            let step = if ctrl { fps.max(1) as i32 } else { 1 };
            Some(Action::StepFrame(-step))
        }
        Key::Named(winit::keyboard::NamedKey::ArrowRight) => {
            let step = if ctrl { fps.max(1) as i32 } else { 1 };
            Some(Action::StepFrame(step))
        }
        Key::Named(winit::keyboard::NamedKey::ArrowUp)
            if !ctrl && !alt && !video_expanded && active_tab == WorkbenchTab::Characters =>
        {
            Some(Action::StepSheet(-1))
        }
        Key::Named(winit::keyboard::NamedKey::ArrowDown)
            if !ctrl && !alt && !video_expanded && active_tab == WorkbenchTab::Characters =>
        {
            Some(Action::StepSheet(1))
        }
        Key::Named(winit::keyboard::NamedKey::PageUp)
            if !ctrl && !alt && !video_expanded && active_tab == WorkbenchTab::Characters =>
        {
            Some(Action::PageSheet(-1))
        }
        Key::Named(winit::keyboard::NamedKey::PageDown)
            if !ctrl && !alt && !video_expanded && active_tab == WorkbenchTab::Characters =>
        {
            Some(Action::PageSheet(1))
        }
        Key::Named(winit::keyboard::NamedKey::ArrowUp)
            if !ctrl && !alt && !video_expanded && active_tab == WorkbenchTab::Objects =>
        {
            Some(Action::StepObject(-1))
        }
        Key::Named(winit::keyboard::NamedKey::ArrowDown)
            if !ctrl && !alt && !video_expanded && active_tab == WorkbenchTab::Objects =>
        {
            Some(Action::StepObject(1))
        }
        Key::Named(winit::keyboard::NamedKey::PageUp)
            if !ctrl && !alt && !video_expanded && active_tab == WorkbenchTab::Objects =>
        {
            Some(Action::PageObject(-1))
        }
        Key::Named(winit::keyboard::NamedKey::PageDown)
            if !ctrl && !alt && !video_expanded && active_tab == WorkbenchTab::Objects =>
        {
            Some(Action::PageObject(1))
        }
        _ => None,
    }
}
