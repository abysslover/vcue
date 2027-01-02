//! Action handlers for Universal Click-Hint Mode, Shortcut Cheat-Sheet Overlay,
//! review loop/speed cycling, and shot/line keyboard stepping (`v0.0.64`).

use crate::state::WorkbenchState;
use vcue_core::{PlaybackSpeed, ReviewLoopMode};
use vcue_gui_primitives::controls::Action;

impl WorkbenchState {
    /// Cancel Click-Hint Mode or Shortcut Help Overlay before falling through to normal `CancelActive`.
    pub(crate) fn cancel_shortcut_ui(&mut self) -> bool {
        if self.ux_keys.hints.active {
            self.ux_keys.hints.deactivate();
            self.status_line = self.i18n.t("status.ready").to_string();
            return true;
        }
        if self.ux_keys.show_shortcut_help {
            self.ux_keys.show_shortcut_help = false;
            self.status_line = self.i18n.t("status.ready").to_string();
            return true;
        }
        false
    }

    /// Dispatch keyboard-first shortcut actions (`ToggleClickHints`, `ToggleShortcutHelp`,
    /// `CycleReviewLoopMode`, `CycleReviewSpeed`, `StepReviewSpeed`, `StepShot`, `StepLine`).
    pub(crate) fn apply_shortcut_action(&mut self, action: Action) -> bool {
        match action {
            Action::ToggleClickHints => {
                self.ux_keys.show_shortcut_help = false;
                if self.ux_keys.hints.active {
                    self.ux_keys.hints.deactivate();
                    self.status_line = self.i18n.t("status.ready").to_string();
                } else {
                    self.ux_keys.hints.active = true;
                    self.ux_keys.hints.typed.clear();
                    self.status_line = self.i18n.t("header.hints").to_string();
                }
                true
            }
            Action::ToggleShortcutHelp => {
                self.ux_keys.hints.deactivate();
                self.ux_keys.show_shortcut_help = !self.ux_keys.show_shortcut_help;
                self.status_line = if self.ux_keys.show_shortcut_help {
                    self.i18n.t("shortcut_help.title").to_string()
                } else {
                    self.i18n.t("status.ready").to_string()
                };
                true
            }
            Action::CycleReviewLoopMode => {
                let next_code = match self.review.review_loop_mode {
                    ReviewLoopMode::Chapter => 1,
                    ReviewLoopMode::CurrentShot => 2,
                    ReviewLoopMode::Range { .. } => 0,
                };
                self.action_set_review_loop_mode(next_code);
                true
            }
            Action::CycleReviewSpeed => {
                let cur = self.review.review_speed.code();
                let next = (cur + 1) % (PlaybackSpeed::ALL.len() as u8);
                self.apply_action(Action::SetReviewSpeed(next));
                true
            }
            Action::StepReviewSpeed(delta) => {
                // Slowest-to-fastest ordering: Eighth (0) -> Quarter (1) -> Half (2) -> X1 (3).
                const ORDER: [PlaybackSpeed; 4] = [
                    PlaybackSpeed::Eighth,
                    PlaybackSpeed::Quarter,
                    PlaybackSpeed::Half,
                    PlaybackSpeed::X1,
                ];
                let idx = ORDER
                    .iter()
                    .position(|s| *s == self.review.review_speed)
                    .unwrap_or(3);
                let next = (idx as isize + delta as isize).clamp(0, (ORDER.len() - 1) as isize) as usize;
                self.apply_action(Action::SetReviewSpeed(ORDER[next].code()));
                true
            }
            Action::StepShot(delta) => {
                let len = self.project.chapter.shot_ids.len();
                if len == 0 {
                    return true;
                }
                let next = (self.selected_shot as isize + delta as isize)
                    .clamp(0, (len - 1) as isize) as usize;
                self.apply_action(Action::SelectShot(next));
                true
            }
            Action::StepLine(delta) => {
                let len = self.project.lines.len();
                if len == 0 {
                    return true;
                }
                let next = (self.selected_line as isize + delta as isize)
                    .clamp(0, (len - 1) as isize) as usize;
                self.apply_action(Action::SelectLine(next));
                true
            }
            _ => false,
        }
    }
}
