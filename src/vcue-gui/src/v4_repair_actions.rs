//! v0.0.4 1-shot repair & chapter export actions unified with `vcue_core::v4_workflow`:
//! - P0-1: immutable repair protection via `upsert_or_fork_repair` (never mutates repairs with candidates)
//! - P0-2: real 1-revolution seam-loop verification + explicit failed-seam warning acknowledgement
//! - P0-4 & P0-5: strict cancellable chapter export + `Take.in_frame` anchor extraction
//! - P0-6: zero fabricated keyframe hashes (strict on-disk PNG verification)
//! - P1-8: non-blocking background worker dispatch for anchor extraction, candidate splice, and export.

use crate::bg_poll::TAMPERED_CANDIDATE_MSG;
use crate::disk_watch::PersistOutcome;
use crate::bg_worker::{
    spawn_anchor_extract_job, spawn_export_job, spawn_import_candidate_job,
};
use crate::state::{SeamLoopMode, WorkbenchState};
use crate::v4_import_ui::validate_explicit_keyframe_png;
use crate::workspace::resolve_workspace_path;
use vcue_core::{
    acknowledge_seam_warning_for_take_v4, allocate_next_candidate_take_id,
    apply_adopt_repair_candidate_in_memory, apply_approve_selected_take_in_memory,
    plan_repair_id_for_upsert, upsert_or_fork_repair, validate_repair_keyframe_on_disk,
};
use vcue_model::{sha256_bytes, FileRef, Repair, RepairAfter};

impl WorkbenchState {
    /// Resolve `RepairAfter` from current UI branch state without EVER fabricating fake hashes
    /// on real workspaces.
    pub(crate) fn resolve_current_repair_after(&self, total_frames: u32) -> Result<RepairAfter, String> {
        if self.keep_after {
            return Ok(RepairAfter::KeepAfter {
                frame: self.after_anchor_frame.clamp(self.defect_end, total_frames),
            });
        }
        if self.is_demo {
            return Ok(RepairAfter::RegenerateToCut {
                keyframe: FileRef {
                    path: "keyframes/demo_cut.png".to_string(),
                    sha256: sha256_bytes(b"demo_keyframe_only"),
                },
            });
        }
        let Some((abs_kf, rel_kf)) = validate_explicit_keyframe_png(
            &self.workspace_dir,
            self.selected_keyframe_path.as_deref(),
        ) else {
            return Err(
                "Select or generate a keyframe PNG first before switching to Regenerate to Cut"
                    .to_string(),
            );
        };
        let fref = FileRef::from_file(&abs_kf, rel_kf)
            .map_err(|e| format!("키프레임 해시 계산 실패: {e}"))?;
        validate_repair_keyframe_on_disk(&self.workspace_dir, &fref)?;
        Ok(RepairAfter::RegenerateToCut { keyframe: fref })
    }

    /// Update active mutable repair in place OR fork a brand-new `Repair` via
    /// `vcue_core::upsert_or_fork_repair` whenever the active repair is immutable.
    fn sync_or_fork_active_repair(&mut self) -> Result<bool, String> {
        let Some(shot) = self.current_shot().cloned() else {
            return Ok(false);
        };
        let Some(existing) = self.active_repair_for_shot().cloned() else {
            return Ok(false);
        };
        let dur = self.current_shot_frames();
        let after = self.resolve_current_repair_after(dur)?;
        let defect = [
            self.defect_start.min(dur.saturating_sub(2)),
            self.defect_end.clamp(self.defect_start + 1, dur),
        ];
        let before_frame = self.before_anchor_frame.min(defect[0]);
        let instr = if self.repair_instruction.trim().is_empty() {
            existing.instruction.clone()
        } else {
            self.repair_instruction.clone()
        };

        let was_immutable = existing.is_immutable();
        let prev_id = existing.id.clone();
        let new_id = upsert_or_fork_repair(
            &mut self.project,
            &mut self.history,
            &shot.id,
            &existing.base_take_id,
            defect,
            before_frame,
            after,
            instr,
        )?;

        let forked = new_id != prev_id;
        self.note_non_text_mutation();
        if forked || was_immutable {
            if forked {
                self.clear_seam_loop();
                self.trim_active_proxy_after_seam_loop();
                self.playing = false;
                self.audio_player.pause();
                self.before_anchor_picked = false;
                self.after_anchor_picked = false;
                self.compare_take_id = shot.selected_take_id.clone();
                self.ensure_proxy_frame_sync(self.playhead_frame);
            }
            self.dirty = true;
            let _ = self.persist_workspace();
        }
        Ok(forked)
    }

    pub(crate) fn action_mark_here(&mut self) {
        let dur = self.current_shot_frames();
        if dur < 2 {
            return;
        }
        self.playing = false;
        self.audio_player.pause();
        self.before_anchor_picked = false;
        self.after_anchor_picked = false;
        let cur = self.playhead_frame.min(dur.saturating_sub(1));
        if !self.mark_toggle_end || cur <= self.defect_start {
            self.defect_start = cur.min(dur.saturating_sub(2));
            let default_len = self.project.chapter.fps.max(12);
            self.defect_end = (self.defect_start + default_len).clamp(self.defect_start + 1, dur);
            self.before_anchor_frame = self.defect_start.saturating_sub(6);
            self.after_anchor_frame = (self.defect_end + 6).min(dur);
            self.mark_toggle_end = true;
            self.status_line = format!(
                "결함 시작 표시: #{} (끝을 정하려면 이동 후 M을 한 번 더 누르세요)",
                self.defect_start
            );
        } else {
            self.defect_end = cur.clamp(self.defect_start + 1, dur);
            self.after_anchor_frame = (self.defect_end + 6).min(dur);
            self.mark_toggle_end = false;
            self.status_line = format!(
                "결함 구간 지정됨: [{}, {}) ({}프레임)",
                self.defect_start,
                self.defect_end,
                self.defect_end - self.defect_start
            );
        }
        match self.sync_or_fork_active_repair() {
            Ok(true) => {
                self.status_line.push_str(" | 기존 후보 보호 -> 새 복구 작업 분기됨");
            }
            Err(e) => self.status_line = format!("복구 범위 갱신 실패: {e}"),
            Ok(false) => {}
        }
    }

    pub(crate) fn action_nudge_defect(&mut self, ds: i32, de: i32) {
        let dur = self.current_shot_frames();
        if dur < 2 {
            return;
        }
        let prev_before = self.before_anchor_frame;
        let prev_after = self.after_anchor_frame;
        let next_s = (self.defect_start as i64 + ds as i64).clamp(0, (dur - 1) as i64) as u32;
        let next_e =
            (self.defect_end as i64 + de as i64).clamp((next_s + 1) as i64, dur as i64) as u32;
        self.defect_start = next_s.min(next_e.saturating_sub(1));
        self.defect_end = next_e;
        self.before_anchor_frame = self.before_anchor_frame.min(self.defect_start);
        if self.before_anchor_frame != prev_before {
            self.before_anchor_picked = false;
        }
        if self.keep_after {
            self.after_anchor_frame = self.after_anchor_frame.clamp(self.defect_end, dur);
            if self.after_anchor_frame != prev_after {
                self.after_anchor_picked = false;
            }
        }
        let forked = self.sync_or_fork_active_repair().unwrap_or(false);
        self.status_line = format!(
            "결함 구간 조정: [{}, {}) | 앞 앵커 #{} / 뒤 앵커 #{}{}",
            self.defect_start,
            self.defect_end,
            self.before_anchor_frame,
            self.after_anchor_frame,
            if forked { " (새 복구 작업 분기)" } else { "" }
        );
    }

    pub(crate) fn action_drag_defect_start(&mut self, frame: u32) {
        let dur = self.current_shot_frames();
        if dur < 2 {
            return;
        }
        let prev_before = self.before_anchor_frame;
        self.defect_start = frame.min(self.defect_end.saturating_sub(1));
        self.before_anchor_frame = self.before_anchor_frame.min(self.defect_start);
        if self.before_anchor_frame != prev_before {
            self.before_anchor_picked = false;
        }
        let _ = self.sync_or_fork_active_repair();
        self.status_line = format!(
            "결함 시작 드래그: [{}, {})",
            self.defect_start, self.defect_end
        );
    }

    pub(crate) fn action_drag_defect_end(&mut self, frame: u32) {
        let dur = self.current_shot_frames();
        if dur < 2 {
            return;
        }
        let prev_after = self.after_anchor_frame;
        self.defect_end = frame.clamp(self.defect_start + 1, dur);
        if self.keep_after {
            self.after_anchor_frame = self.after_anchor_frame.clamp(self.defect_end, dur);
            if self.after_anchor_frame != prev_after {
                self.after_anchor_picked = false;
            }
        }
        let _ = self.sync_or_fork_active_repair();
        self.status_line = format!(
            "결함 끝 드래그: [{}, {})",
            self.defect_start, self.defect_end
        );
    }

    pub(crate) fn action_load_anchor_candidates(&mut self) {
        if self.has_active_bg_job() {
            self.status_line = "다른 백그라운드 작업이 실행 중입니다 (Esc로 취소 가능)".to_string();
            return;
        }
        // P1-1: ALWAYS extract anchor candidates from active repair's `base_take_id`
        // (or `shot.selected_take_id` when no repair exists) — NEVER from a previewed candidate!
        let base_take_id = self
            .active_repair_for_shot()
            .map(|r| r.base_take_id.clone())
            .or_else(|| self.current_shot().and_then(|s| s.selected_take_id.clone()));
        let Some(take) = base_take_id
            .as_deref()
            .and_then(|id| self.project.take(id))
            .cloned()
        else {
            self.status_line = "앵커 후보를 추출할 기준 테이크가 없습니다".to_string();
            return;
        };
        let video_path = resolve_workspace_path(&self.workspace_dir, &take.video.path);
        if !video_path.is_file() {
            self.status_line = format!(
                "영상 파일이 없어 후보를 추출할 수 없습니다: {}",
                take.video.path
            );
            return;
        }
        self.last_anchor_source_take_id = Some(take.id.clone());
        let fps = self.project.chapter.fps.max(1);
        let total = take.frame_count.max(self.current_shot_frames());
        self.start_bg_job(spawn_anchor_extract_job(
            video_path,
            fps,
            take.in_frame,
            self.defect_start,
            self.defect_end,
            total,
        ));
        self.status_line =
            "Extracting clean anchor candidates in background...".to_string();
    }

    pub(crate) fn action_pick_before_anchor(&mut self, frame: u32) {
        self.before_anchor_frame = frame.min(self.defect_start);
        self.before_anchor_picked = true;
        self.playhead_frame = self.before_anchor_frame;
        self.seek_sync_clock_for_local_frame(self.playhead_frame);
        self.audio_player.seek_frame(self.playhead_frame);
        self.request_proxy_frame_async(self.playhead_frame);
        let _ = self.sync_or_fork_active_repair();
        self.before_anchor_picked = true;
        self.status_line = format!("앞 클린 앵커 선택됨: 프레임 #{}", self.before_anchor_frame);
    }

    pub(crate) fn action_pick_after_anchor(&mut self, frame: u32) {
        let dur = self.current_shot_frames();
        self.after_anchor_frame = frame.clamp(self.defect_end, dur);
        self.after_anchor_picked = true;
        let preview_f = self.after_anchor_frame.min(dur.saturating_sub(1));
        self.playhead_frame = preview_f;
        self.seek_sync_clock_for_local_frame(preview_f);
        self.audio_player.seek_frame(preview_f);
        self.request_proxy_frame_async(preview_f);
        let _ = self.sync_or_fork_active_repair();
        self.after_anchor_picked = true;
        self.status_line = format!("뒤 클린 앵커 선택됨: 프레임 #{}", self.after_anchor_frame);
    }

    pub(crate) fn action_set_repair_branch(&mut self, keep_after: bool) {
        let prev_keep = self.keep_after;
        self.keep_after = keep_after;
        let dur = self.current_shot_frames();

        // P0-6: Validate real keyframe PNG on disk BEFORE accepting RegenerateToCut!
        if !keep_after {
            if let Err(e) = self.resolve_current_repair_after(dur) {
                self.keep_after = prev_keep;
                self.status_line = e;
                return;
            }
        }

        if !keep_after && matches!(self.seam_loop, SeamLoopMode::After { .. }) {
            self.clear_seam_loop();
            self.trim_active_proxy_after_seam_loop();
            self.playing = false;
            self.audio_player.pause();
        }

        match self.sync_or_fork_active_repair() {
            Ok(forked) => {
                let fork_note = if forked {
                    " | 기존 후보 보호 -> 새 복구 작업 생성됨"
                } else {
                    ""
                };
                self.status_line = if keep_after {
                    format!(
                        "분기 선택: 뒤 영상 유지 (교체 구간 #{}..#{}, 앞/뒤 이음새 확인 필요{fork_note})",
                        self.before_anchor_frame, self.after_anchor_frame
                    )
                } else {
                    format!(
                        "분기 선택: 컷까지 다시 생성 (교체 구간 #{}..#{}, 앞 이음새 확인 필요{fork_note})",
                        self.before_anchor_frame, dur
                    )
                };
            }
            Err(e) => {
                self.keep_after = prev_keep;
                self.status_line = e;
            }
        }
    }

    pub(crate) fn action_import_candidate(&mut self, idx: usize) {
        if self.has_active_bg_job() {
            self.status_line = "다른 백그라운드 작업이 실행 중입니다 (Esc로 취소 가능)".to_string();
            return;
        }
        if !self.before_anchor_picked || (self.keep_after && !self.after_anchor_picked) {
            self.status_line =
                "Pick clean before/after anchors first before splicing candidate".to_string();
            return;
        }
        let Some(bridge_path) = self.candidate_files.get(idx).cloned() else {
            self.status_line = "선택한 후보 파일을 찾을 수 없습니다".to_string();
            return;
        };
        let Some(shot) = self.current_shot().cloned() else {
            self.status_line = "선택된 샷이 없습니다".to_string();
            return;
        };
        let Some(base_take_id) = self
            .active_repair_for_shot()
            .map(|r| r.base_take_id.clone())
            .or_else(|| shot.selected_take_id.clone())
        else {
            self.status_line = "복구 기준 원본 테이크가 없습니다".to_string();
            return;
        };
        let dur = self.current_shot_frames();
        let after = match self.resolve_current_repair_after(dur) {
            Ok(a) => a,
            Err(e) => {
                self.status_line = e;
                return;
            }
        };
        let defect = [
            self.defect_start.min(dur.saturating_sub(2)),
            self.defect_end.clamp(self.defect_start + 1, dur),
        ];
        let before_frame = self.before_anchor_frame.min(defect[0]);
        let instr = if self.repair_instruction.trim().is_empty() {
            format!(
                "외부 후보 접합 ({})",
                bridge_path
                    .file_name()
                    .and_then(|n| n.to_str())
                    .unwrap_or("bridge.mp4")
            )
        } else {
            self.repair_instruction.clone()
        };
        let bridge_rel_or_abs = bridge_path
            .strip_prefix(&self.workspace_dir)
            .map(|p| p.to_string_lossy().replace('\\', "/"))
            .unwrap_or_else(|_| bridge_path.to_string_lossy().into_owned());

        let repair_id = plan_repair_id_for_upsert(
            &self.project,
            &mut self.history,
            &shot.id,
            &base_take_id,
            defect,
            before_frame,
            &after,
        );
        let candidate_take_id = allocate_next_candidate_take_id(
            &self.workspace_dir,
            &self.project,
            &mut self.history,
            &repair_id,
        );

        self.start_bg_job(spawn_import_candidate_job(
            self.workspace_dir.clone(),
            self.project.clone(),
            shot.id,
            base_take_id,
            repair_id,
            candidate_take_id,
            defect,
            before_frame,
            after,
            instr,
            bridge_rel_or_abs,
            "default".to_string(),
        ));
        self.status_line =
            "Splicing repair candidate in background... (Esc to cancel)".to_string();
    }

    pub(crate) fn action_select_compare_take(&mut self, idx: usize) {
        let ids = self.compare_take_ids();
        let Some(tid) = ids.get(idx).cloned() else {
            return;
        };
        let mut keep_frame = self.playhead_frame;
        if let Some(take) = self.project.take(&tid) {
            let max_f = take
                .frame_count
                .max(1)
                .min(self.current_shot_frames().max(1))
                .saturating_sub(1);
            keep_frame = keep_frame.min(max_f);
        }
        self.save_current_proxy_to_cache();
        self.compare_take_id = Some(tid.clone());
        self.playhead_frame = keep_frame;
        self.history.playhead_frame = keep_frame;
        self.clear_seam_loop();
        self.clear_stale_review_range_for_shot(self.selected_shot);
        self.review.review_frame_accum = 0.0;
        self.seek_sync_clock_for_local_frame(keep_frame);
        self.proxy_prefetcher.reset();
        let tampered = self.request_proxy_frame_async(keep_frame);
        if tampered {
            self.playing = false;
            if let Some(shot_id) = self.current_shot().map(|s| s.id.clone()) {
                self.sync_shot_preview_audio_single_stream(&shot_id, keep_frame, false);
            } else {
                self.audio_player.pause();
            }
            return;
        }
        if let Some(shot_id) = self.current_shot().map(|s| s.id.clone()) {
            self.sync_shot_preview_audio_single_stream(&shot_id, keep_frame, self.playing);
        }
        self.request_selected_shot_first_frames_async();
        self.record_review_position();
        let label = if idx == 0 {
            self.i18n.tf("video.take_base", &[("id", &tid)])
        } else {
            let ns = idx.to_string();
            self.i18n.tf("video.take_cand", &[("n", &ns), ("id", &tid)])
        };
        self.status_line = if self.is_proxy_loading() {
            format!(
                "공정 비교 전환: {label} - {} (#{keep_frame})",
                self.i18n.t("video.loading_preview")
            )
        } else {
            format!("공정 비교 전환: {label} - 동일 프레임 #{keep_frame} 유지")
        };
    }

    fn active_candidate_for_review(&mut self) -> Option<(Repair, String)> {
        let rep = self.active_repair_for_shot()?.clone();
        if let Some(ref cur) = self.compare_take_id {
            if rep.candidate_take_ids.iter().any(|c| c == cur) {
                return Some((rep, cur.clone()));
            }
        }
        if let Some(first) = rep.candidate_take_ids.first().cloned() {
            self.save_current_proxy_to_cache();
            self.compare_take_id = Some(first.clone());
            if !self.try_restore_cached_proxy_for_active(self.playhead_frame) {
                self.ensure_proxy_frame_sync(self.playhead_frame);
            }
            return Some((rep, first));
        }
        None
    }

    /// Start +-1s seam loop WITHOUT immediately marking checked!
    /// Checked status is ONLY granted inside `tick_playback` once >= 1 full revolution
    /// displaying >= 80% of real decoded candidate frames completes.
    pub(crate) fn action_loop_seam(&mut self, is_before: bool) {
        let Some((rep, cand_id)) = self.active_candidate_for_review() else {
            self.status_line = "이음새를 확인할 복구 후보 테이크가 없습니다".to_string();
            return;
        };
        if let Some(cand_take) = self.project.take(&cand_id).cloned() {
            self.invalidate_take_hash_cache(&cand_id);
            if !self.verify_take_video_hash_on_disk(&cand_take) {
                self.clear_proxy_for_take(&cand_id);
                self.proxy_window = None;
                self.proxy_take_id = None;
                self.clear_seam_loop();
                self.playing = false;
                self.audio_player.pause();
                self.status_line = TAMPERED_CANDIDATE_MSG.to_string();
                return;
            }
        }
        let fps = self.project.chapter.fps.max(1);
        let total = self.current_shot_frames();
        let max_f = total.saturating_sub(1);

        let (start, end, mode, label_ko) = if is_before {
            let center = rep.before_frame.min(max_f);
            let start = center.saturating_sub(fps);
            let end = center.saturating_add(fps).min(max_f);
            (start, end, SeamLoopMode::Before { start, end }, "앞 이음새")
        } else {
            let RepairAfter::KeepAfter { frame: af } = rep.after else {
                self.status_line =
                    "컷까지 다시 생성 분기에는 뒤 이음새가 없습니다 (앞 이음새만 확인)".to_string();
                return;
            };
            let center = af.min(max_f);
            let start = center.saturating_sub(fps);
            let end = center.saturating_add(fps).min(max_f);
            (start, end, SeamLoopMode::After { start, end }, "뒤 이음새")
        };

        self.seam_loop = mode;
        self.seam_loop_target = Some((rep.id.clone(), cand_id.clone(), !is_before));
        self.seam_loop_take_id = Some(cand_id);
        self.reset_seam_loop_progress();
        self.playhead_frame = start;
        self.sync_clock.seek_frame(start as u64);
        self.bgm_preview_playing = false;
        self.bgm_ui.is_chapter_mix = false;
        self.async_ui.chapter_mix_worker.cancel();
        if (self.v0.chapter_audio_loaded || self.async_ui.audio_player_dirty) && !self.is_demo {
            self.refresh_shot_audio_player();
        }
        self.playing = true;
        let _ = self
            .audio_player
            .play_loop_frames(start, end.saturating_add(1).min(total));
        self.audio_loop_rev_baseline = self.audio_player.loop_revolutions();
        self.ensure_seam_loop_window(start, end);
        self.status_line = format!(
            "{label_ko} 확인 중... (#{start}..#{end}, 1회전 재생 완료 시 확인됨)"
        );
    }

    pub(crate) fn action_acknowledge_seam_warning(&mut self) {
        let Some((rep, cand_id)) = self.active_candidate_for_review() else {
            self.status_line = "경고를 확인할 복구 후보 테이크가 없습니다".to_string();
            return;
        };
        if self.is_demo {
            if let Some(sha) = self.project.take(&cand_id).map(|t| t.video.sha256.clone()) {
                self.history
                    .acknowledge_seam_warning_for_hash(&rep.id, &cand_id, &sha);
            }
        } else if let Err(e) = acknowledge_seam_warning_for_take_v4(
            &self.workspace_dir,
            &self.project,
            &mut self.history,
            &rep.id,
            &cand_id,
        ) {
            self.status_line = format!("경고 확인 저장 실패: {e}");
            return;
        }
        self.refresh_tier_summary();
        self.status_line = format!("Acknowledged seam warning ({cand_id}) - ready to adopt");
    }

    pub(crate) fn action_adopt_candidate(&mut self) {
        let Some(rep) = self.active_repair_for_shot().cloned() else {
            self.status_line = "채택할 복구 작업이 없습니다".to_string();
            return;
        };
        let Some(cand_id) = self.compare_take_id.clone() else {
            self.status_line = "채택할 후보 테이크를 먼저 선택하세요".to_string();
            return;
        };
        if !rep.candidate_take_ids.iter().any(|c| c == &cand_id) {
            self.status_line = "원본 테이크가 아닌 복구 후보를 선택한 뒤 채택하세요".to_string();
            return;
        }

        if self.is_demo {
            let Some(cand_take) = self.project.take(&cand_id).cloned() else {
                self.status_line = format!("후보 테이크 '{cand_id}'를 찾을 수 없습니다");
                return;
            };
            if let Err(reason_ko) = self.history.can_adopt_take(&rep, &cand_take) {
                self.status_line = reason_ko;
                return;
            }
            let Some(shot_id) = self.current_shot().map(|s| s.id.clone()) else {
                return;
            };
            self.history
                .push_undo(format!("후보 채택: {cand_id}"), self.project.clone());
            if let Some(shot) = self.project.shot_mut(&shot_id) {
                shot.selected_take_id = Some(cand_id.clone());
            }
            if let Some(r) = self.project.repair_mut(&rep.id) {
                r.chosen_take_id = Some(cand_id.clone());
            }
            self.note_non_text_mutation();
            self.refresh_tier_summary();
            self.refresh_change_impact_async();
            self.status_line = format!("[데모] 후보 '{cand_id}' 비파괴 채택 완료 (원본 보존)");
            return;
        }

        if let Some(cand_take) = self.project.take(&cand_id).cloned() {
            self.invalidate_take_hash_cache(&cand_id);
            if !self.verify_take_video_hash_on_disk(&cand_take) {
                self.clear_proxy_for_take(&cand_id);
                self.status_line = TAMPERED_CANDIDATE_MSG.to_string();
                return;
            }
        }

        let old_project = self.project.clone();
        let old_history = self.history.clone();
        let res = apply_adopt_repair_candidate_in_memory(
            &self.workspace_dir,
            &mut self.project,
            &mut self.history,
            &rep.id,
            &cand_id,
            false,
        )
        .and_then(|()| self.persist_workspace_or_defer());
        match res {
            Ok(outcome) => {
                self.note_non_text_mutation();
                self.refresh_tier_summary();
                self.refresh_change_impact_async();
                self.dirty = outcome == PersistOutcome::DeferredWaitingLock;
                self.refresh_auto_saved_note();
                self.status_line = if outcome == PersistOutcome::DeferredWaitingLock {
                    format!(
                        "Adopted candidate '{cand_id}' ({})",
                        self.i18n.t("status.save_waiting_lock")
                    )
                } else {
                    format!(
                        "Adopted candidate '{cand_id}' non-destructively (original preserved, unapproved)"
                    )
                };
            }
            Err(reason_ko) => {
                self.project = old_project;
                self.history = old_history;
                self.status_line = reason_ko;
            }
        }
    }

    pub(crate) fn action_approve_selected_take(&mut self) {
        let Some(shot) = self.current_shot().cloned() else {
            return;
        };
        if let (Some(sel_id), Some(view_id)) = (
            shot.selected_take_id.as_deref(),
            self.compare_take_id.as_deref(),
        ) {
            if view_id != sel_id {
                self.status_line = self.i18n.tf(
                    "video.approve_blocked_preview_mismatch",
                    &[("viewing", view_id), ("selected", sel_id)],
                );
                return;
            }
        }
        if self.is_demo {
            let Some(sel_id) = shot.selected_take_id.clone() else {
                self.status_line = "승인할 선택 테이크가 없습니다".to_string();
                return;
            };
            self.history
                .push_undo(format!("샷 승인: {} ({sel_id})", shot.id), self.project.clone());
            if let Some(s) = self.project.shot_mut(&shot.id) {
                s.approved_take_id = Some(sel_id.clone());
            }
            self.note_non_text_mutation();
            self.refresh_change_impact_async();
            self.status_line = format!("[데모] 샷 '{}' 승인 완료 (테이크 {sel_id})", shot.title);
            return;
        }
        if let Some(sel_id) = shot.selected_take_id.as_deref() {
            if let Some(sel_take) = self.project.take(sel_id).cloned() {
                self.invalidate_take_hash_cache(sel_id);
                if !self.verify_take_video_hash_on_disk(&sel_take) {
                    self.clear_proxy_for_take(sel_id);
                    self.playing = false;
                    self.audio_player.pause();
                    self.status_line = TAMPERED_CANDIDATE_MSG.to_string();
                    return;
                }
            }
        }
        let old_project = self.project.clone();
        let old_history = self.history.clone();
        let res = apply_approve_selected_take_in_memory(
            &mut self.project,
            &mut self.history,
            &shot.id,
        )
        .and_then(|(sel_id, changed)| {
            let outcome = if changed {
                self.persist_workspace_or_defer()?
            } else {
                PersistOutcome::Saved
            };
            Ok((sel_id, outcome))
        });
        match res {
            Ok((sel_id, outcome)) => {
                self.note_non_text_mutation();
                self.refresh_change_impact_async();
                self.dirty = outcome == PersistOutcome::DeferredWaitingLock;
                self.refresh_auto_saved_note();
                self.status_line = if outcome == PersistOutcome::DeferredWaitingLock {
                    format!(
                        "Approved shot '{}' (take {sel_id}) - {}",
                        shot.title,
                        self.i18n.t("status.save_waiting_lock")
                    )
                } else {
                    format!("Approved shot '{}' (take {sel_id})", shot.title)
                };
            }
            Err(e) => {
                self.project = old_project;
                self.history = old_history;
                self.status_line = format!("샷 승인 실패: {e}");
            }
        }
    }

    pub(crate) fn action_export_chapter(&mut self) {
        if !self.project_loaded {
            self.export_summary = None;
            self.status_line = "내보낼 프로젝트가 없습니다".to_string();
            return;
        }
        if self.has_active_bg_job() {
            self.status_line = "다른 백그라운드 작업이 실행 중입니다 (Esc로 취소 가능)".to_string();
            return;
        }
        self.export_summary = None;
        self.start_bg_job(spawn_export_job(
            self.workspace_dir.clone(),
            self.project.clone(),
            "chapter_export.mp4".to_string(),
            false,
        ));
        self.status_line =
            "Exporting FinalMaster MP4 in background... (Esc to cancel)".to_string();
    }
}
