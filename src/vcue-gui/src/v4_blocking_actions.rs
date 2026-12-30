//! Tab 3 (`3. Blocking`) action handlers for `WorkbenchState`:
//! progressive escalation mode switching, shared spatial set assignment, interactive stage
//! click/drag placement for characters/camera/target, pose preset cycling, 2D animatic
//! keyframes/rendering, and Blender 5.2.6 / 4.x binary config + build/open/re-import passes.
//!
//! Every persistent mutation records an Undo snapshot and atomically saves `vcue_project.json`
//! and `vcue_history.json` (except in `--demo` mode where disk writes are disabled).

use crate::state::WorkbenchState;
use std::path::Path;
use vcue_core::{
    add_2d_keyframe, default_shot_blocking_for_shot, discover_blender, evaluate_all_shots_blocking,
    evaluate_shot_blocking, import_2d_clip, open_shot_in_blender_gui,
    reimport_blender_passes_for_shot, remove_2d_keyframe, render_2d_animatic,
    render_blender_passes_for_shot, set_shot_guidance_mode, update_shot_blocking,
};
use vcue_gui_primitives::controls::Action;
use vcue_model::{CharacterPlacement, GuidanceMode, PosePreset, ShotBlocking};

fn guidance_mode_from_u8(code: u8) -> GuidanceMode {
    match code {
        0 => GuidanceMode::None,
        1 => GuidanceMode::Animatic2D,
        2 => GuidanceMode::Stage3D,
        _ => GuidanceMode::Blender3D,
    }
}

fn next_pose_preset(cur: PosePreset) -> PosePreset {
    let all = PosePreset::all_presets();
    let idx = all.iter().position(|p| *p == cur).unwrap_or(0);
    all[(idx + 1) % all.len()]
}

fn wrap_yaw_deg(deg: f32) -> f32 {
    let mut y = deg % 360.0;
    if y > 180.0 {
        y -= 360.0;
    } else if y < -180.0 {
        y += 360.0;
    }
    (y * 10.0).round() / 10.0
}

fn round_cm(v_cm: i32) -> f32 {
    (v_cm.clamp(-2500, 2500) as f32) / 100.0
}

impl WorkbenchState {
    /// Dispatch any Tab 3 (`3. Blocking`) action variant; returns `true` if handled.
    pub(crate) fn apply_blocking_action(&mut self, action: Action) -> bool {
        match action {
            Action::SetBlockingMode(code) => self.action_set_blocking_mode(code),
            Action::AssignBlockingSet(set_id) => self.action_assign_blocking_set(set_id),
            Action::SelectBlockingSetRef(idx) => self.action_select_blocking_set_ref(idx),
            Action::StepBlockingSetRef(delta) => self.action_step_blocking_set_ref(delta),
            Action::OpenBlockingSetRefLightbox(idx) => {
                self.action_open_blocking_set_ref_lightbox(idx)
            }
            Action::CloseBlockingSetRefLightbox => self.action_close_blocking_set_ref_lightbox(),
            Action::SetBlockingEditEnd(end) => self.blocking_ui.edit_end = end,
            Action::SelectBlockingChar(idx) => {
                self.blocking_ui.selected_char = idx;
                self.blocking_ui.selected_handle_kind = 0;
            }
            Action::SelectStageHandle(kind, idx) => self.action_select_stage_handle(kind, idx),
            Action::MoveBlockingCharTo(idx, x, z) => self.action_move_blocking_char(idx, x, z),
            Action::MoveBlockingCameraTo(x, z) => self.action_move_blocking_camera(x, z),
            Action::MoveBlockingTargetTo(x, z) => self.action_move_blocking_target(x, z),
            Action::MoveSelectedBlockingEntityTo(x, z) => {
                self.action_move_selected_blocking_entity(x, z)
            }
            Action::CommitBlockingDrag => self.action_commit_blocking_drag(),
            Action::NudgeBlockingCharYaw(idx, d) => self.action_nudge_blocking_char_yaw(idx, d),
            Action::CycleBlockingCharPose(idx) => self.action_cycle_blocking_char_pose(idx),
            Action::AddBlockingChar => self.action_add_blocking_char(),
            Action::RemoveBlockingChar(idx) => self.action_remove_blocking_char(idx),
            Action::NudgeBlockingFocal(d) => self.action_nudge_blocking_focal(d),
            Action::ToggleBlockingRainbow => self.action_toggle_blocking_rainbow(),
            Action::ToggleBlockingPanZoom => self.action_toggle_blocking_pan_zoom(),
            Action::RemoveBlockingKeyframe(i) => self.action_remove_blocking_keyframe(i),
            Action::RenderBlockingAnimatic2D => self.action_render_blocking_animatic_2d(),
            Action::ScrollBlockingShots(delta) => {
                let max_sc = self.project.chapter.shot_ids.len().saturating_sub(1);
                self.blocking_ui.shot_scroll = (self.blocking_ui.shot_scroll as isize
                    + delta as isize)
                    .clamp(0, max_sc as isize) as usize;
            }
            Action::SaveBlenderBinPath => self.action_save_blender_bin_path(),
            Action::RenderBlenderPasses => self.action_render_blender_passes(),
            Action::OpenInBlender => self.action_open_in_blender(),
            Action::ReimportBlenderPasses => self.action_reimport_blender_passes(),
            _ => return false,
        }
        true
    }

    /// Recompute cached spatial gate evaluation for all shots and the currently selected shot.
    pub fn refresh_blocking_eval(&mut self) {
        self.blocking_ui.all_evals = evaluate_all_shots_blocking(&self.project);
        let shot_pos = self.selected_shot_vec_index();
        self.blocking_ui.eval_cache = shot_pos
            .map(|idx| evaluate_shot_blocking(&self.project, idx))
            .unwrap_or_else(|| vcue_block::SpatialEvalReport {
                all_passed: true,
                checks: Vec::new(),
                routed_views: Vec::new(),
                prompt_spatial_hint: String::new(),
            });
        let char_len = self
            .current_shot()
            .and_then(|s| s.blocking.as_ref())
            .map(|b| b.characters.len())
            .unwrap_or(0);
        if char_len == 0 {
            self.blocking_ui.selected_char = 0;
        } else {
            self.blocking_ui.selected_char = self.blocking_ui.selected_char.min(char_len - 1);
        }
        self.ensure_active_set_ref_thumb_loaded();
    }

    /// Lazily probe local Blender binary once (or when explicitly refreshed).
    pub fn ensure_blender_probed(&mut self) {
        if !self.blocking_ui.blender_probed {
            self.refresh_blender_discovery();
        }
    }

    pub fn refresh_blender_discovery(&mut self) {
        let cfg = self.prefs.blender_bin.as_deref();
        self.blocking_ui.blender_info = discover_blender(cfg, Some(&self.workspace_dir));
        self.blocking_ui.blender_probed = true;
    }

    /// Resolve `self.selected_shot` (index in `chapter.shot_ids`) to its index in `project.shots`.
    pub(crate) fn selected_shot_vec_index(&self) -> Option<usize> {
        let sid = self.project.chapter.shot_ids.get(self.selected_shot)?;
        self.project.shots.iter().position(|s| &s.id == sid)
    }

    /// Return current shot's `ShotBlocking`, cloning existing or synthesizing sensible defaults.
    pub fn current_shot_blocking_or_default(&self) -> Option<ShotBlocking> {
        let shot = self.current_shot()?;
        Some(
            shot.blocking
                .clone()
                .unwrap_or_else(|| default_shot_blocking_for_shot(&self.project, &shot.id)),
        )
    }

    fn finish_blocking_mutation(&mut self, msg: String) {
        self.note_non_text_mutation();
        self.dirty = true;
        let _ = self.persist_workspace();
        self.refresh_blocking_eval();
        self.status_line = msg;
    }

    pub(crate) fn action_set_blocking_mode(&mut self, code: u8) {
        if !self.project_loaded || self.selected_shot >= self.project.chapter.shot_ids.len() {
            return;
        }
        let mode = guidance_mode_from_u8(code);
        match set_shot_guidance_mode(&mut self.project, &mut self.history, self.selected_shot, mode)
        {
            Ok(_) => {
                let mode_lbl = self.i18n.t(mode.label_key()).to_string();
                let msg = self
                    .i18n
                    .tf("blocking.status.mode_set", &[("mode", &mode_lbl)]);
                self.finish_blocking_mutation(msg);
            }
            Err(e) => {
                self.status_line = self.i18n.tf("status.error", &[("message", &e)]);
            }
        }
    }

    pub(crate) fn action_assign_blocking_set(&mut self, set_id: Option<String>) {
        if !self.project_loaded {
            return;
        }
        let Some(mut blk) = self.current_shot_blocking_or_default() else {
            return;
        };
        if blk.mode == GuidanceMode::None && set_id.is_some() {
            blk.mode = GuidanceMode::Stage3D;
        }
        blk.set_id = set_id.clone();
        if let Some(ref sid) = set_id {
            if let Some(set) = self.project.set(sid) {
                let gy = set.ground_y;
                for ch in &mut blk.characters {
                    ch.start_pos[1] = gy;
                    ch.end_pos[1] = gy;
                }
            }
        }
        match update_shot_blocking(&mut self.project, &mut self.history, self.selected_shot, blk) {
            Ok(_) => {
                let set_name = set_id
                    .as_deref()
                    .and_then(|id| self.project.set(id).map(|s| s.name.as_str()))
                    .unwrap_or_else(|| self.i18n.t("blocking.set.none"))
                    .to_string();
                let msg = self
                    .i18n
                    .tf("blocking.status.set_assigned", &[("set", &set_name)]);
                self.finish_blocking_mutation(msg);
            }
            Err(e) => {
                self.status_line = self.i18n.tf("status.error", &[("message", &e)]);
            }
        }
    }

    pub(crate) fn action_select_stage_handle(&mut self, kind: u8, idx: usize) {
        self.blocking_ui.selected_handle_kind = kind;
        if kind == 0 {
            self.blocking_ui.selected_char = idx;
        }
        self.blocking_ui.dragging = true;
        self.blocking_ui.drag_undo_pushed = false;
    }

    pub(crate) fn action_commit_blocking_drag(&mut self) {
        let was_pushed = self.blocking_ui.drag_undo_pushed;
        self.blocking_ui.dragging = false;
        self.blocking_ui.drag_undo_pushed = false;
        if was_pushed {
            self.note_non_text_mutation();
            self.dirty = true;
            let _ = self.persist_workspace();
            self.refresh_blocking_eval();
        }
    }

    fn apply_stage_drag_or_click<F>(&mut self, undo_label: &str, status_msg: String, mutate: F)
    where
        F: FnOnce(&mut ShotBlocking, bool),
    {
        if !self.project_loaded {
            return;
        }
        let Some(shot_id) = self.project.chapter.shot_ids.get(self.selected_shot).cloned() else {
            return;
        };
        let edit_end = self.blocking_ui.edit_end;
        let starter = default_shot_blocking_for_shot(&self.project, &shot_id);

        if self.blocking_ui.dragging {
            if !self.blocking_ui.drag_undo_pushed {
                self.history
                    .push_undo(undo_label.to_string(), self.project.clone());
                self.blocking_ui.drag_undo_pushed = true;
            }
            if let Some(shot) = self.project.shot_mut(&shot_id) {
                let blk = shot.blocking.get_or_insert(starter);
                if blk.mode == GuidanceMode::None {
                    blk.mode = GuidanceMode::Stage3D;
                }
                mutate(blk, edit_end);
            }
            self.dirty = true;
            self.refresh_blocking_eval();
            self.status_line = status_msg;
        } else {
            let Some(mut blk) = self.current_shot_blocking_or_default() else {
                return;
            };
            if blk.mode == GuidanceMode::None {
                blk.mode = GuidanceMode::Stage3D;
            }
            mutate(&mut blk, edit_end);
            match update_shot_blocking(
                &mut self.project,
                &mut self.history,
                self.selected_shot,
                blk,
            ) {
                Ok(_) => self.finish_blocking_mutation(status_msg),
                Err(e) => {
                    self.status_line = self.i18n.tf("status.error", &[("message", &e)]);
                }
            }
        }
    }

    pub(crate) fn action_move_blocking_char(&mut self, idx: usize, x_cm: i32, z_cm: i32) {
        let x = round_cm(x_cm);
        let z = round_cm(z_cm);
        self.blocking_ui.selected_char = idx;
        self.blocking_ui.selected_handle_kind = 0;
        let phase = if self.blocking_ui.edit_end {
            "End"
        } else {
            "Start"
        };
        self.apply_stage_drag_or_click(
            "Move character on stage",
            format!("Character #{idx} {phase} -> ({x:.2}m, {z:.2}m)"),
            |blk, edit_end| {
                if let Some(ch) = blk.characters.get_mut(idx) {
                    if edit_end {
                        ch.end_pos[0] = x;
                        ch.end_pos[2] = z;
                    } else {
                        let same = (ch.start_pos[0] - ch.end_pos[0]).abs() < 0.001
                            && (ch.start_pos[2] - ch.end_pos[2]).abs() < 0.001;
                        ch.start_pos[0] = x;
                        ch.start_pos[2] = z;
                        if same {
                            ch.end_pos[0] = x;
                            ch.end_pos[2] = z;
                        }
                    }
                }
            },
        );
    }

    pub(crate) fn action_move_blocking_camera(&mut self, x_cm: i32, z_cm: i32) {
        let x = round_cm(x_cm);
        let z = round_cm(z_cm);
        self.blocking_ui.selected_handle_kind = 1;
        let phase = if self.blocking_ui.edit_end {
            "End"
        } else {
            "Start"
        };
        self.apply_stage_drag_or_click(
            "Move camera on stage",
            format!("Camera {phase} -> ({x:.2}m, {z:.2}m)"),
            |blk, edit_end| {
                if edit_end {
                    blk.camera.end_pos[0] = x;
                    blk.camera.end_pos[2] = z;
                } else {
                    let same = (blk.camera.start_pos[0] - blk.camera.end_pos[0]).abs() < 0.001
                        && (blk.camera.start_pos[2] - blk.camera.end_pos[2]).abs() < 0.001;
                    blk.camera.start_pos[0] = x;
                    blk.camera.start_pos[2] = z;
                    if same {
                        blk.camera.end_pos[0] = x;
                        blk.camera.end_pos[2] = z;
                    }
                }
            },
        );
    }

    pub(crate) fn action_move_blocking_target(&mut self, x_cm: i32, z_cm: i32) {
        let x = round_cm(x_cm);
        let z = round_cm(z_cm);
        self.blocking_ui.selected_handle_kind = 2;
        let phase = if self.blocking_ui.edit_end {
            "End"
        } else {
            "Start"
        };
        self.apply_stage_drag_or_click(
            "Move camera target on stage",
            format!("Camera Look-At {phase} -> ({x:.2}m, {z:.2}m)"),
            |blk, edit_end| {
                if edit_end {
                    blk.camera.end_look_at[0] = x;
                    blk.camera.end_look_at[2] = z;
                } else {
                    let same = (blk.camera.start_look_at[0] - blk.camera.end_look_at[0]).abs()
                        < 0.001
                        && (blk.camera.start_look_at[2] - blk.camera.end_look_at[2]).abs() < 0.001;
                    blk.camera.start_look_at[0] = x;
                    blk.camera.start_look_at[2] = z;
                    if same {
                        blk.camera.end_look_at[0] = x;
                        blk.camera.end_look_at[2] = z;
                    }
                }
            },
        );
    }

    pub(crate) fn action_move_selected_blocking_entity(&mut self, x_cm: i32, z_cm: i32) {
        match self.blocking_ui.selected_handle_kind {
            1 => self.action_move_blocking_camera(x_cm, z_cm),
            2 => self.action_move_blocking_target(x_cm, z_cm),
            _ => {
                let char_count = self
                    .current_shot()
                    .and_then(|s| s.blocking.as_ref())
                    .map(|b| b.characters.len())
                    .unwrap_or(0);
                if char_count > 0 {
                    let idx = self.blocking_ui.selected_char.min(char_count - 1);
                    self.action_move_blocking_char(idx, x_cm, z_cm);
                } else {
                    self.action_move_blocking_camera(x_cm, z_cm);
                }
            }
        }
    }

    pub(crate) fn action_nudge_blocking_char_yaw(&mut self, idx: usize, delta_deg: i32) {
        let Some(mut blk) = self.current_shot_blocking_or_default() else {
            return;
        };
        let Some(ch) = blk.characters.get_mut(idx) else {
            return;
        };
        let new_yaw = if self.blocking_ui.edit_end {
            ch.end_yaw_deg = wrap_yaw_deg(ch.end_yaw_deg + delta_deg as f32);
            ch.end_yaw_deg
        } else {
            let same = (ch.start_yaw_deg - ch.end_yaw_deg).abs() < 0.1;
            ch.start_yaw_deg = wrap_yaw_deg(ch.start_yaw_deg + delta_deg as f32);
            if same {
                ch.end_yaw_deg = ch.start_yaw_deg;
            }
            ch.start_yaw_deg
        };
        let name = ch.label.clone();
        match update_shot_blocking(&mut self.project, &mut self.history, self.selected_shot, blk) {
            Ok(_) => self.finish_blocking_mutation(format!("{name} yaw -> {new_yaw:.0} deg")),
            Err(e) => self.status_line = self.i18n.tf("status.error", &[("message", &e)]),
        }
    }

    pub(crate) fn action_cycle_blocking_char_pose(&mut self, idx: usize) {
        let Some(mut blk) = self.current_shot_blocking_or_default() else {
            return;
        };
        let Some(ch) = blk.characters.get_mut(idx) else {
            return;
        };
        let next = if self.blocking_ui.edit_end {
            ch.end_pose = next_pose_preset(ch.end_pose);
            ch.end_pose
        } else {
            let same = ch.start_pose == ch.end_pose;
            ch.start_pose = next_pose_preset(ch.start_pose);
            if same {
                ch.end_pose = ch.start_pose;
            }
            ch.start_pose
        };
        let name = ch.label.clone();
        match update_shot_blocking(&mut self.project, &mut self.history, self.selected_shot, blk) {
            Ok(_) => {
                let pose_key = format!("blocking.pose.{}", next.as_str());
                let pose_lbl = self.i18n.t(&pose_key).to_string();
                self.finish_blocking_mutation(format!("{name}: {pose_lbl}"));
            }
            Err(e) => self.status_line = self.i18n.tf("status.error", &[("message", &e)]),
        }
    }

    pub(crate) fn action_add_blocking_char(&mut self) {
        let Some(mut blk) = self.current_shot_blocking_or_default() else {
            return;
        };
        if blk.mode == GuidanceMode::None {
            blk.mode = GuidanceMode::Stage3D;
        }
        let ground_y = blk
            .set_id
            .as_deref()
            .and_then(|id| self.project.set(id))
            .map(|s| s.ground_y)
            .unwrap_or(0.0);
        let next_sheet = self
            .project
            .sheets
            .iter()
            .find(|sh| !blk.characters.iter().any(|c| c.character_id == sh.id));
        let (char_id, label) = if let Some(sh) = next_sheet {
            (sh.id.clone(), sh.character_id.clone())
        } else {
            let mut n = 1usize;
            while blk
                .characters
                .iter()
                .any(|c| c.character_id == format!("char_{n}"))
            {
                n += 1;
            }
            (format!("char_{n}"), format!("Character {n}"))
        };
        let x = ((blk.characters.len() as f32) * 0.9 - 0.9).clamp(-4.0, 4.0);
        blk.characters.push(CharacterPlacement {
            character_id: char_id,
            label: label.clone(),
            start_pos: [x, ground_y, 0.0],
            end_pos: [x, ground_y, 0.0],
            ..CharacterPlacement::default()
        });
        let new_idx = blk.characters.len().saturating_sub(1);
        match update_shot_blocking(&mut self.project, &mut self.history, self.selected_shot, blk) {
            Ok(_) => {
                self.blocking_ui.selected_char = new_idx;
                self.blocking_ui.selected_handle_kind = 0;
                self.finish_blocking_mutation(format!("Placed character: {label}"));
            }
            Err(e) => self.status_line = self.i18n.tf("status.error", &[("message", &e)]),
        }
    }

    pub(crate) fn action_remove_blocking_char(&mut self, idx: usize) {
        let Some(mut blk) = self.current_shot_blocking_or_default() else {
            return;
        };
        if idx >= blk.characters.len() {
            return;
        }
        let removed = blk.characters.remove(idx);
        match update_shot_blocking(&mut self.project, &mut self.history, self.selected_shot, blk) {
            Ok(_) => self.finish_blocking_mutation(format!("Removed character: {}", removed.label)),
            Err(e) => self.status_line = self.i18n.tf("status.error", &[("message", &e)]),
        }
    }

    pub(crate) fn action_nudge_blocking_focal(&mut self, delta_mm: i32) {
        let Some(mut blk) = self.current_shot_blocking_or_default() else {
            return;
        };
        blk.camera.focal_mm = (blk.camera.focal_mm + delta_mm as f32).clamp(12.0, 200.0);
        let mm = blk.camera.focal_mm;
        match update_shot_blocking(&mut self.project, &mut self.history, self.selected_shot, blk) {
            Ok(_) => self.finish_blocking_mutation(format!("Camera focal length: {mm:.0}mm")),
            Err(e) => self.status_line = self.i18n.tf("status.error", &[("message", &e)]),
        }
    }

    pub(crate) fn action_toggle_blocking_rainbow(&mut self) {
        let Some(mut blk) = self.current_shot_blocking_or_default() else {
            return;
        };
        blk.lighting.rainbow_arc = !blk.lighting.rainbow_arc;
        let on = blk.lighting.rainbow_arc;
        match update_shot_blocking(&mut self.project, &mut self.history, self.selected_shot, blk) {
            Ok(_) => self.finish_blocking_mutation(format!(
                "42 deg anti-solar rainbow arc: {}",
                if on { "ON" } else { "OFF" }
            )),
            Err(e) => self.status_line = self.i18n.tf("status.error", &[("message", &e)]),
        }
    }

    pub(crate) fn action_toggle_blocking_pan_zoom(&mut self) {
        let Some(mut blk) = self.current_shot_blocking_or_default() else {
            return;
        };
        blk.animatic_2d.motion_pan_zoom = !blk.animatic_2d.motion_pan_zoom;
        let on = blk.animatic_2d.motion_pan_zoom;
        match update_shot_blocking(&mut self.project, &mut self.history, self.selected_shot, blk) {
            Ok(_) => self.finish_blocking_mutation(format!(
                "2D Animatic Pan/Zoom: {}",
                if on { "ON" } else { "OFF" }
            )),
            Err(e) => self.status_line = self.i18n.tf("status.error", &[("message", &e)]),
        }
    }

    pub(crate) fn action_remove_blocking_keyframe(&mut self, kf_idx: usize) {
        if !self.project_loaded {
            return;
        }
        match remove_2d_keyframe(&mut self.project, &mut self.history, self.selected_shot, kf_idx) {
            Ok(_) => self.finish_blocking_mutation(format!("Removed 2D keyframe #{}", kf_idx + 1)),
            Err(e) => self.status_line = self.i18n.tf("status.error", &[("message", &e)]),
        }
    }

    pub(crate) fn import_blocking_keyframe_file(&mut self, src: &Path) {
        if self.is_demo || !self.project_loaded {
            self.status_line = "[Demo] Open a real workspace to add 2D keyframes".to_string();
            return;
        }
        match add_2d_keyframe(
            &self.workspace_dir,
            &mut self.project,
            &mut self.history,
            self.selected_shot,
            src,
        ) {
            Ok(fref) => {
                self.record_external_media_dir(src);
                self.finish_blocking_mutation(format!("Added 2D keyframe: {}", fref.path));
            }
            Err(e) => self.status_line = self.i18n.tf("status.error", &[("message", &e)]),
        }
    }

    pub(crate) fn import_blocking_clip_file(&mut self, src: &Path) {
        if self.is_demo || !self.project_loaded {
            self.status_line = "[Demo] Open a real workspace to import 2D V2V clips".to_string();
            return;
        }
        match import_2d_clip(
            &self.workspace_dir,
            &mut self.project,
            &mut self.history,
            self.selected_shot,
            src,
        ) {
            Ok(res) => {
                self.record_external_media_dir(src);
                self.finish_blocking_mutation(format!(
                    "Imported 2D V2V clip: {} ({}f)",
                    res.out_mp4.display(),
                    res.frame_count
                ));
            }
            Err(e) => self.status_line = self.i18n.tf("status.error", &[("message", &e)]),
        }
    }

    pub(crate) fn action_render_blocking_animatic_2d(&mut self) {
        if self.is_demo || !self.project_loaded {
            self.status_line = "[Demo] Open a real workspace to render 2D animatics".to_string();
            return;
        }
        match render_2d_animatic(
            &self.workspace_dir,
            &mut self.project,
            &mut self.history,
            self.selected_shot,
            None,
        ) {
            Ok(res) => self.finish_blocking_mutation(format!(
                "Rendered 2D animatic: {} ({}f)",
                res.out_mp4.display(),
                res.frame_count
            )),
            Err(e) => self.status_line = self.i18n.tf("status.error", &[("message", &e)]),
        }
    }

    pub(crate) fn action_save_blender_bin_path(&mut self) {
        let trimmed = self.blocking_ui.blender_bin_input.trim().to_string();
        let opt = (!trimmed.is_empty()).then_some(trimmed.as_str());
        self.prefs.set_blender_bin(opt);
        self.save_prefs_best_effort();
        self.refresh_blender_discovery();
        let status_txt = if self.blocking_ui.blender_info.found {
            self.blocking_ui
                .blender_info
                .version
                .clone()
                .unwrap_or_else(|| "Found".to_string())
        } else {
            self.i18n.t("blocking.blender.not_found").to_string()
        };
        self.status_line = self
            .i18n
            .tf("blocking.status.blender_saved", &[("status", &status_txt)]);
    }

    pub(crate) fn action_render_blender_passes(&mut self) {
        if self.is_demo || !self.project_loaded {
            self.status_line = "[Demo] Open a real workspace to build .blend passes".to_string();
            return;
        }
        self.ensure_blender_probed();
        let cfg = self.prefs.blender_bin.clone();
        match render_blender_passes_for_shot(
            &self.workspace_dir,
            &mut self.project,
            &mut self.history,
            self.selected_shot,
            cfg.as_deref(),
        ) {
            Ok(art) => self.finish_blocking_mutation(format!(
                "Rendered Blender {} passes (viewport/depth/pose)",
                art.blender_version
            )),
            Err(e) => self.status_line = self.i18n.tf("status.error", &[("message", &e)]),
        }
    }

    pub(crate) fn action_open_in_blender(&mut self) {
        if self.is_demo || !self.project_loaded {
            self.status_line = "[Demo] Open a real workspace to launch Blender".to_string();
            return;
        }
        self.ensure_blender_probed();
        let cfg = self.prefs.blender_bin.clone();
        match open_shot_in_blender_gui(
            &self.workspace_dir,
            &mut self.project,
            &mut self.history,
            self.selected_shot,
            cfg.as_deref(),
        ) {
            Ok((pid, blend_rel)) => {
                self.finish_blocking_mutation(format!("Opened {blend_rel} in Blender (pid {pid})"));
            }
            Err(e) => self.status_line = self.i18n.tf("status.error", &[("message", &e)]),
        }
    }

    pub(crate) fn action_reimport_blender_passes(&mut self) {
        if self.is_demo || !self.project_loaded {
            self.status_line = "[Demo] Open a real workspace to re-import Blender passes".to_string();
            return;
        }
        self.ensure_blender_probed();
        let cfg = self.prefs.blender_bin.clone();
        match reimport_blender_passes_for_shot(
            &self.workspace_dir,
            &mut self.project,
            &mut self.history,
            self.selected_shot,
            cfg.as_deref(),
        ) {
            Ok(art) => self.finish_blocking_mutation(format!(
                "Re-imported Blender {} passes",
                art.blender_version
            )),
            Err(e) => self.status_line = self.i18n.tf("status.error", &[("message", &e)]),
        }
    }
}
