//! Native GUI actions and bounded thumbnail cache for V2 Shot "First Frame (Keyframe)"
//! selection, human approval gate, import, and text-only (`no_first_frame`) mode.

use crate::state::WorkbenchState;
use crate::workspace::load_bounded_png_thumbnail;
use std::path::Path;
use vcue_core::{
    approve_shot_first_frame, attach_shot_first_frame, select_shot_first_frame,
    set_shot_no_first_frame,
};

const MAX_FIRST_FRAME_THUMBS: usize = 8;
const MAX_FIRST_FRAME_THUMB_DIM: u32 = 240;

impl WorkbenchState {
    /// Load bounded RGB thumbnails ONLY for the currently selected shot's `first_frames`
    /// (evicting any previously cached shot's thumbnails to stay strictly RSS-friendly).
    pub(crate) fn refresh_selected_shot_first_frames(&mut self) {
        self.first_frame_cache.clear();
        if self.is_demo || !self.project_loaded {
            return;
        }
        let Some(shot) = self.current_shot().cloned() else {
            return;
        };
        for cand in shot.first_frames.iter().take(MAX_FIRST_FRAME_THUMBS) {
            if let Some(thumb) = load_bounded_png_thumbnail(
                &self.workspace_dir,
                &cand.image,
                MAX_FIRST_FRAME_THUMB_DIM,
            ) {
                self.first_frame_cache.insert(cand.id.clone(), thumb);
            }
        }
    }

    pub(crate) fn action_select_first_frame(&mut self, cand_idx: usize) {
        let Some(shot) = self.current_shot().cloned() else {
            self.status_line = "No shot selected".to_string();
            return;
        };
        let Some(cand) = shot.first_frames.get(cand_idx).cloned() else {
            self.status_line = "First-frame candidate not found".to_string();
            return;
        };
        let res = {
            let WorkbenchState {
                ref mut project,
                ref mut history,
                ..
            } = *self;
            select_shot_first_frame(project, history, &shot.id, &cand.id)
        };
        match res {
            Ok(()) => {
                self.note_non_text_mutation();
                self.dirty = true;
                let _ = self.persist_workspace();
                self.refresh_change_impact_async();
                self.status_line =
                    format!("Selected first frame '{}' for '{}'", cand.id, shot.title);
            }
            Err(e) => self.status_line = format!("Select first frame failed: {e}"),
        }
    }

    pub(crate) fn action_approve_first_frame(&mut self, cand_idx: usize) {
        let Some(shot) = self.current_shot().cloned() else {
            self.status_line = "No shot selected".to_string();
            return;
        };
        let Some(cand) = shot.first_frames.get(cand_idx).cloned() else {
            self.status_line = "First-frame candidate not found".to_string();
            return;
        };
        let res = {
            let WorkbenchState {
                ref mut project,
                ref mut history,
                ..
            } = *self;
            approve_shot_first_frame(project, history, &shot.id, &cand.id)
        };
        match res {
            Ok(()) => {
                self.note_non_text_mutation();
                self.dirty = true;
                let _ = self.persist_workspace();
                self.refresh_change_impact_async();
                self.status_line =
                    format!("Approved first frame '{}' for '{}'", cand.id, shot.title);
            }
            Err(e) => self.status_line = format!("Approve first frame failed: {e}"),
        }
    }

    pub(crate) fn action_toggle_no_first_frame(&mut self) {
        let Some(shot) = self.current_shot().cloned() else {
            self.status_line = "No shot selected".to_string();
            return;
        };
        let next_mode = !shot.no_first_frame;
        let res = {
            let WorkbenchState {
                ref mut project,
                ref mut history,
                ..
            } = *self;
            set_shot_no_first_frame(project, history, &shot.id, next_mode)
        };
        match res {
            Ok(()) => {
                self.note_non_text_mutation();
                self.dirty = true;
                let _ = self.persist_workspace();
                self.refresh_change_impact_async();
                self.status_line = if next_mode {
                    format!("Enabled text-only (no first frame) mode for '{}'", shot.title)
                } else {
                    format!("Disabled text-only mode for '{}'", shot.title)
                };
            }
            Err(e) => self.status_line = format!("Toggle first-frame mode failed: {e}"),
        }
    }

    pub(crate) fn import_shot_first_frame_file(&mut self, src: &Path) {
        let Some(shot) = self.current_shot().cloned() else {
            self.status_line = "No shot selected for first frame".to_string();
            return;
        };
        let ws = self.workspace_dir.clone();
        let res = {
            let WorkbenchState {
                ref mut project,
                ref mut history,
                ..
            } = *self;
            attach_shot_first_frame(&ws, project, history, &shot.id, src, None)
        };
        match res {
            Ok(cand) => {
                self.note_non_text_mutation();
                self.record_external_media_dir(src);
                self.refresh_selected_shot_first_frames();
                self.dirty = true;
                let _ = self.persist_workspace();
                self.refresh_change_impact_async();
                self.status_line = format!(
                    "Imported first frame '{}' for '{}' (pending approval)",
                    cand.id, shot.title
                );
            }
            Err(e) => self.status_line = format!("Import first frame failed: {e}"),
        }
    }
}
