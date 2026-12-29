//! Pre-GPU 3-tier quality workflow, batch production passes, 4-view sheet synthesis,
//! synthetic voice/BGM generation, DSP baseline pre-filter screening, and speaker mute control.

use crate::state::WorkbenchState;
use crate::workspace::{
    analyze_line_wav_streaming, build_line_audio_cache, prefilter_tier_from_quality,
    run_bgm_prefilter_cache, run_line_prefilter_cache, synthesize_mock_bgm_wav,
    synthesize_mock_voice_wav,
};
use std::collections::{BTreeMap, BTreeSet};
use vcue_audio::{
    AudioPrefilterEvaluator, AudioPrefilterThresholds, DspBaselineEvaluator, PrefilterTargetKind,
};
use vcue_core::{
    assign_line_to_shot, line_assigned_shot_id, next_free_line_offset_frames, set_shot_line_offset,
    unassign_line_from_shot, validate_shot_ready_for_video_tier,
};
use vcue_job::{plan_production_phase, ModelStage, ProductionPhase};
use vcue_model::{sha256_bytes, FileRef, QualityTier, ShotTierStatus};
use vcue_splice::{synthesize_four_view_sheet_pngs, SynthTierStyle};

fn tier_from_code(code: u8) -> QualityTier {
    match code {
        0 => QualityTier::Draft,
        1 => QualityTier::Standard,
        _ => QualityTier::Highlight,
    }
}

pub(crate) fn synth_style(tier: QualityTier) -> SynthTierStyle {
    match tier {
        QualityTier::Draft => SynthTierStyle::Draft,
        QualityTier::Standard => SynthTierStyle::Standard,
        QualityTier::Highlight => SynthTierStyle::Highlight,
    }
}

pub(crate) fn seed_for_tag(tag: &str) -> u64 {
    let hex = sha256_bytes(tag.as_bytes());
    u64::from_str_radix(&hex[..12], 16).unwrap_or(1001)
}

impl WorkbenchState {
    pub(crate) fn action_toggle_line_shot_assignment(&mut self, line_idx: usize) {
        let Some(line) = self.project.lines.get(line_idx).cloned() else {
            self.status_line = "배정할 대사를 찾을 수 없습니다".to_string();
            return;
        };
        let Some(shot) = self.current_shot().cloned() else {
            self.status_line = "대사를 배정할 샷이 선택되지 않았습니다".to_string();
            return;
        };
        let already_in_shot = shot.lines.iter().any(|r| r.line_id == line.id);
        let prev = self.project.clone();
        if already_in_shot {
            match unassign_line_from_shot(&mut self.project, &shot.id, &line.id) {
                Ok(true) => {
                    self.history.push_undo(
                        format!("대사 샷 배정 해제: {} <- {}", line.id, shot.id),
                        prev,
                    );
                    self.note_non_text_mutation();
                    self.dirty = true;
                    let _ = self.persist_workspace();
                    self.refresh_change_impact_async();
                    self.refresh_shot_audio_player();
                    self.status_line = format!(
                        "Unassigned line '{}' from shot '{}'",
                        line.id, shot.title
                    );
                }
                Ok(false) => {}
                Err(e) => self.status_line = format!("Failed to unassign line: {e}"),
            }
        } else {
            if let Some(other_shot) = line_assigned_shot_id(&self.project, &line.id) {
                self.status_line = format!(
                    "Line '{}' is already assigned to another shot ('{}'). Unassign it there first",
                    line.id, other_shot
                );
                return;
            }
            let offset =
                next_free_line_offset_frames(&self.workspace_dir, &self.project, &shot.id);
            match assign_line_to_shot(&mut self.project, &shot.id, &line.id, offset) {
                Ok(true) => {
                    self.history.push_undo(
                        format!("대사 샷 배정: {} -> {} (+{}f)", line.id, shot.id, offset),
                        prev,
                    );
                    self.note_non_text_mutation();
                    self.dirty = true;
                    let _ = self.persist_workspace();
                    self.refresh_change_impact_async();
                    self.refresh_shot_audio_player();
                    if offset >= shot.duration_frames {
                        self.status_line = format!(
                            "경고: 대사 '{}'을(를) 샷 '{}'에 배정했지만 시작 위치(+{}f)가 샷 길이({}f)를 초과합니다",
                            line.id, shot.title, offset, shot.duration_frames
                        );
                    } else {
                        self.status_line = format!(
                            "대사 '{}'을(를) 샷 '{}'에 배정했습니다 (시작: #{}f)",
                            line.id, shot.title, offset
                        );
                    }
                }
                Ok(false) => {}
                Err(e) => self.status_line = format!("대사 샷 배정 실패: {e}"),
            }
        }
    }

    pub(crate) fn action_nudge_shot_line_offset(&mut self, line_idx: usize, delta_frames: i32) {
        let Some(line) = self.project.lines.get(line_idx).cloned() else {
            self.status_line = "시작 위치를 조절할 대사를 찾을 수 없습니다".to_string();
            return;
        };
        let Some(shot) = self.current_shot().cloned() else {
            self.status_line = "선택된 샷이 없습니다".to_string();
            return;
        };
        let Some(cur_offset) = shot
            .lines
            .iter()
            .find(|r| r.line_id == line.id)
            .map(|r| r.offset_frames)
        else {
            self.status_line = format!(
                "대사 '{}'는 현재 샷('{}')에 배정되어 있지 않습니다",
                line.id, shot.title
            );
            return;
        };
        let new_offset =
            (cur_offset as i64 + delta_frames as i64).clamp(0, shot.duration_frames as i64) as u32;
        if new_offset == cur_offset {
            self.status_line = format!("대사 '{}' 시작 위치: #{}f (변경 없음)", line.id, cur_offset);
            return;
        }
        let prev = self.project.clone();
        match set_shot_line_offset(&mut self.project, &shot.id, &line.id, new_offset) {
            Ok(true) => {
                self.history.push_undo(
                    format!("대사 시작 위치 조절: {} (#{}f)", line.id, new_offset),
                    prev,
                );
                self.note_non_text_mutation();
                self.dirty = true;
                let _ = self.persist_workspace();
                self.refresh_change_impact_async();
                self.refresh_shot_audio_player();
                self.status_line = format!(
                    "대사 '{}' 시작 위치 조절: #{}f -> #{}f",
                    line.id, cur_offset, new_offset
                );
            }
            Ok(false) => {}
            Err(e) => self.status_line = format!("대사 시작 위치 조절 실패: {e}"),
        }
    }

    pub(crate) fn action_set_shot_tier(&mut self, shot_idx: usize, tier_code: u8) {
        let Some(shot_id) = self.project.chapter.shot_ids.get(shot_idx).cloned() else {
            return;
        };
        let tier = tier_from_code(tier_code);
        let Some(current) = self.project.shot(&shot_id) else {
            return;
        };
        if current.quality_tier == tier {
            self.status_line = format!("샷 '{}' 등급은 이미 {}입니다", current.title, tier.label_ko());
            return;
        }
        let title = current.title.clone();
        self.history.push_undo(
            format!("샷 등급 변경: {title} -> {}", tier.label_ko()),
            self.project.clone(),
        );
        if let Some(shot) = self.project.shot_mut(&shot_id) {
            shot.quality_tier = tier;
        }
        self.history.tag_last_undo_created_media(&self.project);
        self.note_non_text_mutation();
        self.refresh_tier_summary();
        self.dirty = true;
        let _ = self.persist_workspace();
        self.refresh_change_impact_async();
        self.status_line = format!("샷 '{}' 목표 등급 변경: {}", title, tier.label_ko());
    }

    pub(crate) fn action_cycle_shot_tier(&mut self, shot_idx: usize) {
        let Some(shot_id) = self.project.chapter.shot_ids.get(shot_idx).cloned() else {
            return;
        };
        let Some(next) = self.project.shot(&shot_id).map(|s| s.quality_tier.next()) else {
            return;
        };
        let code = match next {
            QualityTier::Draft => 0,
            QualityTier::Standard => 1,
            QualityTier::Highlight => 2,
        };
        self.action_set_shot_tier(shot_idx, code);
    }

    pub(crate) fn action_run_batch_phase(&mut self, phase_code: u8) {
        if !self.project_loaded {
            self.status_line = "실행할 프로젝트가 없습니다".to_string();
            return;
        }
        let phase = match phase_code {
            0 => ProductionPhase::DraftPass,
            1 => ProductionPhase::StandardFillPass,
            _ => ProductionPhase::HighlightHeroPass,
        };
        let plan = plan_production_phase(&self.project, &self.model_catalog, phase);
        if plan.jobs.is_empty() {
            self.refresh_tier_summary();
            let has_mock_only = self
                .tier_summary
                .per_shot
                .iter()
                .any(|a| matches!(a.status, ShotTierStatus::MockOnly { .. }));
            if has_mock_only {
                self.status_line = format!(
                    "(Mock) {}: mock takes only - real model render required",
                    phase.label_ko()
                );
            } else if self.tier_summary.ready_shots == self.project.chapter.shot_ids.len()
                && !self.project.chapter.shot_ids.is_empty()
            {
                self.status_line = format!("{}: all targets ready", phase.label_ko());
            } else {
                self.status_line = format!(
                    "(Mock) {}: no additional mock targets (real render needed)",
                    phase.label_ko()
                );
            }
            return;
        }

        let mut blocked_reasons = Vec::new();
        for job in &plan.jobs {
            if job.stage == ModelStage::VideoShot {
                if let Some(ref sid) = job.shot_id {
                    if let Some(shot) = self.project.shot(sid) {
                        if let Err(e) = validate_shot_ready_for_video_tier(shot, job.tier) {
                            blocked_reasons.push(e);
                        }
                    }
                }
            }
        }
        if !blocked_reasons.is_empty() {
            self.status_line = format!(
                "Batch {} blocked: {}",
                phase.label_ko(),
                blocked_reasons.join("; ")
            );
            return;
        }

        self.history
            .push_undo(format!("배치 실행: {}", phase.label_ko()), self.project.clone());

        let mut created_videos = 0usize;
        let mut created_voices = 0usize;
        let mut created_sheets = 0usize;
        let mut created_keyframes = 0usize;

        for job in &plan.jobs {
            match job.stage {
                ModelStage::TtsVoice => {
                    if let Some(ref lid) = job.line_id {
                        if let Some(idx) = self.project.lines.iter().position(|l| &l.id == lid) {
                            if self.synthesize_voice_for_line_inner(idx).is_ok() {
                                created_voices += 1;
                            }
                        }
                    }
                }
                ModelStage::CharacterSheet4View => {
                    if let Some(ref sid) = job.sheet_id {
                        if let Some(idx) = self.project.sheets.iter().position(|s| &s.id == sid) {
                            if self.synthesize_sheet_inner(idx, job.tier).is_ok() {
                                created_sheets += 1;
                            }
                        }
                    }
                }
                ModelStage::ShotKeyframe => {
                    if let Some(ref sid) = job.shot_id {
                        if self.synthesize_keyframe_inner(sid, job.tier).is_ok() {
                            created_keyframes += 1;
                        }
                    }
                }
                ModelStage::VideoShot => {
                    if let Some(ref sid) = job.shot_id {
                        if self.synthesize_shot_take_inner(sid, job.tier).is_ok() {
                            created_videos += 1;
                        }
                    }
                }
                _ => {}
            }
        }

        self.history.tag_last_undo_created_media(&self.project);
        self.note_non_text_mutation();
        self.refresh_tier_summary();
        self.refresh_selected_sheet_views();
        if let Some(shot) = self.current_shot().cloned() {
            self.compare_take_id = shot.selected_take_id;
        }
        self.ensure_proxy_frame_sync(self.playhead_frame);
        self.refresh_shot_audio_player();
        self.dirty = true;
        let _ = self.persist_workspace();
        self.refresh_change_impact_async();

        let prefix = if self.is_demo { "[Demo] " } else { "" };
        self.status_line = format!(
            "{prefix}(Mock) Batch pass complete - real render still required (video {created_videos}, voice {created_voices}, sheets {created_sheets}, keyframes {created_keyframes})"
        );
    }

    pub(crate) fn action_generate_sheet_mock(&mut self, sheet_idx: usize) {
        if sheet_idx >= self.project.sheets.len() {
            self.status_line = "선택된 인물 시트가 없습니다".to_string();
            return;
        }
        let sid = self.project.sheets[sheet_idx].id.clone();
        self.history
            .push_undo(format!("(목업) 4방향 시트 생성: {sid}"), self.project.clone());
        let tier = self
            .current_shot()
            .map(|s| s.quality_tier)
            .unwrap_or(QualityTier::Standard);
        match self.synthesize_sheet_inner(sheet_idx, tier) {
            Ok(updated_id) => {
                self.note_non_text_mutation();
                if let Some(pos) = self.project.sheets.iter().position(|s| s.id == updated_id) {
                    self.selected_sheet = pos;
                }
                self.refresh_selected_sheet_views();
                self.dirty = true;
                let _ = self.persist_workspace();
                self.status_line = format!(
                    "(Mock) Generated 4-view sheet '{updated_id}' (Front/Left/Right/Back PNG)"
                );
            }
            Err(e) => self.status_line = format!("Sheet generation failed: {e}"),
        }
    }

    pub(crate) fn action_generate_voice_mock(&mut self, line_idx: usize) {
        if line_idx >= self.project.lines.len() {
            self.status_line = "No dialogue line selected".to_string();
            return;
        }
        if self.project.lines[line_idx].subtitle_only {
            self.status_line = self.i18n.t("audio.subtitle_only_hint").to_string();
            return;
        }
        let lid = self.project.lines[line_idx].id.clone();
        self.history
            .push_undo(format!("(Mock) Generate voice: {lid}"), self.project.clone());
        match self.synthesize_voice_for_line_inner(line_idx) {
            Ok(score_note) => {
                self.note_non_text_mutation();
                self.refresh_shot_audio_player();
                self.dirty = true;
                let _ = self.persist_workspace();
                self.refresh_change_impact_async();
                self.status_line = format!("(Mock) Generated voice ({lid}): {score_note}");
            }
            Err(e) => self.status_line = format!("Voice generation failed: {e}"),
        }
    }

    pub(crate) fn action_generate_bgm_mock(&mut self) {
        if !self.project_loaded {
            self.status_line = "프로젝트가 로드되지 않았습니다".to_string();
            return;
        }
        if self.project.chapter.bgm_regions.is_empty() {
            self.status_line = "등록된 배경음 구간이 없습니다".to_string();
            return;
        }
        self.history
            .push_undo("모의 배경음 생성".to_string(), self.project.clone());

        let mut unique_paths = BTreeSet::new();
        for reg in &self.project.chapter.bgm_regions {
            unique_paths.insert(reg.audio.path.clone());
        }

        let mut generated = 0usize;
        if !self.is_demo {
            let mut replacement_refs: BTreeMap<String, FileRef> = BTreeMap::new();
            for orig_rel_path in &unique_paths {
                let (seq, new_rel_path, abs_path) = loop {
                    let seq = self.history.allocate_asset_seq();
                    let rel = format!("audio/mock/bgm_{seq:04}.wav");
                    let abs = self.workspace_dir.join(&rel);
                    if !abs.exists() {
                        break (seq, rel, abs);
                    }
                };
                let seed = seed_for_tag(&format!("{orig_rel_path}:{seq}"));
                if synthesize_mock_bgm_wav(&abs_path, seed).is_ok() {
                    if let Ok(fref) = FileRef::from_file(&abs_path, new_rel_path) {
                        replacement_refs.insert(orig_rel_path.clone(), fref);
                        generated += 1;
                    }
                }
            }
            for reg in &mut self.project.chapter.bgm_regions {
                if let Some(fref) = replacement_refs.get(&reg.audio.path) {
                    reg.audio = fref.clone();
                }
            }
            self.bgm_prefilter_cache = run_bgm_prefilter_cache(&self.workspace_dir, &self.project);
            self.refresh_shot_audio_player();
        } else {
            generated = unique_paths.len();
        }

        self.note_non_text_mutation();
        self.dirty = true;
        let _ = self.persist_workspace();
        self.refresh_change_impact_async();
        let passed = self
            .bgm_prefilter_cache
            .values()
            .filter(|r| r.passed)
            .count();
        self.status_line = format!(
            "(Mock) Generated BGM ({generated} track(s), prefilter passed {passed})"
        );
    }

    pub(crate) fn action_run_audio_prefilter(&mut self) {
        if !self.project_loaded {
            self.status_line = "No loaded project for audio prefilter".to_string();
            return;
        }
        if self.is_demo {
            self.status_line =
                "[Demo] Run audio prefilter on a real workspace with WAV files".to_string();
            return;
        }
        self.line_audio_cache = build_line_audio_cache(&self.workspace_dir, &self.project);
        self.prefilter_cache = run_line_prefilter_cache(&self.workspace_dir, &self.project);
        self.bgm_prefilter_cache = run_bgm_prefilter_cache(&self.workspace_dir, &self.project);

        let passed = self.prefilter_cache.values().filter(|r| r.passed).count();
        let failed = self.prefilter_cache.values().filter(|r| !r.passed).count();
        let voiced_total = self
            .project
            .lines
            .iter()
            .filter(|l| !l.subtitle_only)
            .count();
        let missing = voiced_total.saturating_sub(self.prefilter_cache.len());
        self.status_line = format!(
            "Audio prefilter complete: {passed} passed / {failed} review / {missing} missing"
        );
    }

    pub(crate) fn action_toggle_audio_output(&mut self) {
        self.audio_muted = !self.audio_muted;
        self.audio_player.set_muted(self.audio_muted);
        if !self.audio_muted && self.playing && !self.is_demo && self.project_loaded {
            match self.seam_loop {
                crate::state::SeamLoopMode::Before { start, end }
                | crate::state::SeamLoopMode::After { start, end } => {
                    if self.async_ui.audio_player_dirty
                        || !self.audio_player.has_loaded_audio()
                        || self.v0.chapter_audio_loaded
                    {
                        self.refresh_shot_audio_player();
                    }
                    let _ = self
                        .audio_player
                        .play_loop_frames(start, end.saturating_add(1));
                }
                crate::state::SeamLoopMode::None => {
                    self.ensure_and_play_active_review_audio();
                }
            }
        }
        let st = self.audio_output_status().to_string();
        self.status_line = self.i18n.tf("audio.speaker_btn", &[("state", &st)]);
    }

    fn synthesize_sheet_inner(
        &mut self,
        sheet_idx: usize,
        tier: QualityTier,
    ) -> Result<String, String> {
        let sheet = self
            .project
            .sheets
            .get(sheet_idx)
            .cloned()
            .ok_or_else(|| "시트 인덱스 범위 초과".to_string())?;
        let seq = self.history.allocate_asset_seq();
        let stem = format!("{}_mock_{seq:04}", sheet.id);
        let seed = seed_for_tag(&format!(
            "{}:{}:{}:{seq}",
            sheet.id, sheet.character_id, sheet.outfit
        ));

        let new_views = if self.is_demo {
            let mut v = sheet.views.clone();
            let mk = |angle: &str| FileRef {
                path: format!("sheets/mock/{stem}_{angle}.png"),
                sha256: sha256_bytes(format!("{stem}:{angle}:{seed}").as_bytes()),
            };
            v.front = Some(mk("front"));
            v.left = Some(mk("left"));
            v.right = Some(mk("right"));
            v.back = Some(mk("back"));
            v
        } else {
            let sheets_dir = self.workspace_dir.join("sheets").join("mock");
            let paths =
                synthesize_four_view_sheet_pngs(&sheets_dir, &stem, seed, synth_style(tier))
                    .map_err(|e| format!("{e}"))?;
            let mk_ref = |abs: &std::path::Path, angle: &str| -> Result<FileRef, String> {
                let rel = format!("sheets/mock/{stem}_{angle}.png");
                FileRef::from_file(abs, rel).map_err(|e| format!("{e}"))
            };
            vcue_model::FourViews {
                face: sheet.views.face.clone(),
                front: Some(mk_ref(&paths.front, "front")?),
                left: Some(mk_ref(&paths.left, "left")?),
                right: Some(mk_ref(&paths.right, "right")?),
                back: Some(mk_ref(&paths.back, "back")?),
            }
        };

        self.project
            .update_sheet_preserving_locked(&sheet.id, new_views, sheet.forbid.clone(), None)
            .map_err(|e| format!("{e}"))
    }

    fn synthesize_voice_for_line_inner(&mut self, line_idx: usize) -> Result<String, String> {
        let line = self
            .project
            .lines
            .get(line_idx)
            .cloned()
            .ok_or_else(|| "대사 인덱스 범위 초과".to_string())?;
        if line.subtitle_only {
            return Err("subtitle_only line does not require voice audio".to_string());
        }
        let (seq, rel_path, abs_path) = loop {
            let seq = self.history.allocate_asset_seq();
            let rel = format!("audio/mock/{}_mock_{seq:04}.wav", line.id);
            let abs = self.workspace_dir.join(&rel);
            if self.is_demo || !abs.exists() {
                break (seq, rel, abs);
            }
        };
        let seed = seed_for_tag(&format!("{}:{}:{}:{seq}", line.id, line.speaker, line.text));
        let text_sha = sha256_bytes(line.text.as_bytes());

        if self.is_demo {
            if let Some(l) = self.project.lines.get_mut(line_idx) {
                l.audio = Some(FileRef {
                    path: rel_path,
                    sha256: sha256_bytes(format!("demo_voice:{seed}").as_bytes()),
                });
                l.audio_text_sha256 = Some(text_sha);
            }
            return Ok("[데모] 음성 생성 시뮬레이션 완료".to_string());
        }

        synthesize_mock_voice_wav(&abs_path, seed, 1.8)?;
        let fref = FileRef::from_file(&abs_path, rel_path).map_err(|e| format!("{e}"))?;
        if let Some(l) = self.project.lines.get_mut(line_idx) {
            l.audio = Some(fref);
            l.audio_text_sha256 = Some(text_sha);
        }

        if let Some(preview) = analyze_line_wav_streaming(&abs_path) {
            self.line_audio_cache.insert(line.id.clone(), preview);
        }

        let tier = self
            .project
            .shots
            .iter()
            .find(|s| s.lines.iter().any(|r| r.line_id == line.id))
            .map(|s| prefilter_tier_from_quality(s.quality_tier))
            .unwrap_or(vcue_audio::PrefilterTier::Standard);
        let thresholds = AudioPrefilterThresholds::for_tier(tier, PrefilterTargetKind::VoiceLine);
        let eval = DspBaselineEvaluator::new();
        let report = eval
            .evaluate(&line.id, PrefilterTargetKind::VoiceLine, &abs_path, &thresholds)
            .map_err(|e| format!("{e}"))?;
        let summary = format!(
            "{} ({:.0}점)",
            if report.passed { "사전 검사 통과" } else { "재확인 필요" },
            report.score_0_100
        );
        self.prefilter_cache.insert(line.id.clone(), report);
        Ok(summary)
    }
}
