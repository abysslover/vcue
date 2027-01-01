//! `WorkbenchState` actions for unified UTF-8 text cursor, visual wrapped-line movement,
//! IME preedit commit/dedup, word deletion, per-field text undo/redo, and clipboard.

use crate::state::WorkbenchState;
pub(crate) use crate::text_cursor_ops::{
    backspace_at_cursor, clamp_cursor_to_text, copy_to_system_clipboard, delete_forward_at_cursor,
    delete_word_at_cursor, insert_text_at_cursor, is_multiline_target, move_cursor_in_text,
    normalized_selection, paste_from_system_clipboard, sanitize_pasted_text, OsClipboardPaste,
};
use crate::OFFSCREEN_FONTS;
use cosmic_text::FontSystem;
use std::sync::Mutex;
use std::time::{Duration, Instant};
use vcue_gui_primitives::controls::{Action, TextInputTarget, TextMoveKind};
use vcue_gui_primitives::text_edit_paint::{floor_char_boundary, resolve_visual_move_in_metrics};

pub(crate) const IME_DEDUP_WINDOW: Duration = Duration::from_millis(800);
pub(crate) const MAX_TEXT_UNDO_STEPS: usize = 64;

impl WorkbenchState {
    pub(crate) fn apply_text_cursor_action(&mut self, action: Action) -> bool {
        match action {
            Action::FocusTextInputAt(target, byte_offset, extend) => {
                self.action_focus_text_input_at(target, byte_offset, extend);
                true
            }
            Action::MoveTextCursor { kind, extend } => {
                self.action_move_text_cursor(kind, extend);
                true
            }
            Action::MoveTextCursorTo {
                byte_pos,
                preferred_x,
                affinity_before,
                extend,
            } => {
                self.action_move_text_cursor_to(byte_pos, preferred_x, affinity_before, extend);
                true
            }
            Action::DeleteTextForward => {
                self.action_delete_text_forward();
                true
            }
            Action::DeleteTextWord { forward } => {
                self.action_delete_text_word(forward);
                true
            }
            Action::SelectAllText => {
                self.action_select_all_text();
                true
            }
            Action::CopyText => {
                self.action_copy_text();
                true
            }
            Action::CutText => {
                self.action_cut_text();
                true
            }
            Action::PasteText => {
                self.action_paste_text();
                true
            }
            Action::TextUndo => {
                self.action_text_undo();
                true
            }
            Action::TextRedo => {
                self.action_text_redo();
                true
            }
            _ => false,
        }
    }

    /// Commit any active Korean IME preedit into the CURRENT focused field at the CURRENT cursor
    /// BEFORE a mouse click, focus switch, Tab, submit, or window blur, and arm one-shot dedup so
    /// a delayed OS `Ime::Commit` for the exact same syllable is never duplicated or moved.
    pub fn commit_active_ime_preedit_before_transition(&mut self) -> bool {
        let Some(pre) = self.ime_preedit.take() else {
            return false;
        };
        if pre.is_empty() || self.focused_text_input.is_none() {
            return false;
        }
        self.action_commit_text_raw(pre.clone());
        self.text_cursor.suppressed_ime_commit = Some((pre, Instant::now()));
        self.text_cursor.suppressed_ime_pending_blur_refresh = true;
        true
    }

    /// Consume a pending post-blur `suppressed_ime_commit` matching `text` within
    /// `IME_DEDUP_WINDOW` so a delayed OS `Ime::Commit` after blurring a text input never
    /// triggers a non-text shortcut.
    pub fn consume_suppressed_ime_commit(&mut self, text: &str) -> bool {
        self.text_cursor.suppressed_ime_pending_blur_refresh = false;
        let Some((sup, at)) = self.text_cursor.suppressed_ime_commit.take() else {
            return false;
        };
        if at.elapsed() <= IME_DEDUP_WINDOW && sup == text {
            self.ime_preedit = None;
            true
        } else {
            false
        }
    }

    pub(crate) fn reset_text_cursor_to_end(&mut self, target: TextInputTarget) {
        self.text_cursor.target = Some(target);
        self.text_cursor.entity_id = self.current_entity_id_for_target(target);
        let len = self
            .active_text_for_target(target)
            .map_or(0, |s| s.len());
        self.text_cursor.byte_pos = len;
        self.text_cursor.anchor = None;
        self.text_cursor.affinity_before = false;
        self.text_cursor.preferred_col = None;
        self.text_cursor.preferred_x = None;
        self.text_cursor.text_undo.clear();
        self.text_cursor.text_redo.clear();
    }

    pub fn clamp_active_text_cursor(&mut self) {
        let Some(target) = self.focused_text_input else {
            self.text_cursor.reset_active();
            return;
        };
        if self.text_cursor.target != Some(target) {
            self.reset_text_cursor_to_end(target);
            return;
        }
        if let Some(text) = self.active_text_for_target(target) {
            clamp_cursor_to_text(&mut self.text_cursor, &text);
        } else {
            self.text_cursor.reset_active();
        }
    }

    /// Return `(clamped_cursor_byte, normalized_selection_range)` for painting `target`.
    pub(crate) fn text_cursor_for_paint(
        &self,
        target: TextInputTarget,
        raw_text: &str,
    ) -> (usize, Option<(usize, usize)>) {
        if self.focused_text_input != Some(target) || self.text_cursor.target != Some(target) {
            return (raw_text.len(), None);
        }
        let pos = floor_char_boundary(raw_text, self.text_cursor.byte_pos);
        let sel = normalized_selection(raw_text, &self.text_cursor);
        (pos, sel)
    }

    pub(crate) fn action_focus_text_input_at(
        &mut self,
        target: TextInputTarget,
        byte_offset: usize,
        extend: bool,
    ) {
        self.commit_active_ime_preedit_before_transition();
        let already_focused = self.focused_text_input == Some(target);
        if !already_focused {
            self.action_focus_text_input(target);
        } else {
            self.text_cursor.suppressed_ime_pending_blur_refresh = false;
        }
        let Some(text) = self.active_text_for_target(target) else {
            return;
        };
        let clamped = floor_char_boundary(&text, byte_offset);
        self.text_cursor.target = Some(target);
        if already_focused && extend {
            let cur = floor_char_boundary(&text, self.text_cursor.byte_pos);
            if self.text_cursor.anchor.is_none() {
                self.text_cursor.anchor = Some(cur);
            }
            self.text_cursor.byte_pos = clamped;
            if self.text_cursor.anchor == Some(clamped) {
                self.text_cursor.anchor = None;
            }
        } else {
            self.text_cursor.byte_pos = clamped;
            self.text_cursor.anchor = None;
        }
        self.text_cursor.affinity_before = false;
        self.text_cursor.preferred_col = None;
        self.text_cursor.preferred_x = None;
    }

    pub(crate) fn action_move_text_cursor_to(
        &mut self,
        byte_pos: usize,
        preferred_x: Option<f32>,
        affinity_before: bool,
        extend: bool,
    ) {
        let Some(target) = self.focused_text_input else {
            return;
        };
        self.ime_preedit = None;
        let Some(text) = self.active_text_for_target(target) else {
            return;
        };
        if self.text_cursor.target != Some(target) {
            self.reset_text_cursor_to_end(target);
        }
        let cur = floor_char_boundary(&text, self.text_cursor.byte_pos);
        let next = floor_char_boundary(&text, byte_pos);
        if extend {
            if self.text_cursor.anchor.is_none() {
                self.text_cursor.anchor = Some(cur);
            }
            self.text_cursor.byte_pos = next;
            if self.text_cursor.anchor == Some(next) {
                self.text_cursor.anchor = None;
            }
        } else {
            self.text_cursor.anchor = None;
            self.text_cursor.byte_pos = next;
        }
        self.text_cursor.affinity_before = affinity_before;
        self.text_cursor.preferred_x = preferred_x;
        self.text_cursor.preferred_col = None;
    }

    pub(crate) fn action_move_text_cursor(&mut self, kind: TextMoveKind, extend: bool) {
        let Some(target) = self.focused_text_input else {
            return;
        };
        self.ime_preedit = None;
        let Some(text) = self.active_text_for_target(target) else {
            return;
        };
        if self.text_cursor.target != Some(target) {
            self.reset_text_cursor_to_end(target);
        }
        if is_multiline_target(target)
            && matches!(
                kind,
                TextMoveKind::Up | TextMoveKind::Down | TextMoveKind::Home | TextMoveKind::End
            )
        {
            if let Some(m) = self.text_cursor.last_multiline_metrics.get() {
                if m.target == target {
                    clamp_cursor_to_text(&mut self.text_cursor, &text);
                    let existing_sel = normalized_selection(&text, &self.text_cursor);
                    let origin = if !extend {
                        match (kind, existing_sel) {
                            (TextMoveKind::Up, Some((lo, _))) => lo,
                            (TextMoveKind::Down, Some((_, hi))) => hi,
                            _ => self.text_cursor.byte_pos,
                        }
                    } else {
                        self.text_cursor.byte_pos
                    };
                    let aff = (origin == self.text_cursor.byte_pos)
                        && self.text_cursor.affinity_before;
                    let fs_mtx = OFFSCREEN_FONTS.get_or_init(|| Mutex::new(FontSystem::new()));
                    if let Ok(mut fs) = fs_mtx.lock() {
                        if let Some((next_b, next_px, next_aff)) = resolve_visual_move_in_metrics(
                            &mut fs,
                            &text,
                            origin,
                            aff,
                            self.text_cursor.preferred_x,
                            kind,
                            m.max_w,
                            m.bold,
                            m.size_pct,
                            m.scale,
                            m.font_px,
                        ) {
                            self.action_move_text_cursor_to(next_b, next_px, next_aff, extend);
                            return;
                        }
                    }
                }
            }
        }
        move_cursor_in_text(
            &mut self.text_cursor,
            &text,
            is_multiline_target(target),
            kind,
            extend,
        );
    }

    pub(crate) fn action_delete_text_forward(&mut self) {
        let Some(target) = self.focused_text_input else {
            return;
        };
        self.text_cursor.clear_suppressed_ime_commit();
        if self.ime_preedit.is_some() {
            self.ime_preedit = None;
            return;
        }
        if self.text_cursor.target != Some(target) {
            self.reset_text_cursor_to_end(target);
        }
        self.apply_text_edit_on_target(target, delete_forward_at_cursor);
    }

    pub(crate) fn action_delete_text_word(&mut self, forward: bool) {
        let Some(target) = self.focused_text_input else {
            return;
        };
        self.text_cursor.clear_suppressed_ime_commit();
        if self.ime_preedit.is_some() {
            self.ime_preedit = None;
            return;
        }
        if self.text_cursor.target != Some(target) {
            self.reset_text_cursor_to_end(target);
        }
        self.apply_text_edit_on_target(target, |s, cur| delete_word_at_cursor(s, cur, forward));
    }

    pub(crate) fn action_select_all_text(&mut self) {
        let Some(target) = self.focused_text_input else {
            return;
        };
        self.ime_preedit = None;
        let Some(text) = self.active_text_for_target(target) else {
            return;
        };
        self.text_cursor.target = Some(target);
        self.text_cursor.byte_pos = text.len();
        self.text_cursor.anchor = if text.is_empty() { None } else { Some(0) };
        self.text_cursor.affinity_before = false;
        self.text_cursor.preferred_col = None;
        self.text_cursor.preferred_x = None;
    }

    pub(crate) fn action_copy_text(&mut self) {
        let Some(target) = self.focused_text_input else {
            return;
        };
        let Some(text) = self.active_text_for_target(target) else {
            return;
        };
        if self.text_cursor.target != Some(target) {
            return;
        }
        let Some((lo, hi)) = normalized_selection(&text, &self.text_cursor) else {
            return;
        };
        let selected = text[lo..hi].to_string();
        self.text_cursor.internal_clipboard = selected.clone();
        let _ = copy_to_system_clipboard(&selected);
    }

    pub(crate) fn action_cut_text(&mut self) {
        let Some(target) = self.focused_text_input else {
            return;
        };
        self.ime_preedit = None;
        self.text_cursor.clear_suppressed_ime_commit();
        let Some(text) = self.active_text_for_target(target) else {
            return;
        };
        if self.text_cursor.target != Some(target) {
            return;
        }
        let Some((lo, hi)) = normalized_selection(&text, &self.text_cursor) else {
            return;
        };
        let selected = text[lo..hi].to_string();
        self.text_cursor.internal_clipboard = selected.clone();
        let _ = copy_to_system_clipboard(&selected);
        self.apply_text_edit_on_target(target, backspace_at_cursor);
    }

    pub(crate) fn action_paste_text(&mut self) {
        let Some(target) = self.focused_text_input else {
            return;
        };
        self.ime_preedit = None;
        self.text_cursor.clear_suppressed_ime_commit();
        let raw = match paste_from_system_clipboard() {
            OsClipboardPaste::Text(s) => s,
            OsClipboardPaste::EmptyOrNonText => return,
            OsClipboardPaste::Unavailable => self.text_cursor.internal_clipboard.clone(),
        };
        let cleaned = sanitize_pasted_text(&raw, is_multiline_target(target));
        if cleaned.is_empty() {
            return;
        }
        if self.text_cursor.target != Some(target) {
            self.reset_text_cursor_to_end(target);
        }
        self.apply_text_edit_on_target(target, |s, cur| insert_text_at_cursor(s, cur, &cleaned));
    }

    pub(crate) fn action_text_undo(&mut self) {
        let Some(target) = self.focused_text_input else {
            return;
        };
        self.ime_preedit = None;
        self.text_cursor.clear_suppressed_ime_commit();
        let Some((prev_text, prev_pos, prev_anc)) = self.text_cursor.text_undo.pop() else {
            return;
        };
        if let Some(cur_text) = self.active_text_for_target(target) {
            self.text_cursor.text_redo.push((
                cur_text,
                self.text_cursor.byte_pos,
                self.text_cursor.anchor,
            ));
        }
        self.set_text_for_target_without_text_undo(target, prev_text, prev_pos, prev_anc);
    }

    pub(crate) fn action_text_redo(&mut self) {
        let Some(target) = self.focused_text_input else {
            return;
        };
        self.ime_preedit = None;
        self.text_cursor.clear_suppressed_ime_commit();
        let Some((next_text, next_pos, next_anc)) = self.text_cursor.text_redo.pop() else {
            return;
        };
        if let Some(cur_text) = self.active_text_for_target(target) {
            self.text_cursor.text_undo.push((
                cur_text,
                self.text_cursor.byte_pos,
                self.text_cursor.anchor,
            ));
        }
        self.set_text_for_target_without_text_undo(target, next_text, next_pos, next_anc);
    }
}
