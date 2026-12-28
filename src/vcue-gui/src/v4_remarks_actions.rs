//! V8 Native GUI Always-Visible Remarks actions:
//! - Auto-captures current UI context (tab, shot_id, local/global frame, BGM candidate & pos)
//! - Appends atomically to `vcue_remarks.json` via `vcue_core::add_remark`
//! - Reloads latest remarks & CLI agent replies on drawer toggle or refresh.

use crate::state::{WorkbenchState, WorkbenchTab};
use crate::v4_bgm_actions::format_mm_ss;
use vcue_core::{add_remark, load_remarks};
use vcue_gui_primitives::controls::Action;
use vcue_model::RemarkContext;

impl WorkbenchState {
    /// Stable lowercase tab identifier stored in `RemarkContext::tab`.
    pub fn active_tab_context_name(&self) -> &'static str {
        match self.active_tab {
            WorkbenchTab::Main => "watch",
            WorkbenchTab::Chapter => "plan",
            WorkbenchTab::Characters => "characters",
            WorkbenchTab::Blocking => "blocking",
            WorkbenchTab::Sound => "audio",
            WorkbenchTab::Video => "video",
            WorkbenchTab::Export => "export",
        }
    }

    /// Build the auto-attached `RemarkContext` for the current screen position.
    pub fn build_current_remark_context(&self) -> RemarkContext {
        let tab = self.active_tab_context_name().to_string();
        let shot_id = self.current_shot().map(|s| s.id.clone());

        let (local_frame, global_frame) = match self.active_tab {
            WorkbenchTab::Main | WorkbenchTab::Video | WorkbenchTab::Blocking => {
                (Some(self.playhead_frame), Some(self.current_global_frame()))
            }
            _ => (None, None),
        };

        let (bgm_candidate_id, bgm_label, bgm_pos_sec) = if self.active_tab == WorkbenchTab::Main {
            self.active_v0_bgm_context()
        } else if self.active_tab == WorkbenchTab::Sound {
            if let Some(ref cid) = self.bgm_preview_candidate_id {
                let lbl = self
                    .project
                    .chapter
                    .bgm_candidate(cid)
                    .map(|c| c.label.clone())
                    .or_else(|| {
                        if self.bgm_ui.preview_label.is_empty() {
                            None
                        } else {
                            Some(self.bgm_ui.preview_label.clone())
                        }
                    });
                let rounded_pos = (self.bgm_preview_pos_sec * 100.0).round() / 100.0;
                (Some(cid.clone()), lbl, Some(rounded_pos))
            } else if let Some(sel) = self.project.chapter.selected_bgm_candidate() {
                (Some(sel.id.clone()), Some(sel.label.clone()), None)
            } else {
                (None, None, None)
            }
        } else {
            (None, None, None)
        };

        let video_path = self
            .current_shot()
            .and_then(|s| s.selected_take_id.as_deref())
            .and_then(|tid| self.project.take(tid))
            .map(|t| t.video.path.clone());
        let chapter_time_sec = global_frame.map(|gf| {
            let fps = self.project.chapter.fps.max(1) as f64;
            ((gf as f64 / fps) * 100.0).round() / 100.0
        });

        RemarkContext {
            tab,
            shot_id,
            local_frame,
            global_frame,
            range_start_frame: None,
            range_end_frame: None,
            range_start_global: None,
            range_end_global: None,
            chapter_time_sec,
            video_path,
            bgm_candidate_id,
            bgm_label,
            bgm_pos_sec,
        }
    }

    /// Compact single-line context tag shown in the always-visible Remarks dock bar (0 U+00B7).
    pub fn format_current_remark_context_tag(&self) -> String {
        let ctx = self.build_current_remark_context();
        let tab_short = match self.active_tab {
            WorkbenchTab::Main => "Watch",
            WorkbenchTab::Chapter => "Plan",
            WorkbenchTab::Characters => "Chars",
            WorkbenchTab::Blocking => "Block",
            WorkbenchTab::Sound => "Audio",
            WorkbenchTab::Video => "Video",
            WorkbenchTab::Export => "Export",
        };
        if self.active_tab == WorkbenchTab::Sound {
            if let Some(ref cid) = ctx.bgm_candidate_id {
                let name = ctx.bgm_label.as_deref().unwrap_or(cid.as_str());
                if let Some(sec) = ctx.bgm_pos_sec {
                    return format!("{tab_short} | {name} {}", format_mm_ss(sec));
                }
                return format!("{tab_short} | {name}");
            }
        }
        if let Some(ref sid) = ctx.shot_id {
            if let Some(lf) = ctx.local_frame {
                if let Some(gf) = ctx.global_frame {
                    return format!("{tab_short} | {sid} {lf}f (g{gf})");
                }
                return format!("{tab_short} | {sid} {lf}f");
            }
            return format!("{tab_short} | {sid}");
        }
        tab_short.to_string()
    }

    /// Reload `vcue_remarks.json` from disk so newly written CLI agent replies appear immediately.
    pub fn refresh_remarks_from_disk(&mut self) {
        if self.is_demo || !self.project_loaded {
            return;
        }
        if let Ok(store) = load_remarks(&self.workspace_dir) {
            self.remarks.items = store.remarks;
            let max_sc = self.remarks.items.len().saturating_sub(1);
            self.remarks.scroll = self.remarks.scroll.min(max_sc);
        }
    }

    /// Dispatch V8 Remarks actions. Returns `true` if handled.
    pub(crate) fn apply_remarks_action(&mut self, action: Action) -> bool {
        match action {
            Action::SubmitRemark => {
                self.action_submit_remark();
                true
            }
            Action::ToggleRemarksDrawer => {
                self.remarks.show_drawer = !self.remarks.show_drawer;
                if self.remarks.show_drawer {
                    self.remarks.scroll = 0;
                    self.refresh_remarks_from_disk();
                }
                true
            }
            Action::RefreshRemarks => {
                self.refresh_remarks_from_disk();
                let c = self.remarks.items.len().to_string();
                self.status_line = self.i18n.tf("remarks.refreshed", &[("count", &c)]);
                true
            }
            Action::ScrollRemarks(delta) => {
                let max_sc = self.remarks.items.len().saturating_sub(1);
                self.remarks.scroll =
                    (self.remarks.scroll as isize + delta as isize).clamp(0, max_sc as isize)
                        as usize;
                true
            }
            _ => false,
        }
    }

    fn action_submit_remark(&mut self) {
        if self.is_demo {
            self.status_line = self.i18n.t("remarks.demo_blocked").to_string();
            return;
        }
        if !self.project_loaded {
            self.status_line = self.i18n.t("status.save_blocked").to_string();
            return;
        }
        let text = self.remarks.input_text.trim().to_string();
        if text.is_empty() {
            self.status_line = self.i18n.t("remarks.empty_err").to_string();
            return;
        }

        let ctx = self.build_current_remark_context();
        let ctx_tag = self.format_current_remark_context_tag();
        match add_remark(&self.workspace_dir, &text, ctx) {
            Ok(entry) => {
                self.remarks.input_text.clear();
                self.ime_preedit = None;
                self.refresh_remarks_from_disk();
                self.status_line = self
                    .i18n
                    .tf("remarks.saved", &[("id", &entry.id), ("ctx", &ctx_tag)]);
            }
            Err(e) => {
                self.status_line = format!("Failed to save remark: {e}");
            }
        }
    }
}
