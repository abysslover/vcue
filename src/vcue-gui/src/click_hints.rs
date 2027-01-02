//! Universal Click-Hint Mode (`/`): assigns strictly prefix-free home-row-first key codes
//! to 100% of visible clickable elements (`controls.hits`) on any screen so users can click
//! any button, tab, shot, card, or list item strictly by keyboard (including Korean 2-beolsik IME).

use crate::shortcuts::shortcut_char;
use crate::state::WorkbenchState;
use cosmic_text::{FontSystem, SwashCache};
use std::cell::RefCell;
use vcue_gui_primitives::{
    controls::{Action, Controls, Rect},
    pixels::{color_from_argb, rect, rect_border},
    ACCENT_AMBER, BORDER, SURFACE, TEXT_MUTED, TEXT_PRIMARY,
};
use winit::keyboard::{Key, NamedKey, PhysicalKey};

/// Home-row-first 26-letter alphabet for ergonomic, deterministic click-hint codes.
pub const HINT_ALPHABET: [char; 26] = [
    'a', 's', 'd', 'f', 'g', 'h', 'j', 'k', 'l', 'q', 'w', 'e', 'r', 't', 'y', 'u', 'i', 'o',
    'p', 'z', 'x', 'c', 'v', 'b', 'n', 'm',
];

#[derive(Clone, Debug)]
pub struct HintEntry {
    pub code: String,
    pub rect: Rect,
    pub action: Action,
}

#[derive(Clone, Debug, Default)]
pub struct ClickHintsState {
    pub active: bool,
    pub typed: String,
    pub entries: RefCell<Vec<HintEntry>>,
}

impl ClickHintsState {
    pub fn deactivate(&mut self) {
        self.active = false;
        self.typed.clear();
        self.entries.borrow_mut().clear();
    }
}

/// Bundled UI state for Universal Click-Hint Mode and the Shortcut Cheat-Sheet Overlay.
#[derive(Clone, Debug, Default)]
pub struct ShortcutUiState {
    pub hints: ClickHintsState,
    pub show_shortcut_help: bool,
}

/// Outcome of routing a key event through Click-Hint Mode.
#[derive(Clone, Debug, PartialEq)]
pub enum HintKeyOutcome {
    NotActive,
    Consumed,
    Dispatch(Action),
}

/// Generate `count` strictly prefix-free lowercase hint codes using [`HINT_ALPHABET`].
///
/// - `count <= 26`: 1-letter codes (`"a"`, `"s"`, ...).
/// - `27..=676`: 2-letter codes (`"aa"`, `"as"`, ..., `"mm"`).
/// - `count > 676`: 3-letter codes (`"aaa"`, ...).
///
/// Never mixes lengths so no code is ever a prefix of another code.
pub fn generate_hint_codes(count: usize) -> Vec<String> {
    if count == 0 {
        return Vec::new();
    }
    let base = HINT_ALPHABET.len();
    let len = if count <= base {
        1
    } else if count <= base * base {
        2
    } else {
        3
    };
    let mut codes = Vec::with_capacity(count);
    for idx in 0..count {
        let mut s = String::with_capacity(len);
        let mut n = idx;
        let mut digits = [0usize; 3];
        for d in (0..len).rev() {
            digits[d] = n % base;
            n /= base;
        }
        for &d in &digits[..len] {
            s.push(HINT_ALPHABET[d]);
        }
        codes.push(s);
    }
    codes
}

fn near_same_rect(a: Rect, b: Rect) -> bool {
    (a[0] - b[0]).abs() <= 2.0
        && (a[1] - b[1]).abs() <= 2.0
        && (a[2] - b[2]).abs() <= 2.0
        && (a[3] - b[3]).abs() <= 2.0
}

fn clamp_rect_to_viewport(r: Rect, width: f32, height: f32) -> Option<Rect> {
    let x0 = r[0].max(0.0).min(width);
    let y0 = r[1].max(0.0).min(height);
    let x1 = r[2].max(0.0).min(width);
    let y1 = r[3].max(0.0).min(height);
    if x1 - x0 <= 4.0 || y1 - y0 <= 4.0 {
        return None;
    }
    Some([x0, y0, x1, y1])
}

/// Collect visible, deduplicated clickable hits (topmost wins), assign deterministic
/// reading-order prefix-free codes, store them in `state.ux_keys.hints.entries`, and
/// paint crisp amber-on-dark badges plus a top-center status banner.
#[allow(clippy::too_many_arguments)]
pub(crate) fn sync_and_paint_click_hints(
    state: &WorkbenchState,
    controls: &mut Controls,
    fs: &mut FontSystem,
    swash: &mut SwashCache,
    buf: &mut [u32],
    width: usize,
    height: usize,
) {
    let wf = width as f32;
    let hf = height as f32;

    // Reverse iteration ensures topmost (last-painted) hit wins during deduplication.
    let mut visible: Vec<(Rect, Action)> = Vec::new();
    for hit in controls.hits.iter().rev() {
        if hit.action == Action::ToggleClickHints {
            continue;
        }
        let Some(clamped) = clamp_rect_to_viewport(hit.rect, wf, hf) else {
            continue;
        };
        if visible.iter().any(|(r, _)| near_same_rect(*r, clamped)) {
            continue;
        }
        visible.push((clamped, hit.action.clone()));
    }

    // Sort in natural visual reading order (12px row bands, top-to-bottom, left-to-right).
    visible.sort_by_key(|(r, _)| ((r[1] / 12.0) as i32, r[0] as i32, r[1] as i32));

    let codes = generate_hint_codes(visible.len());
    let mut entries = Vec::with_capacity(visible.len());
    for (code, (r, action)) in codes.into_iter().zip(visible) {
        entries.push(HintEntry {
            code,
            rect: r,
            action,
        });
    }

    let typed = state.ux_keys.hints.typed.as_str();
    let i18n = &state.i18n;

    // Paint badges over every target.
    for entry in &entries {
        let matches_prefix = typed.is_empty() || entry.code.starts_with(typed);
        let label = entry.code.to_ascii_uppercase();
        let bw = (controls.width(fs, &label) * 0.80 + 8.0).ceil().max(18.0);
        let bh = 16.0;
        let bx = entry.rect[0].clamp(0.0, (wf - bw).max(0.0));
        let by = entry.rect[1].clamp(0.0, (hf - bh).max(0.0));

        let (fill, border_col, text_col) = if matches_prefix {
            (ACCENT_AMBER, 0xFF0A_0D12, 0xFF0A_0D12)
        } else {
            (0xFF28_2218, 0xFF4A_3F2D, TEXT_MUTED)
        };
        rect(buf, width, height, bx as i32, by as i32, bw as i32, bh as i32, fill);
        rect_border(
            buf,
            width,
            height,
            bx as i32,
            by as i32,
            bw as i32,
            bh as i32,
            1,
            border_col,
        );
        controls.text_styled(
            fs,
            swash,
            buf,
            width,
            height,
            bx + 4.0,
            by + 1.0,
            (bx + bw - 1.0) as i32,
            &label,
            true,
            72,
            color_from_argb(text_col),
        );
    }

    // Paint top-center status banner.
    let banner_txt = if entries.is_empty() {
        i18n.t("hints.empty").to_string()
    } else {
        let typed_disp = if typed.is_empty() { "-" } else { typed };
        i18n.tf("hints.banner", &[("typed", typed_disp)])
    };
    let banner_w = (controls.width(fs, &banner_txt) * 0.88 + 28.0)
        .ceil()
        .clamp(220.0, (wf - 40.0).max(220.0));
    let banner_h = 28.0;
    let bx0 = ((wf - banner_w) * 0.5).max(12.0);
    let by0 = 6.0;
    rect(
        buf,
        width,
        height,
        bx0 as i32,
        by0 as i32,
        banner_w as i32,
        banner_h as i32,
        SURFACE,
    );
    rect_border(
        buf,
        width,
        height,
        bx0 as i32,
        by0 as i32,
        banner_w as i32,
        banner_h as i32,
        2,
        if entries.is_empty() { BORDER } else { ACCENT_AMBER },
    );
    controls.text_styled(
        fs,
        swash,
        buf,
        width,
        height,
        bx0 + 12.0,
        by0 + 6.0,
        (bx0 + banner_w - 8.0) as i32,
        &banner_txt,
        true,
        82,
        color_from_argb(if entries.is_empty() {
            TEXT_PRIMARY
        } else {
            ACCENT_AMBER
        }),
    );

    *state.ux_keys.hints.entries.borrow_mut() = entries;
}

fn process_hint_char(state: &mut WorkbenchState, ch: char) -> HintKeyOutcome {
    if ch == '/' {
        state.ux_keys.hints.deactivate();
        state.status_line = state.i18n.t("status.ready").to_string();
        return HintKeyOutcome::Consumed;
    }
    if !ch.is_ascii_lowercase() {
        return HintKeyOutcome::Consumed;
    }
    let mut candidate = state.ux_keys.hints.typed.clone();
    candidate.push(ch);

    let (exact_action, has_prefix) = {
        let entries = state.ux_keys.hints.entries.borrow();
        let exact = entries
            .iter()
            .find(|e| e.code == candidate)
            .map(|e| e.action.clone());
        let prefix = entries.iter().any(|e| e.code.starts_with(&candidate));
        (exact, prefix)
    };

    if let Some(action) = exact_action {
        state.ux_keys.hints.deactivate();
        HintKeyOutcome::Dispatch(action)
    } else if has_prefix {
        state.ux_keys.hints.typed = candidate;
        HintKeyOutcome::Consumed
    } else {
        // Ignore unmatched letters so typos do not cancel Hint Mode accidentally.
        HintKeyOutcome::Consumed
    }
}

/// Handle a keyboard press while Click-Hint Mode may be active.
pub fn handle_click_hint_key(
    state: &mut WorkbenchState,
    logical_key: Key<&str>,
    physical_key: PhysicalKey,
) -> HintKeyOutcome {
    if !state.ux_keys.hints.active {
        return HintKeyOutcome::NotActive;
    }
    if matches!(logical_key, Key::Named(NamedKey::Escape)) {
        state.ux_keys.hints.deactivate();
        state.status_line = state.i18n.t("status.ready").to_string();
        return HintKeyOutcome::Consumed;
    }
    if matches!(logical_key, Key::Named(NamedKey::Backspace)) {
        if state.ux_keys.hints.typed.pop().is_none() {
            state.ux_keys.hints.deactivate();
            state.status_line = state.i18n.t("status.ready").to_string();
        }
        return HintKeyOutcome::Consumed;
    }
    if let Some(ch) = shortcut_char(&logical_key, physical_key) {
        return process_hint_char(state, ch);
    }
    HintKeyOutcome::Consumed
}

/// Handle fallback IME text (`Preedit`/`Commit`) while Click-Hint Mode is active.
pub(crate) fn handle_click_hint_ime(state: &mut WorkbenchState, text: &str) -> HintKeyOutcome {
    if !state.ux_keys.hints.active {
        return HintKeyOutcome::NotActive;
    }
    let mut chars = text.chars();
    let Some(ch) = chars.next() else {
        return HintKeyOutcome::Consumed;
    };
    if chars.next().is_some() {
        return HintKeyOutcome::Consumed;
    }
    let mut buf = [0u8; 4];
    let s = ch.encode_utf8(&mut buf);
    handle_click_hint_key(
        state,
        Key::Character(s),
        PhysicalKey::Unidentified(winit::keyboard::NativeKeyCode::Unidentified),
    )
}
