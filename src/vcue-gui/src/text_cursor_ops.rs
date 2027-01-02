//! Pure UTF-8 text cursor navigation, selection, word/char deletion, and non-blocking OS
//! clipboard helpers (`wl-copy`/`xclip`/`xsel` with zombie reaping & >64 KiB streaming read).

use crate::state_types::TextCursorState;
use std::io::{Read, Write};
use std::process::{Command, Stdio};
use std::sync::mpsc;
use std::time::Duration;
use vcue_gui_primitives::controls::{TextInputTarget, TextMoveKind};
use vcue_gui_primitives::text_edit_paint::{floor_char_boundary, sanitize_text_for_shaping};

const CLIPBOARD_READ_TIMEOUT: Duration = Duration::from_millis(500);

#[derive(Clone, Copy, PartialEq, Eq)]
enum CharClass {
    Whitespace,
    Word,
    Punct,
}

fn classify_char(c: char) -> CharClass {
    if c.is_whitespace() {
        CharClass::Whitespace
    } else if c.is_alphanumeric() || c == '_' {
        CharClass::Word
    } else {
        CharClass::Punct
    }
}

pub(crate) fn is_multiline_target(target: TextInputTarget) -> bool {
    matches!(
        target,
        TextInputTarget::RemarkInput
            | TextInputTarget::ShotPrompt
            | TextInputTarget::ObjectNotes
            | TextInputTarget::ObjectPrompt
    )
}

pub(crate) fn prev_char_boundary(s: &str, pos: usize) -> usize {
    let p = floor_char_boundary(s, pos);
    if p == 0 {
        return 0;
    }
    s[..p].char_indices().next_back().map_or(0, |(i, _)| i)
}

pub(crate) fn next_char_boundary(s: &str, pos: usize) -> usize {
    let p = floor_char_boundary(s, pos);
    if p >= s.len() {
        return s.len();
    }
    let mut it = s[p..].chars();
    match it.next() {
        Some(ch) => p + ch.len_utf8(),
        None => s.len(),
    }
}

pub(crate) fn prev_word_boundary(s: &str, pos: usize) -> usize {
    let mut i = floor_char_boundary(s, pos);
    while i > 0 {
        let prev = prev_char_boundary(s, i);
        let ch = s[prev..i].chars().next().unwrap_or(' ');
        if classify_char(ch) != CharClass::Whitespace {
            break;
        }
        i = prev;
    }
    if i == 0 {
        return 0;
    }
    let first_prev = prev_char_boundary(s, i);
    let target_class = classify_char(s[first_prev..i].chars().next().unwrap_or(' '));
    i = first_prev;
    while i > 0 {
        let prev = prev_char_boundary(s, i);
        let ch = s[prev..i].chars().next().unwrap_or(' ');
        if classify_char(ch) != target_class {
            break;
        }
        i = prev;
    }
    i
}

pub(crate) fn next_word_boundary(s: &str, pos: usize) -> usize {
    let mut i = floor_char_boundary(s, pos);
    while i < s.len() {
        let ch = s[i..].chars().next().unwrap_or(' ');
        if classify_char(ch) != CharClass::Whitespace {
            break;
        }
        i += ch.len_utf8();
    }
    if i >= s.len() {
        return s.len();
    }
    let target_class = classify_char(s[i..].chars().next().unwrap_or(' '));
    while i < s.len() {
        let ch = s[i..].chars().next().unwrap_or(' ');
        if classify_char(ch) != target_class {
            break;
        }
        i += ch.len_utf8();
    }
    i
}

fn line_bounds_at(s: &str, pos: usize) -> (usize, usize) {
    let p = floor_char_boundary(s, pos);
    let start = s[..p].rfind('\n').map_or(0, |idx| idx + 1);
    let end = s[p..].find('\n').map_or(s.len(), |rel| p + rel);
    (start, end)
}

fn byte_at_char_col(line_slice: &str, col: usize) -> usize {
    for (idx, (byte_i, _)) in line_slice.char_indices().enumerate() {
        if idx == col {
            return byte_i;
        }
    }
    line_slice.len()
}

pub(crate) fn normalized_selection(text: &str, cur: &TextCursorState) -> Option<(usize, usize)> {
    let pos = floor_char_boundary(text, cur.byte_pos);
    let anc = cur.anchor.map(|a| floor_char_boundary(text, a))?;
    let (lo, hi) = if anc <= pos { (anc, pos) } else { (pos, anc) };
    (lo < hi).then_some((lo, hi))
}

pub(crate) fn clamp_cursor_to_text(cur: &mut TextCursorState, text: &str) {
    cur.byte_pos = floor_char_boundary(text, cur.byte_pos);
    cur.anchor = cur
        .anchor
        .map(|a| floor_char_boundary(text, a))
        .filter(|&a| a != cur.byte_pos);
}

pub(crate) fn move_cursor_in_text(
    cur: &mut TextCursorState,
    text: &str,
    multiline: bool,
    kind: TextMoveKind,
    extend: bool,
) {
    clamp_cursor_to_text(cur, text);
    let existing_sel = normalized_selection(text, cur);
    let pos = cur.byte_pos;

    if !extend {
        if let Some((lo, hi)) = existing_sel {
            match kind {
                TextMoveKind::Left => {
                    cur.byte_pos = lo;
                    cur.anchor = None;
                    cur.affinity_before = false;
                    cur.preferred_col = None;
                    cur.preferred_x = None;
                    return;
                }
                TextMoveKind::Right => {
                    cur.byte_pos = hi;
                    cur.anchor = None;
                    cur.affinity_before = false;
                    cur.preferred_col = None;
                    cur.preferred_x = None;
                    return;
                }
                _ => {}
            }
        }
    }

    let origin_for_vertical = if !extend {
        match (kind, existing_sel) {
            (TextMoveKind::Up, Some((lo, _))) => lo,
            (TextMoveKind::Down, Some((_, hi))) => hi,
            _ => pos,
        }
    } else {
        pos
    };

    let (next_pos, keep_pref_col) = match kind {
        TextMoveKind::Left => (prev_char_boundary(text, pos), false),
        TextMoveKind::Right => (next_char_boundary(text, pos), false),
        TextMoveKind::WordLeft => (prev_word_boundary(text, pos), false),
        TextMoveKind::WordRight => (next_word_boundary(text, pos), false),
        TextMoveKind::Home => (if multiline { line_bounds_at(text, pos).0 } else { 0 }, false),
        TextMoveKind::End => (if multiline { line_bounds_at(text, pos).1 } else { text.len() }, false),
        TextMoveKind::DocHome => (0, false),
        TextMoveKind::DocEnd => (text.len(), false),
        TextMoveKind::Up => {
            if !multiline {
                (0, false)
            } else {
                let (ls, _) = line_bounds_at(text, origin_for_vertical);
                let cur_col = text[ls..origin_for_vertical].chars().count();
                let target_col = cur.preferred_col.unwrap_or(cur_col);
                cur.preferred_col = Some(target_col);
                if ls == 0 {
                    (0, true)
                } else {
                    let prev_end = ls - 1;
                    let prev_start = text[..prev_end].rfind('\n').map_or(0, |i| i + 1);
                    let col_off = byte_at_char_col(&text[prev_start..prev_end], target_col);
                    (prev_start + col_off, true)
                }
            }
        }
        TextMoveKind::Down => {
            if !multiline {
                (text.len(), false)
            } else {
                let (ls, le) = line_bounds_at(text, origin_for_vertical);
                let cur_col = text[ls..origin_for_vertical].chars().count();
                let target_col = cur.preferred_col.unwrap_or(cur_col);
                cur.preferred_col = Some(target_col);
                if le >= text.len() {
                    (text.len(), true)
                } else {
                    let next_start = le + 1;
                    let next_end = text[next_start..]
                        .find('\n')
                        .map_or(text.len(), |rel| next_start + rel);
                    let col_off = byte_at_char_col(&text[next_start..next_end], target_col);
                    (next_start + col_off, true)
                }
            }
        }
    };

    if extend {
        if cur.anchor.is_none() {
            cur.anchor = Some(pos);
        }
        cur.byte_pos = floor_char_boundary(text, next_pos);
        if cur.anchor == Some(cur.byte_pos) {
            cur.anchor = None;
        }
    } else {
        cur.anchor = None;
        cur.byte_pos = floor_char_boundary(text, next_pos);
    }
    cur.affinity_before = false;
    if !keep_pref_col {
        cur.preferred_col = None;
        cur.preferred_x = None;
    }
}

pub(crate) fn insert_text_at_cursor(
    text: &mut String,
    cur: &mut TextCursorState,
    inserted: &str,
) -> bool {
    if inserted.is_empty() {
        return false;
    }
    clamp_cursor_to_text(cur, text);
    let insert_at = if let Some((lo, hi)) = normalized_selection(text, cur) {
        text.replace_range(lo..hi, inserted);
        lo + inserted.len()
    } else {
        let p = cur.byte_pos;
        text.insert_str(p, inserted);
        p + inserted.len()
    };
    cur.byte_pos = insert_at;
    cur.anchor = None;
    cur.affinity_before = false;
    cur.preferred_col = None;
    cur.preferred_x = None;
    true
}

pub(crate) fn backspace_at_cursor(text: &mut String, cur: &mut TextCursorState) -> bool {
    clamp_cursor_to_text(cur, text);
    if let Some((lo, hi)) = normalized_selection(text, cur) {
        text.replace_range(lo..hi, "");
        cur.byte_pos = lo;
        cur.anchor = None;
        cur.affinity_before = false;
        cur.preferred_col = None;
        cur.preferred_x = None;
        return true;
    }
    let p = cur.byte_pos;
    if p == 0 {
        return false;
    }
    let prev = prev_char_boundary(text, p);
    text.replace_range(prev..p, "");
    cur.byte_pos = prev;
    cur.anchor = None;
    cur.affinity_before = false;
    cur.preferred_col = None;
    cur.preferred_x = None;
    true
}

pub(crate) fn delete_forward_at_cursor(text: &mut String, cur: &mut TextCursorState) -> bool {
    clamp_cursor_to_text(cur, text);
    if let Some((lo, hi)) = normalized_selection(text, cur) {
        text.replace_range(lo..hi, "");
        cur.byte_pos = lo;
        cur.anchor = None;
        cur.affinity_before = false;
        cur.preferred_col = None;
        cur.preferred_x = None;
        return true;
    }
    let p = cur.byte_pos;
    if p >= text.len() {
        return false;
    }
    let next = next_char_boundary(text, p);
    text.replace_range(p..next, "");
    cur.byte_pos = p;
    cur.anchor = None;
    cur.affinity_before = false;
    cur.preferred_col = None;
    cur.preferred_x = None;
    true
}

pub(crate) fn delete_word_at_cursor(
    text: &mut String,
    cur: &mut TextCursorState,
    forward: bool,
) -> bool {
    clamp_cursor_to_text(cur, text);
    if let Some((lo, hi)) = normalized_selection(text, cur) {
        text.replace_range(lo..hi, "");
        cur.byte_pos = lo;
        cur.anchor = None;
        cur.affinity_before = false;
        cur.preferred_col = None;
        cur.preferred_x = None;
        return true;
    }
    let p = cur.byte_pos;
    let (lo, hi) = if forward {
        if p >= text.len() {
            return false;
        }
        (p, next_word_boundary(text, p))
    } else {
        if p == 0 {
            return false;
        }
        (prev_word_boundary(text, p), p)
    };
    if lo >= hi {
        return false;
    }
    text.replace_range(lo..hi, "");
    cur.byte_pos = lo;
    cur.anchor = None;
    cur.affinity_before = false;
    cur.preferred_col = None;
    cur.preferred_x = None;
    true
}

fn os_clipboard_enabled() -> bool {
    if cfg!(test) {
        return false;
    }
    if std::env::var_os("VCUE_DISABLE_OS_CLIPBOARD")
        .is_some_and(|v| v == "1" || v.eq_ignore_ascii_case("true"))
    {
        return false;
    }
    let has_wayland = std::env::var_os("WAYLAND_DISPLAY").is_some_and(|v| !v.is_empty());
    let has_x11 = std::env::var_os("DISPLAY").is_some_and(|v| !v.is_empty());
    has_wayland || has_x11
}

pub(crate) fn copy_to_system_clipboard(text: &str) -> bool {
    if !os_clipboard_enabled() {
        return false;
    }
    let has_wayland = std::env::var_os("WAYLAND_DISPLAY").is_some_and(|v| !v.is_empty());
    let candidates: [(&str, &[&str]); 3] = if has_wayland {
        [
            ("wl-copy", &[]),
            ("xclip", &["-selection", "clipboard"]),
            ("xsel", &["--clipboard", "--input"]),
        ]
    } else {
        [
            ("xclip", &["-selection", "clipboard"]),
            ("xsel", &["--clipboard", "--input"]),
            ("wl-copy", &[]),
        ]
    };
    for (bin, args) in candidates {
        let Ok(mut child) = Command::new(bin)
            .args(args)
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
        else {
            continue;
        };
        if let Some(mut stdin) = child.stdin.take() {
            let _ = stdin.write_all(text.as_bytes());
        }
        std::thread::spawn(move || {
            let _ = child.wait();
        });
        return true;
    }
    false
}

#[derive(Debug, PartialEq, Eq)]
pub(crate) enum OsClipboardPaste {
    Text(String),
    EmptyOrNonText,
    Unavailable,
}

pub(crate) fn paste_from_system_clipboard() -> OsClipboardPaste {
    if !os_clipboard_enabled() {
        return OsClipboardPaste::Unavailable;
    }
    let has_wayland = std::env::var_os("WAYLAND_DISPLAY").is_some_and(|v| !v.is_empty());
    let candidates: [(&str, &[&str]); 3] = if has_wayland {
        [
            ("wl-paste", &["--no-newline"]),
            ("xclip", &["-selection", "clipboard", "-o"]),
            ("xsel", &["--clipboard", "--output"]),
        ]
    } else {
        [
            ("xclip", &["-selection", "clipboard", "-o"]),
            ("xsel", &["--clipboard", "--output"]),
            ("wl-paste", &["--no-newline"]),
        ]
    };
    for (bin, args) in candidates {
        let Ok(mut child) = Command::new(bin)
            .args(args)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
        else {
            continue;
        };
        let Some(mut stdout) = child.stdout.take() else {
            let _ = child.wait();
            return OsClipboardPaste::EmptyOrNonText;
        };
        let (tx, rx) = mpsc::channel::<Vec<u8>>();
        std::thread::spawn(move || {
            let mut data = Vec::new();
            let _ = stdout.read_to_end(&mut data);
            let _ = tx.send(data);
        });
        match rx.recv_timeout(CLIPBOARD_READ_TIMEOUT) {
            Ok(bytes) => {
                let ok = child.wait().is_ok_and(|st| st.success());
                if ok && !bytes.is_empty() {
                    return match String::from_utf8(bytes) {
                        Ok(s) => OsClipboardPaste::Text(s),
                        Err(_) => OsClipboardPaste::EmptyOrNonText,
                    };
                }
                return OsClipboardPaste::EmptyOrNonText;
            }
            Err(_) => {
                let _ = child.kill();
                let _ = child.wait();
                return OsClipboardPaste::EmptyOrNonText;
            }
        }
    }
    OsClipboardPaste::Unavailable
}

pub(crate) fn sanitize_pasted_text(raw: &str, multiline: bool) -> String {
    sanitize_text_for_shaping(raw, multiline).into_owned()
}
