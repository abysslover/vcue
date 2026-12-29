//! Native IME & multi-field text input editing (`ActiveLineText`, `RepairInstruction`,
//! `ShotTitle`, `ShotPrompt`, `LineSpeaker`, `CharacterName`) with R5 P0-1 undo coalescing,
//! plus i18n/prefs initialization and localized label helpers for `WorkbenchState`.

use crate::state::WorkbenchState;
use std::path::Path;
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
            self.auto_saved_note = self.i18n.t("status.unsaved").to_string();
        }
    }

    pub(crate) fn action_focus_text_input(&mut self, target: TextInputTarget) {
        if self.focused_text_input.is_some_and(|cur| cur != target) {
            self.action_blur_text_input();
        }
        self.focused_text_input = Some(target);
        self.ime_preedit = None;
        self.text_edit_session_gen = None;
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
                self.remarks.lico_session_notice = None;
                self.remarks.lico_session_error = false;
                "Editing Lico target session name (Enter/Esc to save)"
            }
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
        let was = self.focused_text_input.take();
        self.ime_preedit = None;
        self.text_edit_session_gen = None;
        if was == Some(TextInputTarget::BlenderBinPath) {
            self.action_save_blender_bin_path();
            return;
        }
        if was == Some(TextInputTarget::LicoSessionInput) {
            self.action_save_lico_session();
            return;
        }
        if matches!(
            was,
            Some(TextInputTarget::ReviewJumpInput | TextInputTarget::RemarkInput)
        ) {
            if !self.is_demo && self.project_loaded && self.dirty {
                let _ = self.persist_workspace_or_defer();
                self.refresh_change_impact_async();
            }
            return;
        }
        if was.is_some() && !self.is_demo && self.project_loaded && self.dirty {
            match self.persist_workspace_or_defer() {
                Ok(crate::disk_watch::PersistOutcome::Saved) => {
                    self.dirty = false;
                    self.auto_saved_note = self.i18n.t("status.autosaved").to_string();
                }
                Ok(crate::disk_watch::PersistOutcome::DeferredWaitingLock) => {
                    self.dirty = true;
                    self.auto_saved_note = self.i18n.t("status.save_waiting_lock").to_string();
                }
                Err(e) => {
                    self.dirty = true;
                    self.auto_saved_note = self.i18n.t("status.unsaved").to_string();
                    self.status_line = e;
                    return;
                }
            }
            self.refresh_change_impact_async();
        }
        if was.is_some() {
            self.status_line = self.i18n.t("status.text_done").to_string();
        }
    }

    fn ensure_text_edit_undo(&mut self, label: String) {
        if self.text_edit_session_gen != Some(self.project_mutation_gen) {
            let prev = self.project.clone();
            self.history.push_undo(label, prev);
            self.text_edit_session_gen = Some(self.project_mutation_gen);
        }
    }

    pub(crate) fn action_commit_text(&mut self, text: String) {
        let Some(target) = self.focused_text_input else {
            return;
        };
        if text.is_empty() {
            return;
        }
        self.ime_preedit = None;
        match target {
            TextInputTarget::ActiveLineText => {
                if self.selected_line < self.project.lines.len() {
                    let lid = self.project.lines[self.selected_line].id.clone();
                    self.ensure_text_edit_undo(format!("Edit line: {lid}"));
                    let mut cleared_tts = false;
                    if let Some(line) = self.project.lines.get_mut(self.selected_line) {
                        let had_tts = line.tts_text.is_some();
                        let mut next_text = line.text.clone();
                        next_text.push_str(&text);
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
            TextInputTarget::LineSpeaker => {
                if self.selected_line < self.project.lines.len() {
                    let lid = self.project.lines[self.selected_line].id.clone();
                    self.ensure_text_edit_undo(format!("Edit speaker: {lid}"));
                    if let Some(line) = self.project.lines.get_mut(self.selected_line) {
                        line.speaker.push_str(&text);
                        self.mark_text_dirty();
                    }
                }
            }
            TextInputTarget::ShotTitle => {
                if let Some(sid) = self.project.chapter.shot_ids.get(self.selected_shot).cloned() {
                    self.ensure_text_edit_undo(format!("Edit shot title: {sid}"));
                    if let Some(shot) = self.project.shot_mut(&sid) {
                        shot.title.push_str(&text);
                        self.mark_text_dirty();
                    }
                }
            }
            TextInputTarget::ShotPrompt => {
                if let Some(sid) = self.project.chapter.shot_ids.get(self.selected_shot).cloned() {
                    self.ensure_text_edit_undo(format!("Edit shot prompt: {sid}"));
                    if let Some(shot) = self.project.shot_mut(&sid) {
                        shot.direction.push_str(&text);
                        self.mark_text_dirty();
                    }
                }
            }
            TextInputTarget::CharacterName => {
                if self.selected_sheet < self.project.sheets.len() {
                    let sid = self.project.sheets[self.selected_sheet].id.clone();
                    self.ensure_text_edit_undo(format!("Edit character: {sid}"));
                    if let Some(sh) = self.project.sheets.get_mut(self.selected_sheet) {
                        sh.character_id.push_str(&text);
                        self.mark_text_dirty();
                    }
                }
            }
            TextInputTarget::RepairInstruction => {
                self.repair_instruction.push_str(&text);
                self.mark_text_dirty();
            }
            TextInputTarget::BlenderBinPath => {
                self.blocking_ui.blender_bin_input.push_str(&text);
            }
            TextInputTarget::ReviewJumpInput => {
                self.review.review_jump_input.push_str(&text);
            }
            TextInputTarget::RemarkInput => {
                self.remarks.input_text.push_str(&text);
            }
            TextInputTarget::LicoSessionInput => {
                self.remarks.lico_session_input.push_str(&text);
            }
        }
    }

    pub(crate) fn action_backspace_text(&mut self) {
        let Some(target) = self.focused_text_input else {
            return;
        };
        if self.ime_preedit.is_some() {
            self.ime_preedit = None;
            return;
        }
        match target {
            TextInputTarget::ActiveLineText => {
                if self.selected_line < self.project.lines.len()
                    && !self.project.lines[self.selected_line].text.is_empty()
                {
                    let lid = self.project.lines[self.selected_line].id.clone();
                    self.ensure_text_edit_undo(format!("Edit line: {lid}"));
                    let mut cleared_tts = false;
                    if let Some(line) = self.project.lines.get_mut(self.selected_line) {
                        let had_tts = line.tts_text.is_some();
                        let mut next_text = line.text.clone();
                        next_text.pop();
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
            TextInputTarget::LineSpeaker => {
                if self.selected_line < self.project.lines.len()
                    && !self.project.lines[self.selected_line].speaker.is_empty()
                {
                    let lid = self.project.lines[self.selected_line].id.clone();
                    self.ensure_text_edit_undo(format!("Edit speaker: {lid}"));
                    if let Some(line) = self.project.lines.get_mut(self.selected_line) {
                        line.speaker.pop();
                        self.mark_text_dirty();
                    }
                }
            }
            TextInputTarget::ShotTitle => {
                if let Some(sid) = self.project.chapter.shot_ids.get(self.selected_shot).cloned() {
                    if self.project.shot(&sid).is_some_and(|s| !s.title.is_empty()) {
                        self.ensure_text_edit_undo(format!("Edit shot title: {sid}"));
                        if let Some(shot) = self.project.shot_mut(&sid) {
                            shot.title.pop();
                            self.mark_text_dirty();
                        }
                    }
                }
            }
            TextInputTarget::ShotPrompt => {
                if let Some(sid) = self.project.chapter.shot_ids.get(self.selected_shot).cloned() {
                    if self
                        .project
                        .shot(&sid)
                        .is_some_and(|s| !s.direction.is_empty())
                    {
                        self.ensure_text_edit_undo(format!("Edit shot prompt: {sid}"));
                        if let Some(shot) = self.project.shot_mut(&sid) {
                            shot.direction.pop();
                            self.mark_text_dirty();
                        }
                    }
                }
            }
            TextInputTarget::CharacterName => {
                if self.selected_sheet < self.project.sheets.len()
                    && !self.project.sheets[self.selected_sheet]
                        .character_id
                        .is_empty()
                {
                    let sid = self.project.sheets[self.selected_sheet].id.clone();
                    self.ensure_text_edit_undo(format!("Edit character: {sid}"));
                    if let Some(sh) = self.project.sheets.get_mut(self.selected_sheet) {
                        sh.character_id.pop();
                        self.mark_text_dirty();
                    }
                }
            }
            TextInputTarget::RepairInstruction => {
                self.repair_instruction.pop();
                self.mark_text_dirty();
            }
            TextInputTarget::BlenderBinPath => {
                self.blocking_ui.blender_bin_input.pop();
            }
            TextInputTarget::ReviewJumpInput => {
                self.review.review_jump_input.pop();
            }
            TextInputTarget::RemarkInput => {
                self.remarks.input_text.pop();
            }
            TextInputTarget::LicoSessionInput => {
                self.remarks.lico_session_input.pop();
            }
        }
    }
}
