//! Pre-GPU mock video/keyframe synthesis, one-click mock repair bridge generation + splicing,
//! draft preview export, and safe ComfyUI dry-run job ticket queuing (`allow_live_gpu: false`).

use crate::bg_worker::{
    spawn_export_job, spawn_mock_repair_candidate_job, spawn_mock_shot_video_job,
};
use crate::state::WorkbenchState;
use crate::v4_demo::demo_cluster;
use crate::v4_tier_actions::{seed_for_tag, synth_style};
use crate::workspace::{load_real_jobs, resolve_workspace_path};
use serde_json::json;
use std::fs;
use vcue_core::{
    allocate_next_candidate_take_id, attach_shot_first_frame, collect_shot_recipe_inputs_for_tier,
    plan_repair_id_for_upsert, validate_shot_ready_for_video_tier,
};
use vcue_job::{prepare_gpu_job_ticket, ClusterDispatcher, ComfyUiPayloadRequest, ModelStage};
use vcue_model::{
    save_json_atomic, sha256_bytes, FileRef, QualityTier, Recipe, Repair, RepairAfter, Take,
    TakeOrigin,
};
use vcue_splice::{
    synthesize_keyframe_png, synthesize_shot_mp4, SynthVisualSpec, DEFAULT_OVERLAP_FRAMES,
    MAX_OVERLAP_FRAMES, MIN_OVERLAP_FRAMES, PROXY_HEIGHT, PROXY_WIDTH,
};

impl WorkbenchState {
    pub(crate) fn action_generate_keyframe_mock(&mut self) {
        let Some(shot) = self.current_shot().cloned() else {
            self.status_line = "선택된 샷이 없습니다".to_string();
            return;
        };
        match self.synthesize_keyframe_inner(&shot.id, shot.quality_tier) {
            Ok(rel_path) => {
                let abs = self.workspace_dir.join(&rel_path);
                self.selected_keyframe_path = Some(abs.clone());
                if !self.is_demo && abs.is_file() {
                    let ws = self.workspace_dir.clone();
                    let WorkbenchState {
                        ref mut project,
                        ref mut history,
                        ..
                    } = *self;
                    if attach_shot_first_frame(&ws, project, history, &shot.id, &abs, None).is_ok()
                    {
                        self.note_non_text_mutation();
                        self.refresh_selected_shot_first_frames();
                        self.dirty = true;
                        let _ = self.persist_workspace();
                        self.refresh_change_impact_async();
                    }
                } else {
                    self.persist_history_only();
                }
                self.status_line = format!(
                    "(Mock) Generated keyframe: {} ({}, {})",
                    shot.title,
                    self.tier_label(shot.quality_tier),
                    rel_path
                );
            }
            Err(e) => self.status_line = format!("Keyframe generation failed: {e}"),
        }
    }

    fn collect_shot_recipe_inputs(
        &self,
        shot: &vcue_model::Shot,
        tier: QualityTier,
    ) -> Vec<FileRef> {
        collect_shot_recipe_inputs_for_tier(&self.project, &shot.id, Some(tier))
    }

    fn dispatch_mock_shot_video(
        &mut self,
        shot: vcue_model::Shot,
        tier: QualityTier,
        is_promote: bool,
    ) {
        if let Err(e) = validate_shot_ready_for_video_tier(&shot, tier) {
            self.status_line = e;
            return;
        }
        if self.is_demo {
            let undo_label = if is_promote {
                format!("(목업) 샷 등급 승격: {} -> {}", shot.title, tier.label_ko())
            } else {
                format!("(목업) 샷 영상 생성: {} ({})", shot.title, tier.label_ko())
            };
            self.history.push_undo(undo_label, self.project.clone());
            if is_promote {
                if let Some(s) = self.project.shot_mut(&shot.id) {
                    if !s.quality_tier.meets(tier) {
                        s.quality_tier = tier;
                    }
                }
            }
            match self.synthesize_shot_take_inner(&shot.id, tier) {
                Ok(tid) => {
                    self.history.tag_last_undo_created_media(&self.project);
                    self.note_non_text_mutation();
                    self.compare_take_id = Some(tid.clone());
                    self.refresh_tier_summary();
                    self.ensure_proxy_frame_sync(self.playhead_frame);
                    self.dirty = true;
                    let _ = self.persist_workspace();
                    self.refresh_change_impact_async();
                    self.status_line = if is_promote {
                        format!(
                            "[Demo] (Mock) Promoted shot '{}' to {} (take {})",
                            shot.title,
                            self.tier_label(tier),
                            tid
                        )
                    } else {
                        format!(
                            "[Demo] (Mock) Generated {} video for shot '{}' (take {})",
                            self.tier_label(tier),
                            shot.title,
                            tid
                        )
                    };
                }
                Err(e) => self.status_line = format!("(Mock) Video generation failed: {e}"),
            }
            return;
        }

        if self.has_active_bg_job() {
            self.status_line = self.i18n.t("status.bg_busy").to_string();
            return;
        }

        let (take_seq, take_id, rel) = loop {
            let seq = self.history.allocate_take_seq(&self.project);
            let tid = format!("take_{}_{}_mock_{seq:04}", shot.id, tier.as_str());
            let rel = format!("media/takes/{tid}.mp4");
            if self.project.take(&tid).is_none() && !self.workspace_dir.join(&rel).exists() {
                break (seq, tid, rel);
            }
        };
        let fps = self.project.chapter.fps.max(1);
        let frames = shot.duration_frames.max(12);
        let seed = seed_for_tag(&format!("shot:{}:{}:{take_seq}", shot.id, tier.as_str()));
        let inputs = self.collect_shot_recipe_inputs(&shot, tier);
        let first_frame_sha256 = shot.current_first_frame_sha256();
        let title_for_status = shot.title.clone();

        self.start_bg_job(spawn_mock_shot_video_job(
            self.workspace_dir.clone(),
            shot.id,
            shot.title,
            shot.direction,
            tier,
            is_promote,
            take_id,
            rel,
            fps,
            frames,
            seed,
            inputs,
            first_frame_sha256,
        ));
        self.status_line = if is_promote {
            format!(
                "Generating (Mock) promoted {} video for '{}' in background... (Esc to cancel)",
                self.tier_label(tier),
                title_for_status
            )
        } else {
            format!(
                "Generating (Mock) {} video for '{}' in background... (Esc to cancel)",
                self.tier_label(tier),
                title_for_status
            )
        };
    }

    pub(crate) fn action_generate_shot_video_mock(&mut self) {
        let Some(shot) = self.current_shot().cloned() else {
            self.status_line = "No shot selected".to_string();
            return;
        };
        let tier = shot.quality_tier;
        self.dispatch_mock_shot_video(shot, tier, false);
    }

    pub(crate) fn action_promote_shot_video(&mut self) {
        let Some(shot) = self.current_shot().cloned() else {
            self.status_line = "No shot selected".to_string();
            return;
        };
        let active_tier = shot
            .selected_take_id
            .as_deref()
            .and_then(|tid| self.project.take(tid))
            .and_then(|t| t.quality_tier);

        let promote_to = match active_tier {
            Some(cur) if !cur.meets(shot.quality_tier) => Some(shot.quality_tier),
            Some(cur) => cur.promote_up(),
            None => Some(shot.quality_tier),
        };
        let Some(promote_to) = promote_to else {
            self.status_line = self.i18n.t("video.max_tier").to_string();
            return;
        };
        self.dispatch_mock_shot_video(shot, promote_to, true);
    }

    pub(crate) fn action_generate_repair_candidate_mock(&mut self) {
        if !self.before_anchor_picked || (self.keep_after && !self.after_anchor_picked) {
            self.status_line =
                "Pick clean before/after anchors first before generating repair candidate"
                    .to_string();
            return;
        }
        let Some(shot) = self.current_shot().cloned() else {
            self.status_line = "선택된 샷이 없습니다".to_string();
            return;
        };
        let base_id = self
            .active_repair_for_shot()
            .map(|r| r.base_take_id.clone())
            .or_else(|| shot.selected_take_id.clone());
        let Some(base_id) = base_id else {
            self.status_line = "원본 기준 테이크가 없습니다 (먼저 샷 영상을 생성하세요)".to_string();
            return;
        };
        let Some(base_take) = self.project.take(&base_id).cloned() else {
            self.status_line = format!("원본 테이크 '{base_id}'를 찾을 수 없습니다");
            return;
        };

        let total_frames = base_take.frame_count.max(shot.duration_frames);
        let overlap = (DEFAULT_OVERLAP_FRAMES as u32)
            .clamp(MIN_OVERLAP_FRAMES as u32, MAX_OVERLAP_FRAMES as u32);
        let after_opt = if self.keep_after {
            let mut af = self.after_anchor_frame.clamp(self.defect_end, total_frames);
            if af.saturating_sub(self.before_anchor_frame) < overlap {
                af = (self.before_anchor_frame + overlap).min(total_frames);
            }
            if af.saturating_sub(self.before_anchor_frame) >= overlap {
                Some(af)
            } else {
                None
            }
        } else {
            None
        };
        let after = if let Some(af) = after_opt {
            RepairAfter::KeepAfter { frame: af }
        } else {
            match self.resolve_current_repair_after(total_frames) {
                Ok(a) => a,
                Err(e) => {
                    self.status_line = e;
                    return;
                }
            }
        };
        let defect = [
            self.defect_start.min(total_frames.saturating_sub(2)),
            self.defect_end.clamp(self.defect_start + 1, total_frames),
        ];
        let before_frame = self.before_anchor_frame.min(defect[0]);

        let repair_id = plan_repair_id_for_upsert(
            &self.project,
            &mut self.history,
            &shot.id,
            &base_take.id,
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

        if self.is_demo {
            self.history.push_undo(
                format!("모의 수리 후보 생성: {candidate_take_id}"),
                self.project.clone(),
            );
            self.register_repair_candidate_take(
                &shot,
                &base_take,
                &repair_id,
                &candidate_take_id,
                FileRef {
                    path: format!("media/repairs/{candidate_take_id}.mp4"),
                    sha256: sha256_bytes(candidate_take_id.as_bytes()),
                },
                total_frames,
                "목업 브리지 자동 수리".to_string(),
            );
            self.note_non_text_mutation();
            self.status_line = format!(
                "[데모] (목업) 수리 후보 '{candidate_take_id}' 생성됨 (앞/뒤 이음새 루프 확인 후 채택)"
            );
            return;
        }

        if self.has_active_bg_job() {
            self.status_line = "다른 백그라운드 작업이 실행 중입니다 (Esc로 취소 가능)".to_string();
            return;
        }
        let base_video = resolve_workspace_path(&self.workspace_dir, &base_take.video.path);
        if !base_video.is_file() {
            self.status_line = "원본 영상 파일이 없어 수리 후보를 만들 수 없습니다 (먼저 '현재 등급 생성'을 실행하세요)".to_string();
            return;
        }

        let span_len = match after_opt {
            Some(af) => af.saturating_sub(self.before_anchor_frame),
            None => total_frames.saturating_sub(self.before_anchor_frame),
        }
        .max(overlap);
        let seed = seed_for_tag(&format!("{}:{}:{}", shot.id, candidate_take_id, before_frame));
        let instr = if self.repair_instruction.trim().is_empty() {
            "목업 브리지 자동 수리".to_string()
        } else {
            self.repair_instruction.clone()
        };

        self.start_bg_job(spawn_mock_repair_candidate_job(
            self.workspace_dir.clone(),
            self.project.clone(),
            shot.id,
            base_take.id,
            repair_id,
            candidate_take_id,
            base_video,
            defect,
            before_frame,
            after,
            after_opt,
            span_len,
            overlap,
            seed,
            shot.quality_tier,
            instr,
        ));
        self.status_line = "백그라운드에서 모의 수리 후보 생성 및 접합 중... (Esc로 취소 가능)".to_string();
    }

    pub(crate) fn action_export_draft_preview(&mut self) {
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
            "chapter_draft_preview.mp4".to_string(),
            true,
        ));
        self.status_line =
            "Exporting DraftPreview MP4 in background... (Esc to cancel)".to_string();
    }

    pub(crate) fn action_queue_comfyui_dry_run(&mut self) {
        if !self.project_loaded {
            self.status_line = "대기열을 준비할 프로젝트가 없습니다".to_string();
            return;
        }
        let mut safe_catalog = self.model_catalog.clone();
        safe_catalog.allow_live_gpu = false;

        let cluster = if self.cluster.nodes.is_empty() {
            demo_cluster()
        } else {
            self.cluster.clone()
        };
        let dispatcher = match ClusterDispatcher::new(cluster) {
            Ok(d) => d,
            Err(e) => {
                self.status_line = format!("클러스터 설정 오류: {e}");
                return;
            }
        };

        let shots: Vec<_> = self.ordered_shots().into_iter().cloned().collect();
        if shots.is_empty() {
            self.status_line = "준비할 샷이 없습니다".to_string();
            return;
        }

        let jobs_dir = self.workspace_dir.join("jobs");
        if !self.is_demo {
            let _ = fs::create_dir_all(&jobs_dir);
        }

        let mut queued = 0usize;
        for shot in &shots {
            let mut forbid = Vec::new();
            for sid in &shot.sheet_ids {
                if let Some(sh) = self.project.sheet(sid) {
                    forbid.extend(sh.forbid.iter().cloned());
                }
            }
            let req = ComfyUiPayloadRequest {
                shot_id: Some(shot.id.clone()),
                prompt: if shot.direction.trim().is_empty() {
                    shot.title.clone()
                } else {
                    shot.direction.clone()
                },
                negative_prompt: forbid,
                seed: seed_for_tag(&shot.id),
                frame_count: shot.duration_frames,
                inputs: Vec::new(),
            };
            match prepare_gpu_job_ticket(
                &safe_catalog,
                &dispatcher,
                ModelStage::VideoShot,
                shot.quality_tier,
                &req,
                None,
                None,
                false,
            ) {
                Ok(ticket) => {
                    if !self.is_demo {
                        let job_id = format!("dryrun_{}_{}", shot.id, shot.quality_tier.as_str());
                        let job_path = jobs_dir.join(format!("{job_id}.json"));
                        let record = json!({
                            "schema": "vcue.job/v1",
                            "id": job_id,
                            "allow_live_gpu": false,
                            "want": {
                                "kind": "video_shot_dry_run",
                                "segment_id": shot.id,
                                "tier": shot.quality_tier.as_str(),
                                "frames": shot.duration_frames
                            },
                            "target_gpu": ticket.target_endpoint.gpu_key,
                            "state": "planned",
                            "error": null,
                            "ticket": ticket
                        });
                        if save_json_atomic(&job_path, &record).is_ok() {
                            queued += 1;
                        }
                    } else {
                        queued += 1;
                    }
                }
                Err(e) => {
                    self.status_line = format!("GPU 대기열 준비 실패: {e}");
                    return;
                }
            }
        }

        self.last_dry_run_tickets = queued;
        if !self.is_demo {
            self.jobs = load_real_jobs(&self.workspace_dir);
        }
        let count_s = queued.to_string();
        self.status_line = self
            .i18n
            .tf("export.dry_run_queued", &[("count", &count_s)]);
    }

    pub(crate) fn synthesize_keyframe_inner(
        &mut self,
        shot_id: &str,
        tier: QualityTier,
    ) -> Result<String, String> {
        let (seq, rel) = loop {
            let seq = self.history.allocate_asset_seq();
            let rel = format!("keyframes/mock/{shot_id}_{}_mock_{seq:04}.png", tier.as_str());
            if self.is_demo || !self.workspace_dir.join(&rel).exists() {
                break (seq, rel);
            }
        };
        if self.is_demo {
            return Ok(rel);
        }
        let abs = self.workspace_dir.join(&rel);
        let seed = seed_for_tag(&format!("kf:{shot_id}:{}:{seq}", tier.as_str()));
        synthesize_keyframe_png(&abs, PROXY_WIDTH, PROXY_HEIGHT, seed, synth_style(tier))
            .map_err(|e| format!("{e}"))?;
        Ok(rel)
    }

    pub(crate) fn synthesize_shot_take_inner(
        &mut self,
        shot_id: &str,
        tier: QualityTier,
    ) -> Result<String, String> {
        let shot = self
            .project
            .shot(shot_id)
            .cloned()
            .ok_or_else(|| format!("샷 '{shot_id}' 없음"))?;
        validate_shot_ready_for_video_tier(&shot, tier)?;
        let (take_seq, take_id, rel) = loop {
            let seq = self.history.allocate_take_seq(&self.project);
            let tid = format!("take_{}_{}_mock_{seq:04}", shot.id, tier.as_str());
            let rel = format!("media/takes/{tid}.mp4");
            if self.project.take(&tid).is_none()
                && (self.is_demo || !self.workspace_dir.join(&rel).exists())
            {
                break (seq, tid, rel);
            }
        };
        let fps = self.project.chapter.fps.max(1);
        let frames = shot.duration_frames.max(12);
        let seed = seed_for_tag(&format!("shot:{}:{}:{take_seq}", shot.id, tier.as_str()));

        let video_ref = if self.is_demo {
            FileRef {
                path: rel,
                sha256: sha256_bytes(format!("demo_take:{take_id}:{seed}").as_bytes()),
            }
        } else {
            let abs = self.workspace_dir.join(&rel);
            let (sw, sh) = match tier {
                QualityTier::Draft => (320, 180),
                QualityTier::Standard => (480, 270),
                QualityTier::Highlight => (PROXY_WIDTH, PROXY_HEIGHT),
            };
            let spec = SynthVisualSpec::new(
                sw,
                sh,
                fps,
                frames,
                seed,
                synth_style(tier),
                format!("{} [{}]", shot.id, tier.as_str()),
            );
            synthesize_shot_mp4(&abs, &spec).map_err(|e| format!("{e}"))?;
            FileRef::from_file(&abs, rel).map_err(|e| format!("{e}"))?
        };

        let inputs = self.collect_shot_recipe_inputs(&shot, tier);

        let new_take = Take {
            id: take_id.clone(),
            shot_id: shot.id.clone(),
            origin: TakeOrigin::Generated,
            quality_tier: Some(tier),
            video: video_ref,
            in_frame: 0,
            frame_count: frames,
            parent_take_id: None,
            repair_id: None,
            recipe: Some(Recipe {
                engine: format!("mock_synthetic_{}", tier.as_str()),
                workflow_sha: format!("vcue_mock_v1_{}", tier.as_str()),
                prompt: shot.direction.clone(),
                seed,
                inputs,
                steps: None, role_inputs: Vec::new(),
            }),
            first_frame_sha256: shot.current_first_frame_sha256(),
        };

        self.project
            .append_take(new_take)
            .map_err(|e| format!("{e}"))?;
        if let Some(s) = self.project.shot_mut(&shot.id) {
            s.selected_take_id = Some(take_id.clone());
        }
        Ok(take_id)
    }

    #[allow(clippy::too_many_arguments)]
    fn register_repair_candidate_take(
        &mut self,
        shot: &vcue_model::Shot,
        base_take: &Take,
        repair_id: &str,
        new_take_id: &str,
        video_ref: FileRef,
        out_frames: u32,
        instruction: String,
    ) {
        let total_frames = base_take.frame_count.max(shot.duration_frames);
        if self.project.repair(repair_id).is_none() {
            let after = if self.keep_after {
                RepairAfter::KeepAfter {
                    frame: self.after_anchor_frame.clamp(self.defect_end, total_frames),
                }
            } else {
                RepairAfter::RegenerateToCut {
                    keyframe: FileRef {
                        path: format!("keyframes/{repair_id}_cut.png"),
                        sha256: sha256_bytes(repair_id.as_bytes()),
                    },
                }
            };
            self.project.repairs.push(Repair {
                id: repair_id.to_string(),
                base_take_id: base_take.id.clone(),
                defect: [self.defect_start, self.defect_end],
                before_frame: self.before_anchor_frame,
                after,
                instruction,
                candidate_take_ids: Vec::new(),
                chosen_take_id: None,
            });
        }
        self.history.active_repair_id = Some(repair_id.to_string());

        let new_take = Take {
            id: new_take_id.to_string(),
            shot_id: shot.id.clone(),
            origin: TakeOrigin::Repaired,
            quality_tier: Some(shot.quality_tier),
            video: video_ref,
            in_frame: 0,
            frame_count: out_frames,
            parent_take_id: Some(base_take.id.clone()),
            repair_id: Some(repair_id.to_string()),
            recipe: Some(Recipe {
                engine: "mock_repair_bridge".to_string(),
                workflow_sha: "vcue_splice_synth_v1".to_string(),
                prompt: format!("mock_repair:{repair_id}"),
                seed: seed_for_tag(new_take_id),
                inputs: base_take.recipe.clone().map(|r| r.inputs).unwrap_or_default(),
                steps: None, role_inputs: Vec::new(),
            }),
            first_frame_sha256: shot
                .current_first_frame_sha256()
                .or_else(|| base_take.first_frame_sha256.clone()),
        };

        if self.project.append_take(new_take).is_ok() {
            if let Some(rep) = self.project.repair_mut(repair_id) {
                rep.candidate_take_ids.push(new_take_id.to_string());
            }
            self.history.tag_last_undo_created_media(&self.project);
            self.compare_take_id = Some(new_take_id.to_string());
            self.refresh_tier_summary();
            self.ensure_proxy_frame_sync(self.playhead_frame);
            self.dirty = true;
            let _ = self.persist_workspace();
        }
    }
}
