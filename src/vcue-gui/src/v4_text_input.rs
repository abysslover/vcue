//! Native IME & multi-field text input editing (`ActiveLineText`, `RepairInstruction`,
//! `ShotTitle`, `ShotPrompt`, `LineSpeaker`, `CharacterName`) with R5 P0-1 undo coalescing,
//! plus i18n/prefs initialization and localized label helpers for `WorkbenchState`.

use crate::state::WorkbenchState;
use crate::state_types::TextCursorState;
use crate::v4_text_cursor::{
    backspace_at_cursor, insert_text_at_cursor, IME_DEDUP_WINDOW, MAX_TEXT_UNDO_STEPS,
};
use std::path::Path;
use std::time::Instant;
use vcue_audio::AudioSinkBackend;
use vcue_core::update_line_text_safely;
use vcue_gui_primitives::controls::TextInputTarget;
use vcue_gui_primitives::i18n::{I18n, DEFAULT_LANG};
use vcue_gui_primitives::prefs::{
    should_record_recent_path as prefs_should_record_recent_path,
    should_use_user_prefs as prefs_should_use_user_prefs, UserPrefs,
};
use vcue_model::{QualityTier, ShotTierStatus, PROJECT_V4_FILENAME};

pub(crate) fn should_use_user_prefs() -> bool {
    prefs_should_use_user_prefs()
}

pub(crate) fn should_record_recent_path(dir: &Path) -> bool {
    prefs_should_record_recent_path(dir)
}

pub(crate) fn init_i18n_and_prefs(dir: &Path, lang_override: Option<&str>) -> (I18n, UserPrefs) {
    let prefs = if should_use_user_prefs() {
        UserPrefs::load()
    } else {
        UserPrefs::default()
    };
    let env_lang = std::env::var("VCUE_LANG")
        .ok()
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty());
    let override_lang = lang_override
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty());
    let initial_lang = override_lang
        .or(env_lang)
        .or_else(|| {
            if should_use_user_prefs() && !prefs.lang.trim().is_empty() {
                Some(prefs.lang.clone())
            } else {
                None
            }
        })
        .unwrap_or_else(|| DEFAULT_LANG.to_string());

    let i18n = I18n::new(&initial_lang, &[dir]);
    (i18n, prefs)
}

impl WorkbenchState {
    pub fn tier_label(&self, tier: QualityTier) -> &str {
        match tier {
            QualityTier::Draft => self.i18n.t("plan.tier.draft"),
            QualityTier::Standard => self.i18n.t("plan.tier.standard"),
            QualityTier::Highlight => self.i18n.t("plan.tier.highlight"),
        }
    }

    pub fn shot_tier_badge(&self, status: ShotTierStatus) -> &str {
        match status {
            ShotTierStatus::MeetsTarget { .. } | ShotTierStatus::ExceedsTarget { .. } => {
                self.i18n.t("plan.badge.ready")
            }
            ShotTierStatus::BelowTarget { .. } => self.i18n.t("plan.badge.below_target"),
            ShotTierStatus::MockOnly { .. } => self.i18n.t("plan.badge.mock_only"),
            ShotTierStatus::SeamFailed { .. } => self.i18n.t("plan.badge.seam_failed"),
            ShotTierStatus::MissingTake => self.i18n.t("plan.badge.missing_take"),
        }
    }

    pub fn localized_impact_summary(&self) -> String {
        let imp = &self.change_impact;
        if imp.stale_shot_count > 0 || imp.stale_line_count > 0 {
            let s = imp.stale_shot_count.to_string();
            let l = imp.stale_line_count.to_string();
            self.i18n
                .tf("plan.impact_stale", &[("shots", &s), ("lines", &l)])
        } else if imp.indeterminate_shot_count > 0 {
            let s = imp.indeterminate_shot_count.to_string();
            self.i18n
                .tf("plan.impact_indeterminate", &[("shots", &s)])
        } else {
            self.i18n.t("plan.impact_fresh").to_string()
        }
    }

    pub fn audio_output_status(&self) -> &str {
        let st = self.audio_player.state();
        if st.backend == AudioSinkBackend::NullHeadless {
            self.i18n.t("audio.output_headless")
        } else if self.audio_muted || st.muted {
            self.i18n.t("audio.output_muted_short")
        } else {
            self.i18n.t("audio.output_on_short")
        }
    }

    /// Return recent projects that still exist on disk with a `vcue_project.json`.
    pub fn valid_recent_projects(&self) -> Vec<(usize, &str)> {
        self.prefs
            .recent_projects
            .iter()
            .enumerate()
            .filter(|(_, p)| Path::new(p).join(PROJECT_V4_FILENAME).is_file())
            .map(|(idx, p)| (idx, p.as_str()))
            .collect()
    }

    /// Translate core `v4_impact` Korean reason strings for non-Korean UI locales
    /// without altering `vcue-model` contracts.
    pub fn localize_impact_reason(&self, raw: &str) -> String {
        if self.i18n.active_code() == "ko" {
            return raw.to_string();
        }
        let prefixes: [(&str, &str); 26] = [
            ("대사 음성 누락: ", "Missing dialogue audio: "),
            (
                "대사 텍스트 변경으로 음성 갱신 필요: ",
                "Dialogue text edited (voice refresh needed): ",
            ),
            ("파일 누락: 테이크 영상 ", "Missing take video: "),
            ("파일 누락: 대사 오디오 ", "Missing dialogue audio file: "),
            ("파일 누락: 시트 이미지 ", "Missing character sheet image: "),
            ("파일 누락: BGM 오디오 ", "Missing BGM audio file: "),
            ("파일 누락: 수리 입력 참조 ", "Missing repair input: "),
            ("파일 누락: ", "Missing file: "),
            ("영상 파일 디스크 해시 변경됨: ", "Take video modified on disk: "),
            ("디스크 파일 변경됨: 대사 오디오 ", "Dialogue audio modified on disk: "),
            ("디스크 파일 변경됨: 시트 이미지 ", "Sheet image modified on disk: "),
            ("디스크 파일 변경됨: BGM 오디오 ", "BGM audio modified on disk: "),
            ("디스크 파일 변경됨: 수리 입력 참조 ", "Repair input modified on disk: "),
            ("디스크 파일 변경됨: ", "File modified on disk: "),
            ("파일 읽기 오류: 테이크 영상 ", "Read error on take video: "),
            ("파일 읽기 오류: 대사 오디오 ", "Read error on dialogue audio: "),
            ("파일 읽기 오류: 시트 이미지 ", "Read error on sheet image: "),
            ("파일 읽기 오류: BGM 오디오 ", "Read error on BGM audio: "),
            ("파일 읽기 오류: 수리 입력 참조 ", "Read error on repair input: "),
            ("파일 읽기 오류: ", "File read error: "),
            ("대사 오디오 해시 변경됨: ", "Dialogue audio updated: "),
            ("대사 오디오 추가 또는 변경됨: ", "Dialogue audio added/updated: "),
            ("시트 이미지 해시 변경됨: ", "Sheet image updated: "),
            ("시트 이미지 추가 또는 변경됨: ", "Sheet image added/updated: "),
            ("BGM 오디오 해시 변경됨: ", "BGM audio updated: "),
            ("이전 입력 참조 변경 또는 제거됨: ", "Previous input changed or removed: "),
        ];
        for (ko_pfx, en_pfx) in prefixes {
            if let Some(rest) = raw.strip_prefix(ko_pfx) {
                return format!("{en_pfx}{rest}");
            }
        }
        raw.to_string()
    }

    pub fn is_text_input_active(&self) -> bool {
        self.focused_text_input.is_some() || self.ime_preedit.is_some()
    }

    fn mark_text_dirty(&mut self) {
        self.dirty = true;
        if !self.is_demo && self.project_loaded {
            self.refresh_auto_saved_note();
        }
    }

    pub(crate) fn action_focus_text_input(&mut self, target: TextInputTarget) {
        // P2-2: Never focus a text input that is not rendered on screen (e.g. ReviewJumpInput
        // in expanded video mode or on a narrow window where the box did not fit).
        if self.is_video_expanded()
            && !matches!(
                target,
                TextInputTarget::RemarkInput | TextInputTarget::LicoSessionInput
            )
        {
            return;
        }
        if target == TextInputTarget::ReviewJumpInput
            && self.v0.review_jump_visible.get() == Some(false)
        {
            return;
        }
        let prev = self.focused_text_input;
        if prev.is_some_and(|cur| cur != target) {
            self.commit_active_ime_preedit_before_transition();
            self.action_blur_text_input();
        }
        self.ux_keys.hints.deactivate();
        self.ux_keys.show_shortcut_help = false;
        self.focused_text_input = Some(target);
        self.ime_preedit = None;
        self.text_edit_session_gen = None;
        if prev != Some(target) || self.text_cursor.target != Some(target) {
            self.reset_text_cursor_to_end(target);
        } else {
            self.clamp_active_text_cursor();
        }
        let label = match target {
            TextInputTarget::ActiveLineText => "Editing dialogue text (Enter/Esc to finish)",
            TextInputTarget::RepairInstruction => "Editing repair instruction (Enter/Esc to finish)",
            TextInputTarget::ShotTitle => "Editing shot title (Enter/Esc to finish)",
            TextInputTarget::ShotPrompt => "Editing visual prompt (Enter/Esc to finish)",
            TextInputTarget::LineSpeaker => "Editing speaker name (Enter/Esc to finish)",
            TextInputTarget::CharacterName => "Editing character name (Enter/Esc to finish)",
            TextInputTarget::BlenderBinPath => "Editing Blender binary path (Enter/Esc to save)",
            TextInputTarget::ReviewJumpInput => {
                "Enter global frame, shot:frame, or pasted ref (Enter to jump, Esc to cancel)"
            }
            TextInputTarget::RemarkInput => self.i18n.t("status.remark_input_hint"),
            TextInputTarget::LicoSessionInput => {
                self.remarks.show_lico_picker = false;
                self.remarks.lico_session_notice = None;
                self.remarks.lico_session_error = false;
                "Editing Lico target session name (Enter/Esc to save)"
            }
            TextInputTarget::ObjectName => "Editing object name (Enter/Esc to finish)",
            TextInputTarget::ObjectNotes => "Editing object notes (Enter/Esc to finish)",
            TextInputTarget::ObjectPrompt => "Editing object generation prompt (Enter/Esc to finish)",
        };
        if target != TextInputTarget::LicoSessionInput
            && (self.remarks.lico_session_notice.is_some()
                || self.async_ui.lico_verify_worker.is_busy())
        {
            if let Some(ref notice) = self.remarks.lico_session_notice {
                self.status_line = notice.clone();
            }
            return;
        }
        self.status_line = label.to_string();
    }

    pub(crate) fn action_blur_text_input(&mut self) {
        let had_fresh_pre_blur_suppress = self.text_cursor.suppressed_ime_pending_blur_refresh
            && self
                .text_cursor
                .suppressed_ime_commit
                .as_ref()
                .is_some_and(|(_, at)| at.elapsed() <= IME_DEDUP_WINDOW);
        self.text_cursor.suppressed_ime_pending_blur_refresh = false;
        let committed_in_blur = self.action_blur_text_input_inner();
        // Refresh the IME dedup window AFTER any synchronous disk save finishes ONLY when
        // `suppressed_ime_commit` was armed by THIS blur transition (never revive a stale or
        // expired entry from an earlier edit).
        if committed_in_blur || had_fresh_pre_blur_suppress {
            if let Some((_, ref mut at)) = self.text_cursor.suppressed_ime_commit {
                *at = Instant::now();
            }
            self.text_cursor.suppressed_ime_pending_blur_refresh = false;
        } else if self
            .text_cursor
            .suppressed_ime_commit
            .as_ref()
            .is_some_and(|(_, at)| at.elapsed() > IME_DEDUP_WINDOW)
        {
            self.text_cursor.clear_suppressed_ime_commit();
        }
    }

    fn action_blur_text_input_inner(&mut self) -> bool {
        let committed_preedit = self.commit_active_ime_preedit_before_transition();
        let was = self.focused_text_input.take();
        self.ime_preedit = None;
        self.text_edit_session_gen = None;
        self.text_cursor.reset_active();
        if was == Some(TextInputTarget::BlenderBinPath) {
            self.action_save_blender_bin_path();
            return committed_preedit;
        }
        if was == Some(TextInputTarget::LicoSessionInput) {
            self.action_save_lico_session();
            return committed_preedit;
        }
        if matches!(
            was,
            Some(TextInputTarget::ReviewJumpInput | TextInputTarget::RemarkInput)
        ) {
            if !self.is_demo && self.project_loaded && self.dirty {
                let _ = self.persist_workspace_or_defer();
                self.refresh_change_impact_async();
            }
            return committed_preedit;
        }
        if was.is_some() && !self.is_demo && self.project_loaded && self.dirty {
            match self.persist_workspace_or_defer() {
                Ok(crate::disk_watch::PersistOutcome::Saved) => {
                    self.dirty = false;
                    self.refresh_auto_saved_note();
                }
                Ok(crate::disk_watch::PersistOutcome::DeferredWaitingLock) => {
                    self.dirty = true;
                    self.refresh_auto_saved_note();
                }
                Err(_e) => {
                    self.dirty = true;
                    self.refresh_auto_saved_note();
                    return committed_preedit;
                }
            }
            self.refresh_change_impact_async();
        }
        if was.is_some() {
            self.status_line = self.i18n.t("status.text_done").to_string();
        }
        committed_preedit
    }

    fn ensure_text_edit_undo(&mut self, label: String) {
        if self.text_edit_session_gen != Some(self.project_mutation_gen) {
            let prev = self.project.clone();
            self.history.push_undo(label, prev);
            self.text_edit_session_gen = Some(self.project_mutation_gen);
        }
    }

    pub(crate) fn current_entity_id_for_target(&self, target: TextInputTarget) -> Option<String> {
        match target {
            TextInputTarget::ActiveLineText | TextInputTarget::LineSpeaker => {
                self.project.lines.get(self.selected_line).map(|l| l.id.clone())
            }
            TextInputTarget::ShotTitle | TextInputTarget::ShotPrompt => {
                self.project.chapter.shot_ids.get(self.selected_shot).cloned()
            }
            TextInputTarget::CharacterName => {
                self.project.sheets.get(self.selected_sheet).map(|sh| sh.id.clone())
            }
            TextInputTarget::ObjectName
            | TextInputTarget::ObjectNotes
            | TextInputTarget::ObjectPrompt => {
                self.project.objects.get(self.objects_ui.selected_idx).map(|o| o.id.clone())
            }
            _ => None,
        }
    }

    pub(crate) fn resolved_entity_id_for_target(&self, target: TextInputTarget) -> Option<String> {
        if self.focused_text_input == Some(target) && self.text_cursor.target == Some(target) {
            return self.text_cursor.entity_id.clone();
        }
        self.current_entity_id_for_target(target)
    }

    pub(crate) fn is_editing_entity(
        &self,
        target: TextInputTarget,
        entity_id: &str,
        fallback_selected: bool,
    ) -> bool {
        if self.focused_text_input != Some(target) {
            return false;
        }
        match self.text_cursor.entity_id.as_deref() {
            Some(bound) => bound == entity_id,
            None => fallback_selected,
        }
    }

    pub(crate) fn active_text_for_target(&self, target: TextInputTarget) -> Option<String> {
        match target {
            TextInputTarget::ActiveLineText => {
                let lid = self.resolved_entity_id_for_target(target)?;
                self.project.lines.iter().find(|l| l.id == lid).map(|l| l.text.clone())
            }
            TextInputTarget::LineSpeaker => {
                let lid = self.resolved_entity_id_for_target(target)?;
                self.project.lines.iter().find(|l| l.id == lid).map(|l| l.speaker.clone())
            }
            TextInputTarget::ShotTitle => {
                let sid = self.resolved_entity_id_for_target(target)?;
                self.project.shot(&sid).map(|s| s.title.clone())
            }
            TextInputTarget::ShotPrompt => {
                let sid = self.resolved_entity_id_for_target(target)?;
                self.project.shot(&sid).map(|s| s.direction.clone())
            }
            TextInputTarget::CharacterName => {
                let sid = self.resolved_entity_id_for_target(target)?;
                self.project.sheets.iter().find(|sh| sh.id == sid).map(|sh| sh.character_id.clone())
            }
            TextInputTarget::RepairInstruction => Some(self.repair_instruction.clone()),
            TextInputTarget::BlenderBinPath => Some(self.blocking_ui.blender_bin_input.clone()),
            TextInputTarget::ReviewJumpInput => Some(self.review.review_jump_input.clone()),
            TextInputTarget::RemarkInput => Some(self.remarks.input_text.clone()),
            TextInputTarget::LicoSessionInput => Some(self.remarks.lico_session_input.clone()),
            TextInputTarget::ObjectName => {
                let oid = self.resolved_entity_id_for_target(target)?;
                self.project.object(&oid).map(|o| o.name.clone())
            }
            TextInputTarget::ObjectNotes => {
                let oid = self.resolved_entity_id_for_target(target)?;
                self.project.object(&oid).map(|o| o.description.clone())
            }
            TextInputTarget::ObjectPrompt => {
                let oid = self.resolved_entity_id_for_target(target)?;
                self.project.object(&oid).map(|o| o.prompt.clone())
            }
        }
    }

    pub(crate) fn apply_text_edit_on_target(
        &mut self,
        target: TextInputTarget,
        edit_fn: impl FnOnce(&mut String, &mut TextCursorState) -> bool,
    ) -> bool {
        let Some(prev_text) = self.active_text_for_target(target) else {
            return false;
        };
        let mut next_text = prev_text.clone();
        let prev_pos = self.text_cursor.byte_pos;
        let prev_anc = self.text_cursor.anchor;
        let mut next_cursor = self.text_cursor.clone();
        next_cursor.target = Some(target);
        if !edit_fn(&mut next_text, &mut next_cursor) {
            return false;
        }
        if next_text != prev_text {
            if next_cursor.text_undo.len() >= MAX_TEXT_UNDO_STEPS {
                next_cursor.text_undo.remove(0);
            }
            next_cursor.text_undo.push((prev_text, prev_pos, prev_anc));
            next_cursor.text_redo.clear();
        }
        self.text_cursor = next_cursor;
        self.write_text_for_target(target, next_text);
        true
    }

    pub(crate) fn set_text_for_target_without_text_undo(
        &mut self,
        target: TextInputTarget,
        next_text: String,
        pos: usize,
        anc: Option<usize>,
    ) {
        self.write_text_for_target(target, next_text.clone());
        self.text_cursor.target = Some(target);
        self.text_cursor.byte_pos = pos;
        self.text_cursor.anchor = anc;
        self.text_cursor.affinity_before = false;
        self.text_cursor.preferred_col = None;
        self.text_cursor.preferred_x = None;
        crate::v4_text_cursor::clamp_cursor_to_text(&mut self.text_cursor, &next_text);
    }

    fn write_text_for_target(&mut self, target: TextInputTarget, next_text: String) {
        match target {
            TextInputTarget::ActiveLineText => {
                if let Some(lid) = self.resolved_entity_id_for_target(target) {
                    if self.project.lines.iter().any(|l| l.id == lid) {
                        self.ensure_text_edit_undo(format!("Edit line: {lid}"));
                        let mut cleared_tts = false;
                        if let Some(line) = self.project.lines.iter_mut().find(|l| l.id == lid) {
                            let had_tts = line.tts_text.is_some();
                            if update_line_text_safely(line, next_text) {
                                cleared_tts = had_tts;
                                self.mark_text_dirty();
                            }
                        }
                        self.refresh_change_impact_async();
                        if cleared_tts {
                            self.status_line = self.i18n.t("status.tts_cleared").to_string();
                        }
                    }
                }
            }
            TextInputTarget::LineSpeaker => {
                if let Some(lid) = self.resolved_entity_id_for_target(target) {
                    if self.project.lines.iter().any(|l| l.id == lid) {
                        self.ensure_text_edit_undo(format!("Edit speaker: {lid}"));
                        if let Some(line) = self.project.lines.iter_mut().find(|l| l.id == lid) {
                            line.speaker = next_text;
                            self.mark_text_dirty();
                        }
                    }
                }
            }
            TextInputTarget::ShotTitle => {
                if let Some(sid) = self.resolved_entity_id_for_target(target) {
                    if self.project.shot(&sid).is_some() {
                        self.ensure_text_edit_undo(format!("Edit shot title: {sid}"));
                        if let Some(shot) = self.project.shot_mut(&sid) {
                            shot.title = next_text;
                            self.mark_text_dirty();
                        }
                    }
                }
            }
            TextInputTarget::ShotPrompt => {
                if let Some(sid) = self.resolved_entity_id_for_target(target) {
                    if self.project.shot(&sid).is_some() {
                        self.ensure_text_edit_undo(format!("Edit shot prompt: {sid}"));
                        if let Some(shot) = self.project.shot_mut(&sid) {
                            shot.direction = next_text;
                            self.mark_text_dirty();
                        }
                    }
                }
            }
            TextInputTarget::CharacterName => {
                if let Some(sid) = self.resolved_entity_id_for_target(target) {
                    if self.project.sheets.iter().any(|sh| sh.id == sid) {
                        self.ensure_text_edit_undo(format!("Edit character: {sid}"));
                        if let Some(sh) = self.project.sheets.iter_mut().find(|sh| sh.id == sid) {
                            sh.character_id = next_text;
                            self.mark_text_dirty();
                        }
                    }
                }
            }
            TextInputTarget::RepairInstruction => {
                self.repair_instruction = next_text;
                self.mark_text_dirty();
            }
            TextInputTarget::BlenderBinPath => {
                self.blocking_ui.blender_bin_input = next_text;
            }
            TextInputTarget::ReviewJumpInput => {
                self.review.review_jump_input = next_text;
            }
            TextInputTarget::RemarkInput => {
                self.remarks.input_text = next_text;
                if self.remarks.input_text.trim().is_empty() {
                    self.remarks.referenced_takes.clear();
                }
            }
            TextInputTarget::LicoSessionInput => {
                self.remarks.lico_session_input = next_text;
            }
            TextInputTarget::ObjectName => {
                if let Some(oid) = self.resolved_entity_id_for_target(target) {
                    if self.project.object(&oid).is_some() {
                        self.ensure_text_edit_undo(format!("Edit object name: {oid}"));
                        if let Some(o) = self.project.object_mut(&oid) {
                            o.name = next_text.clone();
                            self.objects_ui.name_buf = next_text;
                            self.mark_text_dirty();
                        }
                    }
                }
            }
            TextInputTarget::ObjectNotes => {
                if let Some(oid) = self.resolved_entity_id_for_target(target) {
                    if self.project.object(&oid).is_some() {
                        self.ensure_text_edit_undo(format!("Edit object notes: {oid}"));
                        if let Some(o) = self.project.object_mut(&oid) {
                            o.description = next_text.clone();
                            self.objects_ui.notes_buf = next_text;
                            self.mark_text_dirty();
                        }
                    }
                }
            }
            TextInputTarget::ObjectPrompt => {
                if let Some(oid) = self.resolved_entity_id_for_target(target) {
                    if self.project.object(&oid).is_some() {
                        self.ensure_text_edit_undo(format!("Edit object prompt: {oid}"));
                        if let Some(o) = self.project.object_mut(&oid) {
                            o.prompt = next_text.clone();
                            self.objects_ui.prompt_buf = next_text;
                            self.mark_text_dirty();
                        }
                    }
                }
            }
        }
    }

    pub(crate) fn action_commit_text(&mut self, text: String) {
        self.text_cursor.suppressed_ime_pending_blur_refresh = false;
        if let Some((sup, at)) = self.text_cursor.suppressed_ime_commit.take() {
            if at.elapsed() <= IME_DEDUP_WINDOW && sup == text {
                self.ime_preedit = None;
                return;
            }
        }
        self.action_commit_text_raw(text);
    }

    pub(crate) fn action_commit_text_raw(&mut self, text: String) {
        let Some(target) = self.focused_text_input else {
            return;
        };
        if text.is_empty() {
            return;
        }
        self.ime_preedit = None;
        if self.text_cursor.target != Some(target) {
            self.reset_text_cursor_to_end(target);
        }
        let inserted = crate::v4_text_cursor::sanitize_pasted_text(
            &text,
            crate::v4_text_cursor::is_multiline_target(target),
        );
        if inserted.is_empty() {
            return;
        }
        self.apply_text_edit_on_target(target, |s, cur| insert_text_at_cursor(s, cur, &inserted));
    }

    pub(crate) fn action_backspace_text(&mut self) {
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
        self.apply_text_edit_on_target(target, backspace_at_cursor);
    }
}
