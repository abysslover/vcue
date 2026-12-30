//! ProjectV4 structural validation and dynamic change-impact / stale-status analysis.
//! Derived statuses are always computed on demand and never persisted in `vcue_project.json`.

use crate::v4::{FileRef, ProjectV4, RepairAfter, Shot, Take, TakeOrigin, SCHEMA_PROJECT_V4};
use crate::v4_impact_check::{
    check_recorded_first_frame_sha_stale, check_shot_first_frame_stale, validate_shot_first_frames,
    validate_spatial_sets, DiskCheck, DiskVerifyContext,
};
use crate::ModelError;
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};

/// Dynamically computed freshness status of a take against current line audio and sheet views.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "status", rename_all = "snake_case")]
pub enum StaleStatus {
    Fresh,
    NeedsRefresh { reasons: Vec<String> },
    Indeterminate,
}

/// Dynamically computed project-wide change impact summary. Never persisted in JSON.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ChangeImpactReport {
    pub shot_statuses: BTreeMap<String, StaleStatus>,
    pub unapproved_shot_ids: Vec<String>,
    pub stale_line_count: usize,
    pub stale_shot_count: usize,
    pub indeterminate_shot_count: usize,
    pub summary_ko: String,
    #[serde(default)]
    pub missing_files: Vec<String>,
    #[serde(default)]
    pub disk_changed_files: Vec<String>,
}

impl ProjectV4 {
    /// Validates schema tag, dimensions, unique IDs, cross-references, and repair bounds.
    pub fn validate(&self) -> Result<(), ModelError> {
        if self.schema != SCHEMA_PROJECT_V4 {
            return Err(ModelError::Validation(format!(
                "invalid project schema '{}', expected '{}'",
                self.schema, SCHEMA_PROJECT_V4
            )));
        }
        if self.chapter.schema.is_empty() {
            return Err(ModelError::Validation(
                "chapter.schema must not be empty".to_string(),
            ));
        }
        if self.chapter.fps == 0 {
            return Err(ModelError::Validation("chapter.fps must be > 0".to_string()));
        }
        if self.chapter.width == 0 || self.chapter.height == 0 {
            return Err(ModelError::Validation(
                "chapter.width and chapter.height must be > 0".to_string(),
            ));
        }

        let shot_ids = collect_unique_ids(self.shots.iter().map(|s| s.id.as_str()), "shot")?;
        let line_ids = collect_unique_ids(self.lines.iter().map(|l| l.id.as_str()), "line")?;
        let take_ids = collect_unique_ids(self.takes.iter().map(|t| t.id.as_str()), "take")?;
        let repair_ids = collect_unique_ids(self.repairs.iter().map(|r| r.id.as_str()), "repair")?;
        let sheet_ids = collect_unique_ids(self.sheets.iter().map(|s| s.id.as_str()), "sheet")?;
        let _ = collect_unique_ids(
            self.chapter.bgm_regions.iter().map(|b| b.id.as_str()),
            "bgm_region",
        )?;
        let _ = collect_unique_ids(
            self.chapter.bgm_dips.iter().map(|d| d.id.as_str()),
            "bgm_dip",
        )?;
        let bgm_cand_ids = collect_unique_ids(
            self.chapter.bgm_candidates.iter().map(|c| c.id.as_str()),
            "bgm_candidate",
        )?;
        if let Some(sel_id) = self.chapter.selected_bgm_candidate_id.as_deref() {
            if !bgm_cand_ids.contains(sel_id) {
                return Err(ModelError::Validation(format!(
                    "chapter.selected_bgm_candidate_id references unknown candidate '{sel_id}'"
                )));
            }
        }

        let mut chapter_shot_seen = BTreeSet::new();
        for sid in &self.chapter.shot_ids {
            if !shot_ids.contains(sid.as_str()) {
                return Err(ModelError::Validation(format!(
                    "chapter.shot_ids references unknown shot '{sid}'"
                )));
            }
            if !chapter_shot_seen.insert(sid.as_str()) {
                return Err(ModelError::Validation(format!(
                    "duplicate shot_id '{sid}' in chapter.shot_ids"
                )));
            }
        }

        let takes_by_id: BTreeMap<&str, &Take> =
            self.takes.iter().map(|t| (t.id.as_str(), t)).collect();

        for shot in &self.shots {
            for line_ref in &shot.lines {
                if !line_ids.contains(line_ref.line_id.as_str()) {
                    return Err(ModelError::Validation(format!(
                        "shot '{}' references unknown line '{}'",
                        shot.id, line_ref.line_id
                    )));
                }
            }
            for sheet_id in &shot.sheet_ids {
                if !sheet_ids.contains(sheet_id.as_str()) {
                    return Err(ModelError::Validation(format!(
                        "shot '{}' references unknown sheet '{}'",
                        shot.id, sheet_id
                    )));
                }
            }
            if let Some(tid) = shot.selected_take_id.as_deref() {
                let take = takes_by_id.get(tid).ok_or_else(|| {
                    ModelError::Validation(format!(
                        "shot '{}' selected_take_id references unknown take '{tid}'",
                        shot.id
                    ))
                })?;
                if take.shot_id != shot.id {
                    return Err(ModelError::Validation(format!(
                        "shot '{}' selected_take_id '{tid}' belongs to shot '{}'",
                        shot.id, take.shot_id
                    )));
                }
            }
            if let Some(tid) = shot.approved_take_id.as_deref() {
                let take = takes_by_id.get(tid).ok_or_else(|| {
                    ModelError::Validation(format!(
                        "shot '{}' approved_take_id references unknown take '{tid}'",
                        shot.id
                    ))
                })?;
                if take.shot_id != shot.id {
                    return Err(ModelError::Validation(format!(
                        "shot '{}' approved_take_id '{tid}' belongs to shot '{}'",
                        shot.id, take.shot_id
                    )));
                }
            }
            validate_shot_first_frames(shot)?;
        }

        for take in &self.takes {
            if !shot_ids.contains(take.shot_id.as_str()) {
                return Err(ModelError::Validation(format!(
                    "take '{}' references unknown shot '{}'",
                    take.id, take.shot_id
                )));
            }
            if let Some(pid) = take.parent_take_id.as_deref() {
                if !take_ids.contains(pid) {
                    return Err(ModelError::Validation(format!(
                        "take '{}' parent_take_id references unknown take '{pid}'",
                        take.id
                    )));
                }
            }
            if let Some(rid) = take.repair_id.as_deref() {
                if !repair_ids.contains(rid) {
                    return Err(ModelError::Validation(format!(
                        "take '{}' repair_id references unknown repair '{rid}'",
                        take.id
                    )));
                }
            }
        }

        for repair in &self.repairs {
            let base_take = takes_by_id.get(repair.base_take_id.as_str()).ok_or_else(|| {
                ModelError::Validation(format!(
                    "repair '{}' references unknown base_take_id '{}'",
                    repair.id, repair.base_take_id
                ))
            })?;
            if repair.defect[0] >= repair.defect[1] {
                return Err(ModelError::Validation(format!(
                    "repair '{}' defect range [{}, {}) must satisfy defect[0] < defect[1]",
                    repair.id, repair.defect[0], repair.defect[1]
                )));
            }
            if repair.defect[1] > base_take.frame_count {
                return Err(ModelError::Validation(format!(
                    "repair '{}' defect end {} exceeds base take '{}' frame_count {}",
                    repair.id, repair.defect[1], base_take.id, base_take.frame_count
                )));
            }
            if repair.before_frame > repair.defect[0] {
                return Err(ModelError::Validation(format!(
                    "repair '{}' before_frame {} must be <= defect[0] {}",
                    repair.id, repair.before_frame, repair.defect[0]
                )));
            }
            if let RepairAfter::KeepAfter { frame } = repair.after {
                if frame < repair.defect[1] || frame > base_take.frame_count {
                    return Err(ModelError::Validation(format!(
                        "repair '{}' KeepAfter frame {} must be in [defect[1]={}, frame_count={}]",
                        repair.id, frame, repair.defect[1], base_take.frame_count
                    )));
                }
            }
            for cid in &repair.candidate_take_ids {
                if !take_ids.contains(cid.as_str()) {
                    return Err(ModelError::Validation(format!(
                        "repair '{}' candidate_take_ids references unknown take '{cid}'",
                        repair.id
                    )));
                }
            }
            if let Some(cid) = repair.chosen_take_id.as_deref() {
                if !take_ids.contains(cid) {
                    return Err(ModelError::Validation(format!(
                        "repair '{}' chosen_take_id references unknown take '{cid}'",
                        repair.id
                    )));
                }
            }
        }

        for region in &self.chapter.bgm_regions {
            if !shot_ids.contains(region.start.shot_id.as_str()) {
                return Err(ModelError::Validation(format!(
                    "bgm_region '{}' start references unknown shot '{}'",
                    region.id, region.start.shot_id
                )));
            }
            if !shot_ids.contains(region.end.shot_id.as_str()) {
                return Err(ModelError::Validation(format!(
                    "bgm_region '{}' end references unknown shot '{}'",
                    region.id, region.end.shot_id
                )));
            }
            if let Some(out_ms) = region.source_out_ms {
                if out_ms <= region.source_in_ms {
                    return Err(ModelError::Validation(format!(
                        "bgm_region '{}' source_out_ms ({out_ms}) must be > source_in_ms ({})",
                        region.id, region.source_in_ms
                    )));
                }
            }
            if let Some(cid) = region.candidate_id.as_deref() {
                if !bgm_cand_ids.contains(cid) {
                    return Err(ModelError::Validation(format!(
                        "bgm_region '{}' candidate_id references unknown candidate '{cid}'",
                        region.id
                    )));
                }
            }
        }

        for dip in &self.chapter.bgm_dips {
            if !shot_ids.contains(dip.start.shot_id.as_str()) {
                return Err(ModelError::Validation(format!(
                    "bgm_dip '{}' start references unknown shot '{}'",
                    dip.id, dip.start.shot_id
                )));
            }
            if !shot_ids.contains(dip.end.shot_id.as_str()) {
                return Err(ModelError::Validation(format!(
                    "bgm_dip '{}' end references unknown shot '{}'",
                    dip.id, dip.end.shot_id
                )));
            }
        }

        validate_spatial_sets(&self.sets)?;

        Ok(())
    }

    /// Dynamically checks whether `take_id` matches the current line audio, sheet views,
    /// and overlapping BGM region hashes referenced by its shot (in-memory only).
    pub fn compute_take_stale_status(&self, take_id: &str) -> StaleStatus {
        self.compute_take_stale_status_inner(take_id, None)
    }

    /// Dynamically checks whether `take_id` matches the current project metadata AND
    /// real on-disk SHA-256 digests under `root`.
    pub fn compute_take_stale_status_on_disk(&self, take_id: &str, root: &Path) -> StaleStatus {
        let mut disk = DiskVerifyContext::new(root);
        self.compute_take_stale_status_inner(take_id, Some(&mut disk))
    }

    fn compute_take_stale_status_inner(
        &self,
        take_id: &str,
        mut disk: Option<&mut DiskVerifyContext<'_>>,
    ) -> StaleStatus {
        let Some(take) = self.take(take_id) else {
            return StaleStatus::Indeterminate;
        };

        let mut reasons = Vec::new();

        if let Some(disk_ctx) = disk.as_deref_mut() {
            match disk_ctx.check(&take.video) {
                DiskCheck::Missing => {
                    reasons.push(format!(
                        "파일 누락: 테이크 영상 {} ({})",
                        take.id, take.video.path
                    ));
                }
                DiskCheck::Changed => {
                    reasons.push(format!(
                        "영상 파일 디스크 해시 변경됨: {} ({})",
                        take.id, take.video.path
                    ));
                }
                DiskCheck::ReadError(err) => {
                    reasons.push(format!(
                        "파일 읽기 오류: 테이크 영상 {} ({}: {err})",
                        take.id, take.video.path
                    ));
                }
                DiskCheck::Ok => {}
            }
        }

        let shot = self.shot(&take.shot_id);
        let has_indeterminate_line = shot.is_some_and(|s| {
            self.collect_shot_line_stale_reasons(s, &mut reasons);
            s.lines.iter().any(|lr| {
                self.line(&lr.line_id)
                    .is_some_and(|l| l.is_audio_text_indeterminate())
            })
        });

        let Some(recipe) = &take.recipe else {
            if let (Some(shot), Some(recorded_sha)) = (shot, take.first_frame_sha256.as_deref()) {
                check_recorded_first_frame_sha_stale(
                    shot,
                    recorded_sha,
                    &mut reasons,
                    disk.as_deref_mut(),
                );
                return if !reasons.is_empty() {
                    StaleStatus::NeedsRefresh { reasons }
                } else if has_indeterminate_line {
                    StaleStatus::Indeterminate
                } else {
                    StaleStatus::Fresh
                };
            }
            return if reasons.is_empty() {
                StaleStatus::Indeterminate
            } else {
                StaleStatus::NeedsRefresh { reasons }
            };
        };
        let Some(shot) = shot else {
            return if reasons.is_empty() {
                StaleStatus::Indeterminate
            } else {
                StaleStatus::NeedsRefresh { reasons }
            };
        };

        let mut current_pairs: BTreeSet<(&str, &str)> = BTreeSet::new();
        let mut drifted_paths: BTreeSet<&str> = BTreeSet::new();

        for line_ref in &shot.lines {
            if let Some(line) = self.line(&line_ref.line_id) {
                if line.subtitle_only {
                    continue;
                }
                if let Some(audio) = &line.audio {
                    current_pairs.insert((audio.path.as_str(), audio.sha256.as_str()));
                    let exact = recipe
                        .inputs
                        .iter()
                        .any(|i| i.path == audio.path && i.sha256 == audio.sha256);
                    if !exact {
                        if recipe.inputs.iter().any(|i| i.path == audio.path) {
                            drifted_paths.insert(audio.path.as_str());
                            reasons.push(format!(
                                "대사 오디오 해시 변경됨: {} ({})",
                                line.id, audio.path
                            ));
                        } else {
                            reasons.push(format!(
                                "대사 오디오 추가 또는 변경됨: {} ({})",
                                line.id, audio.path
                            ));
                        }
                    }
                    if let Some(disk_ctx) = disk.as_deref_mut() {
                        match disk_ctx.check(audio) {
                            DiskCheck::Missing => reasons.push(format!(
                                "파일 누락: 대사 오디오 {} ({})",
                                line.id, audio.path
                            )),
                            DiskCheck::Changed => reasons.push(format!(
                                "디스크 파일 변경됨: 대사 오디오 {} ({})",
                                line.id, audio.path
                            )),
                            DiskCheck::ReadError(err) => reasons.push(format!(
                                "파일 읽기 오류: 대사 오디오 {} ({}: {err})",
                                line.id, audio.path
                            )),
                            DiskCheck::Ok => {}
                        }
                    }
                }
            }
        }

        for sheet_id in &shot.sheet_ids {
            if let Some(sheet) = self.sheet(sheet_id) {
                for (angle, view) in sheet.views.iter_named() {
                    current_pairs.insert((view.path.as_str(), view.sha256.as_str()));
                    let exact = recipe
                        .inputs
                        .iter()
                        .any(|i| i.path == view.path && i.sha256 == view.sha256);
                    if !exact {
                        if recipe.inputs.iter().any(|i| i.path == view.path) {
                            drifted_paths.insert(view.path.as_str());
                            reasons.push(format!(
                                "시트 이미지 해시 변경됨: {} {} ({})",
                                sheet.id, angle, view.path
                            ));
                        } else {
                            reasons.push(format!(
                                "시트 이미지 추가 또는 변경됨: {} {} ({})",
                                sheet.id, angle, view.path
                            ));
                        }
                    }
                    if let Some(disk_ctx) = disk.as_deref_mut() {
                        match disk_ctx.check(view) {
                            DiskCheck::Missing => reasons.push(format!(
                                "파일 누락: 시트 이미지 {} {} ({})",
                                sheet.id, angle, view.path
                            )),
                            DiskCheck::Changed => reasons.push(format!(
                                "디스크 파일 변경됨: 시트 이미지 {} {} ({})",
                                sheet.id, angle, view.path
                            )),
                            DiskCheck::ReadError(err) => reasons.push(format!(
                                "파일 읽기 오류: 시트 이미지 {} {} ({}: {err})",
                                sheet.id, angle, view.path
                            )),
                            DiskCheck::Ok => {}
                        }
                    }
                }
            }
        }

        check_shot_first_frame_stale(
            shot,
            recipe,
            &mut current_pairs,
            &mut drifted_paths,
            &mut reasons,
            disk.as_deref_mut(),
        );

        // Check BGM regions overlapping this shot via dynamically resolved timeline spans.
        let spans = self.computed_shot_spans();
        if let Some(shot_span) = spans.iter().find(|s| s.shot_id == shot.id) {
            for region in &self.chapter.bgm_regions {
                let Some((bgm_start, bgm_end)) = self.resolve_bgm_region_frames(region) else {
                    continue;
                };
                if bgm_start >= bgm_end
                    || bgm_start >= shot_span.end_frame
                    || bgm_end <= shot_span.start_frame
                {
                    continue;
                }
                current_pairs.insert((region.audio.path.as_str(), region.audio.sha256.as_str()));
                if recipe
                    .inputs
                    .iter()
                    .any(|i| i.path == region.audio.path && i.sha256 != region.audio.sha256)
                {
                    drifted_paths.insert(region.audio.path.as_str());
                    reasons.push(format!(
                        "BGM 오디오 해시 변경됨: {} ({})",
                        region.id, region.audio.path
                    ));
                }
                if let Some(disk_ctx) = disk.as_deref_mut() {
                    match disk_ctx.check(&region.audio) {
                        DiskCheck::Missing => reasons.push(format!(
                            "파일 누락: BGM 오디오 {} ({})",
                            region.id, region.audio.path
                        )),
                        DiskCheck::Changed => reasons.push(format!(
                            "디스크 파일 변경됨: BGM 오디오 {} ({})",
                            region.id, region.audio.path
                        )),
                        DiskCheck::ReadError(err) => reasons.push(format!(
                            "파일 읽기 오류: BGM 오디오 {} ({}: {err})",
                            region.id, region.audio.path
                        )),
                        DiskCheck::Ok => {}
                    }
                }
            }
        }

        let is_repaired_or_child =
            take.origin == TakeOrigin::Repaired || take.parent_take_id.is_some();

        for inp in &recipe.inputs {
            if current_pairs.contains(&(inp.path.as_str(), inp.sha256.as_str())) {
                continue;
            }
            if drifted_paths.contains(inp.path.as_str()) {
                continue;
            }
            let known_lineage = self.is_known_take_or_repair_media(inp)
                || (is_repaired_or_child && is_repair_lineage_path(&inp.path));
            if known_lineage {
                if let Some(disk_ctx) = disk.as_deref_mut() {
                    match disk_ctx.check(inp) {
                        DiskCheck::Missing => reasons.push(format!(
                            "파일 누락: 수리 입력 참조 ({})",
                            inp.path
                        )),
                        DiskCheck::Changed => reasons.push(format!(
                            "디스크 파일 변경됨: 수리 입력 참조 ({})",
                            inp.path
                        )),
                        DiskCheck::ReadError(err) => reasons.push(format!(
                            "파일 읽기 오류: 수리 입력 참조 ({}: {err})",
                            inp.path
                        )),
                        DiskCheck::Ok => {}
                    }
                }
                continue;
            }
            reasons.push(format!("이전 입력 참조 변경 또는 제거됨: {}", inp.path));
        }

        if !reasons.is_empty() {
            StaleStatus::NeedsRefresh { reasons }
        } else if has_indeterminate_line {
            StaleStatus::Indeterminate
        } else {
            StaleStatus::Fresh
        }
    }

    fn collect_shot_line_stale_reasons(&self, shot: &Shot, reasons: &mut Vec<String>) {
        for line_ref in &shot.lines {
            if let Some(line) = self.line(&line_ref.line_id) {
                if line.subtitle_only {
                    continue;
                }
                if line.audio.is_none() {
                    reasons.push(format!("대사 음성 누락: {}", line.id));
                } else if line.is_audio_stale_for_text() {
                    reasons.push(format!(
                        "대사 텍스트 변경으로 음성 갱신 필요: {}",
                        line.id
                    ));
                }
            }
        }
    }

    fn is_known_take_or_repair_media(&self, file: &FileRef) -> bool {
        if self.takes.iter().any(|t| &t.video == file) {
            return true;
        }
        self.repairs.iter().any(|r| match &r.after {
            RepairAfter::RegenerateToCut { keyframe } => keyframe == file,
            RepairAfter::KeepAfter { .. } => false,
        })
    }

    /// Computes dynamic project-wide stale impact without persisting any derived state.
    pub fn compute_change_impact(&self) -> ChangeImpactReport {
        self.compute_change_impact_inner(None)
    }

    /// Computes dynamic project-wide stale impact verifying real on-disk files and SHA-256
    /// digests under `root` without persisting any derived state.
    pub fn compute_change_impact_on_disk(&self, root: &Path) -> ChangeImpactReport {
        let mut disk = DiskVerifyContext::new(root);
        self.compute_change_impact_inner(Some(&mut disk))
    }

    /// Cancellable variant of [`Self::compute_change_impact_on_disk`]: aborts mid-hash and
    /// returns `None` as soon as `cancel` becomes `true` so UI shutdown never stalls.
    pub fn compute_change_impact_on_disk_cancellable(
        &self,
        root: &Path,
        cancel: &AtomicBool,
    ) -> Option<ChangeImpactReport> {
        if cancel.load(Ordering::Relaxed) {
            return None;
        }
        let mut disk = DiskVerifyContext::with_cancel(root, cancel);
        let report = self.compute_change_impact_inner(Some(&mut disk));
        if cancel.load(Ordering::Relaxed) {
            None
        } else {
            Some(report)
        }
    }

    fn compute_change_impact_inner(
        &self,
        mut disk: Option<&mut DiskVerifyContext<'_>>,
    ) -> ChangeImpactReport {
        let mut shot_statuses = BTreeMap::new();
        let mut unapproved_shot_ids = Vec::new();
        let mut stale_shot_count = 0usize;
        let mut indeterminate_shot_count = 0usize;

        let mut ordered_shots: Vec<&Shot> = Vec::with_capacity(self.shots.len());
        let mut seen = BTreeSet::new();
        for sid in &self.chapter.shot_ids {
            if let Some(shot) = self.shot(sid) {
                if seen.insert(shot.id.as_str()) {
                    ordered_shots.push(shot);
                }
            }
        }
        for shot in &self.shots {
            if seen.insert(shot.id.as_str()) {
                ordered_shots.push(shot);
            }
        }

        for shot in ordered_shots {
            if disk.as_deref().is_some_and(DiskVerifyContext::is_cancelled) {
                break;
            }
            if !shot.is_selected_approved() {
                unapproved_shot_ids.push(shot.id.clone());
            }
            let active_take_id = shot
                .selected_take_id
                .as_deref()
                .or(shot.approved_take_id.as_deref());
            let status = match active_take_id {
                Some(tid) => self.compute_take_stale_status_inner(tid, disk.as_deref_mut()),
                None => {
                    let mut line_reasons = Vec::new();
                    self.collect_shot_line_stale_reasons(shot, &mut line_reasons);
                    if line_reasons.is_empty() {
                        StaleStatus::Indeterminate
                    } else {
                        StaleStatus::NeedsRefresh {
                            reasons: line_reasons,
                        }
                    }
                }
            };
            match &status {
                StaleStatus::Fresh => {}
                StaleStatus::NeedsRefresh { .. } => stale_shot_count += 1,
                StaleStatus::Indeterminate => indeterminate_shot_count += 1,
            }
            shot_statuses.insert(shot.id.clone(), status);
        }

        let stale_line_count = if let Some(disk_ctx) = disk.as_deref_mut() {
            let mut count = 0usize;
            for line in &self.lines {
                if line.subtitle_only {
                    continue;
                }
                match &line.audio {
                    None => count += 1,
                    Some(audio) => {
                        let disk_ok = disk_ctx.check(audio) == DiskCheck::Ok;
                        if !disk_ok || line.is_audio_stale_for_text() {
                            count += 1;
                        }
                    }
                }
            }
            for sheet in &self.sheets {
                for (_, view) in sheet.views.iter_named() {
                    let _ = disk_ctx.check(view);
                }
            }
            for shot in &self.shots {
                if !shot.no_first_frame {
                    if let Some(kf) = shot.approved_first_frame() {
                        let _ = disk_ctx.check(&kf.image);
                    }
                }
            }
            for region in &self.chapter.bgm_regions {
                let _ = disk_ctx.check(&region.audio);
            }
            count
        } else {
            self.lines
                .iter()
                .filter(|l| !l.subtitle_only && (l.audio.is_none() || l.is_audio_stale_for_text()))
                .count()
        };

        let (missing_files, disk_changed_files) = match disk {
            Some(disk_ctx) => (
                disk_ctx.missing_files.iter().cloned().collect::<Vec<_>>(),
                disk_ctx
                    .disk_changed_files
                    .iter()
                    .cloned()
                    .collect::<Vec<_>>(),
            ),
            None => (Vec::new(), Vec::new()),
        };

        let indeterminate_line_count = self
            .lines
            .iter()
            .filter(|l| !l.subtitle_only && l.is_audio_text_indeterminate())
            .count();

        let file_issues = missing_files.len() + disk_changed_files.len();
        let summary_ko = if stale_line_count > 0 || stale_shot_count > 0 || file_issues > 0 {
            let mut parts = Vec::new();
            if stale_line_count > 0 {
                parts.push(format!("대사 {stale_line_count}개"));
            }
            if stale_shot_count > 0 {
                parts.push(format!("영상 {stale_shot_count}개"));
            }
            if !missing_files.is_empty() {
                parts.push(format!("누락 파일 {}개", missing_files.len()));
            }
            if !disk_changed_files.is_empty() {
                parts.push(format!("변경 파일 {}개", disk_changed_files.len()));
            }
            format!("갱신 필요: {}", parts.join(", "))
        } else if indeterminate_shot_count > 0 || indeterminate_line_count > 0 {
            let mut parts = Vec::new();
            if indeterminate_line_count > 0 {
                parts.push(format!("대사 {indeterminate_line_count}개"));
            }
            if indeterminate_shot_count > 0 {
                parts.push(format!("영상 {indeterminate_shot_count}개"));
            }
            format!("판단 불가: {}", parts.join(", "))
        } else {
            "모두 최신 상태".to_string()
        };

        ChangeImpactReport {
            shot_statuses,
            unapproved_shot_ids,
            stale_line_count,
            stale_shot_count,
            indeterminate_shot_count,
            summary_ko,
            missing_files,
            disk_changed_files,
        }
    }
}

fn is_repair_lineage_path(path: &str) -> bool {
    let normalized = path.replace('\\', "/");
    normalized.starts_with("repairs/")
        || normalized.contains("/repairs/")
        || normalized.starts_with("candidates/")
        || normalized.contains("/candidates/")
}

fn collect_unique_ids<'a>(
    ids: impl Iterator<Item = &'a str>,
    kind: &str,
) -> Result<BTreeSet<&'a str>, ModelError> {
    let mut set = BTreeSet::new();
    for id in ids {
        if id.is_empty() {
            return Err(ModelError::Validation(format!(
                "{kind} id must not be empty"
            )));
        }
        if !set.insert(id) {
            return Err(ModelError::Validation(format!(
                "duplicate {kind} id '{id}'"
            )));
        }
    }
    Ok(set)
}
