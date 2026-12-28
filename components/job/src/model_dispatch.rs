//! Phased production batch planner, deterministic ComfyUI payload compiler, safe GPU job ticket
//! preparation (enforcing `allow_live_gpu` and reserved GPU guards), and local drop resolver.

use crate::cluster::{ClusterDispatcher, ResolvedEndpoint, WorkloadKind};
use crate::models::{ModelBackendKind, ModelCatalog, ModelProfile, ModelStage};
use crate::{JobError, JobResult};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::BTreeSet;
use std::fs;
use std::path::{Path, PathBuf};
use vcue_model::{
    audit_project_tiers, contains_middle_dot, is_reserved_gpu_key, is_reserved_gpu_target,
    sha256_bytes, sha256_file, shots_needing_tier_pass, FileRef, GpuRole, ProjectV4, QualityTier,
};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ProductionPhase {
    DraftPass,
    StandardFillPass,
    HighlightHeroPass,
    RepairPass,
    FinalMasterExport,
}

impl ProductionPhase {
    pub fn label_ko(self) -> &'static str {
        match self {
            Self::DraftPass => "1단계 초안 패스",
            Self::StandardFillPass => "2단계 일반 채움 패스",
            Self::HighlightHeroPass => "3단계 하이라이트 히어로 패스",
            Self::RepairPass => "4단계 구간 수선 패스",
            Self::FinalMasterExport => "5단계 최종 마스터 출력",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PlannedStageJob {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub shot_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub line_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sheet_id: Option<String>,
    pub stage: ModelStage,
    pub tier: QualityTier,
    pub profile_model_id: String,
    pub candidates: u32,
    pub estimated_cost: u32,
    pub reason_ko: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct BatchProductionPlan {
    pub phase: ProductionPhase,
    pub jobs: Vec<PlannedStageJob>,
    pub total_cost_units: u32,
    pub estimated_peak_vram_gb: u32,
    pub blocked_by_gpu_lock: bool,
    pub warnings: Vec<String>,
}

struct PlanBuilder<'a> {
    catalog: &'a ModelCatalog,
    jobs: Vec<PlannedStageJob>,
    warnings: Vec<String>,
    peak_vram: u32,
    any_profile_uses_comfy: bool,
}

impl<'a> PlanBuilder<'a> {
    fn new(catalog: &'a ModelCatalog) -> Self {
        Self {
            catalog,
            jobs: Vec::new(),
            warnings: Vec::new(),
            peak_vram: 0,
            any_profile_uses_comfy: false,
        }
    }

    fn push_job(
        &mut self,
        shot_id: Option<String>,
        line_id: Option<String>,
        sheet_id: Option<String>,
        stage: ModelStage,
        tier: QualityTier,
        reason_ko: String,
    ) {
        match self.catalog.profile(stage, tier) {
            Some(profile) => {
                if profile.backend == ModelBackendKind::ComfyUiWorkflow {
                    self.any_profile_uses_comfy = true;
                }
                self.peak_vram = self.peak_vram.max(profile.estimated_vram_gb);
                let candidates = profile.candidates_per_run.max(1);
                let estimated_cost = profile.cost_weight.saturating_mul(candidates);
                self.jobs.push(PlannedStageJob {
                    shot_id,
                    line_id,
                    sheet_id,
                    stage,
                    tier,
                    profile_model_id: profile.model_id.clone(),
                    candidates,
                    estimated_cost,
                    reason_ko,
                });
            }
            None => {
                self.warnings.push(format!(
                    "모델 프로필 누락: stage={} tier={}",
                    stage.as_str(),
                    tier.as_str()
                ));
            }
        }
    }
}

/// Plans deterministic stage jobs for a given `ProductionPhase` using `ProjectV4` and `ModelCatalog`.
pub fn plan_production_phase(
    project: &ProjectV4,
    catalog: &ModelCatalog,
    phase: ProductionPhase,
) -> BatchProductionPlan {
    let mut b = PlanBuilder::new(catalog);

    match phase {
        ProductionPhase::DraftPass => {
            for line in &project.lines {
                if !line.subtitle_only && line.audio.is_none() {
                    b.push_job(
                        None,
                        Some(line.id.clone()),
                        None,
                        ModelStage::TtsVoice,
                        QualityTier::Draft,
                        format!("대사 '{}' 오디오 없음 (초안 음성 생성)", line.id),
                    );
                }
            }
            for shot_id in shots_needing_tier_pass(project, QualityTier::Draft) {
                b.push_job(
                    Some(shot_id.clone()),
                    None,
                    None,
                    ModelStage::VideoShot,
                    QualityTier::Draft,
                    format!("샷 '{}' 테이크 없음 (초안 영상 생성)", shot_id),
                );
            }
        }
        ProductionPhase::StandardFillPass => {
            let target_shots = shots_needing_tier_pass(project, QualityTier::Standard);
            let mut scheduled_lines = BTreeSet::new();
            let mut scheduled_sheets = BTreeSet::new();

            for line in &project.lines {
                if !line.subtitle_only && line.audio.is_none() && scheduled_lines.insert(line.id.clone()) {
                    b.push_job(
                        None,
                        Some(line.id.clone()),
                        None,
                        ModelStage::TtsVoice,
                        QualityTier::Standard,
                        format!("대사 '{}' 일반 음성 생성", line.id),
                    );
                    if catalog
                        .profile(ModelStage::TtsVoice, QualityTier::Standard)
                        .is_some_and(|p| p.require_prefilter_pass)
                    {
                        b.push_job(
                            None,
                            Some(line.id.clone()),
                            None,
                            ModelStage::AudioPrefilter,
                            QualityTier::Standard,
                            format!("대사 '{}' 오디오 사전 검증", line.id),
                        );
                    }
                }
            }

            for shot_id in target_shots {
                if let Some(shot) = project.shot(&shot_id) {
                    for sheet_id in &shot.sheet_ids {
                        if let Some(sheet) = project.sheet(sheet_id) {
                            if sheet.views.turnaround_count() < 4
                                && scheduled_sheets.insert(sheet.id.clone())
                            {
                                b.push_job(
                                    None,
                                    None,
                                    Some(sheet.id.clone()),
                                    ModelStage::CharacterSheet4View,
                                    QualityTier::Standard,
                                    format!("시트 '{}' 4면 보완 생성", sheet.id),
                                );
                            }
                        }
                    }
                }
                b.push_job(
                    Some(shot_id.clone()),
                    None,
                    None,
                    ModelStage::VideoShot,
                    QualityTier::Standard,
                    format!("샷 '{}' 일반 등급 영상 채움", shot_id),
                );
            }
        }
        ProductionPhase::HighlightHeroPass => {
            let target_shots = shots_needing_tier_pass(project, QualityTier::Highlight);
            let mut scheduled_lines = BTreeSet::new();
            let mut scheduled_sheets = BTreeSet::new();

            for shot_id in &target_shots {
                if let Some(shot) = project.shot(shot_id) {
                    for line_ref in &shot.lines {
                        if let Some(line) = project.line(&line_ref.line_id) {
                            if !line.subtitle_only && line.audio.is_none() && scheduled_lines.insert(line.id.clone()) {
                                b.push_job(
                                    Some(shot.id.clone()),
                                    Some(line.id.clone()),
                                    None,
                                    ModelStage::TtsVoice,
                                    QualityTier::Highlight,
                                    format!("하이라이트 샷 '{}' 대사 '{}' 음성 생성", shot.id, line.id),
                                );
                                b.push_job(
                                    Some(shot.id.clone()),
                                    Some(line.id.clone()),
                                    None,
                                    ModelStage::AudioPrefilter,
                                    QualityTier::Highlight,
                                    format!("하이라이트 대사 '{}' 정밀 사전 검증", line.id),
                                );
                            }
                        }
                    }

                    for sheet_id in &shot.sheet_ids {
                        if let Some(sheet) = project.sheet(sheet_id) {
                            let view_count = sheet.views.turnaround_count();
                            if view_count < 4 && scheduled_sheets.insert(sheet.id.clone()) {
                                b.push_job(
                                    Some(shot.id.clone()),
                                    None,
                                    Some(sheet.id.clone()),
                                    ModelStage::CharacterSheet4View,
                                    QualityTier::Highlight,
                                    format!(
                                        "하이라이트 샷 '{}'용 시트 '{}' 4면 완성 ({}/4)",
                                        shot.id, sheet.id, view_count
                                    ),
                                );
                            }
                            if !sheet.locked {
                                b.warnings.push(format!(
                                    "하이라이트 샷 '{}'의 시트 '{}'가 아직 잠기지 않았습니다",
                                    shot.id, sheet.id
                                ));
                            }
                        }
                    }

                    if catalog
                        .profile(ModelStage::VideoShot, QualityTier::Highlight)
                        .is_some_and(|p| p.requires_keyframe_approval)
                    {
                        b.push_job(
                            Some(shot.id.clone()),
                            None,
                            None,
                            ModelStage::ShotKeyframe,
                            QualityTier::Highlight,
                            format!("하이라이트 샷 '{}' 승인용 키프레임 생성", shot.id),
                        );
                    }
                    b.push_job(
                        Some(shot.id.clone()),
                        None,
                        None,
                        ModelStage::VideoShot,
                        QualityTier::Highlight,
                        format!("하이라이트 샷 '{}' H3 1280x720 히어로 영상 생성", shot.id),
                    );
                }
            }
        }
        ProductionPhase::RepairPass => {
            for repair in &project.repairs {
                if repair.chosen_take_id.is_some() {
                    continue;
                }
                let (shot_id, tier) = match project.take(&repair.base_take_id) {
                    Some(base_take) => {
                        let tier = project
                            .shot(&base_take.shot_id)
                            .map(|s| s.quality_tier)
                            .unwrap_or(QualityTier::Standard);
                        (Some(base_take.shot_id.clone()), tier)
                    }
                    None => {
                        b.warnings.push(format!(
                            "수선 '{}'의 기준 테이크 '{}'를 찾을 수 없습니다",
                            repair.id, repair.base_take_id
                        ));
                        (None, QualityTier::Standard)
                    }
                };
                b.push_job(
                    shot_id,
                    None,
                    None,
                    ModelStage::VideoRepairBridge,
                    tier,
                    format!(
                        "수선 '{}' 결함 구간 [{}, {}) 브리지 후보 생성",
                        repair.id, repair.defect[0], repair.defect[1]
                    ),
                );
            }
        }
        ProductionPhase::FinalMasterExport => {
            let tier_summary = audit_project_tiers(project);
            let impact = project.compute_change_impact();
            if tier_summary.missing_take_shots > 0 {
                b.warnings.push(format!(
                    "테이크 누락 샷 {}개가 있어 최종 출력이 보류됩니다",
                    tier_summary.missing_take_shots
                ));
            }
            if tier_summary.below_target_shots > 0 {
                b.warnings.push(format!(
                    "목표 등급 미달 샷 {}개가 남아 있습니다",
                    tier_summary.below_target_shots
                ));
            }
            if !impact.unapproved_shot_ids.is_empty() {
                b.warnings.push(format!(
                    "미승인 샷 {}개: {}",
                    impact.unapproved_shot_ids.len(),
                    impact.unapproved_shot_ids.join(", ")
                ));
            }
            if impact.stale_shot_count > 0 {
                b.warnings.push(format!(
                    "갱신 필요한 영상 {}개가 있습니다",
                    impact.stale_shot_count
                ));
            }
            if impact.stale_line_count > 0 {
                b.warnings.push(format!(
                    "오디오 누락 대사 {}개가 있습니다",
                    impact.stale_line_count
                ));
            }
        }
    }

    let total_cost_units = b
        .jobs
        .iter()
        .fold(0u32, |acc, j| acc.saturating_add(j.estimated_cost));

    let requires_live_gpu = !b.jobs.is_empty()
        && (catalog.active_backend == ModelBackendKind::ComfyUiWorkflow
            || b.any_profile_uses_comfy);
    let blocked_by_gpu_lock = requires_live_gpu && !catalog.allow_live_gpu;
    if blocked_by_gpu_lock {
        b.warnings.push(
            "실시간 GPU 제출 잠금 활성화됨(allow_live_gpu=false): 드라이런 티켓 생성만 허용됩니다"
                .to_string(),
        );
    }

    BatchProductionPlan {
        phase,
        jobs: b.jobs,
        total_cost_units,
        estimated_peak_vram_gb: b.peak_vram,
        blocked_by_gpu_lock,
        warnings: b.warnings,
    }
}

/// Deterministic input specification for compiling a ComfyUI prompt graph payload.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ComfyUiPayloadRequest {
    #[serde(default)]
    pub shot_id: Option<String>,
    pub prompt: String,
    #[serde(default)]
    pub negative_prompt: Vec<String>,
    pub seed: u64,
    #[serde(default)]
    pub frame_count: u32,
    #[serde(default)]
    pub inputs: Vec<FileRef>,
}

/// Deterministic ComfyUI prompt graph compiler. Never performs network IO.
pub struct ComfyUiPayloadBuilder;

impl ComfyUiPayloadBuilder {
    /// Compiles a complete, deterministic ComfyUI prompt graph JSON containing nodes for
    /// checkpoint/model, positive prompt, negative/forbid prompt, latent resolution/frames,
    /// seed/steps/cfg sampler, input bindings, VAE decode, and BT.709 output saving.
    pub fn build_payload(
        profile: &ModelProfile,
        req: &ComfyUiPayloadRequest,
    ) -> JobResult<Value> {
        if profile.model_id.trim().is_empty() {
            return Err(JobError::Task("profile.model_id must not be empty".to_string()));
        }
        if req.prompt.trim().is_empty() {
            return Err(JobError::Task("prompt must not be empty".to_string()));
        }
        if contains_middle_dot(&req.prompt)
            || req.negative_prompt.iter().any(|s| contains_middle_dot(s))
        {
            return Err(JobError::Task(
                "prompt or negative_prompt contains forbidden U+00B7 middle dot".to_string(),
            ));
        }

        let negative_joined = req.negative_prompt.join(", ");
        let shot_tag = req.shot_id.as_deref().unwrap_or("chapter");
        let filename_prefix = format!(
            "vcue_{}_{}_{}",
            shot_tag,
            profile.stage.as_str(),
            profile.tier.as_str()
        );
        let input_entries: Vec<Value> = req
            .inputs
            .iter()
            .map(|f| json!({ "path": f.path, "sha256": f.sha256 }))
            .collect();

        Ok(json!({
            "1": {
                "class_type": "CheckpointLoaderSimple",
                "inputs": {
                    "ckpt_name": profile.model_id,
                    "workflow_template": profile.workflow_template,
                    "workflow_sha": profile.workflow_sha
                }
            },
            "2": {
                "class_type": "CLIPTextEncode",
                "inputs": {
                    "text": req.prompt,
                    "clip": ["1", 1]
                }
            },
            "3": {
                "class_type": "CLIPTextEncode",
                "inputs": {
                    "text": negative_joined,
                    "clip": ["1", 1]
                }
            },
            "4": {
                "class_type": "EmptyLatentImage",
                "inputs": {
                    "width": profile.width,
                    "height": profile.height,
                    "batch_size": profile.candidates_per_run,
                    "frame_count": req.frame_count,
                    "fps": profile.fps,
                    "overlap_frames": profile.overlap_frames
                }
            },
            "5": {
                "class_type": "VcueInputBindings",
                "inputs": {
                    "stage": profile.stage.as_str(),
                    "tier": profile.tier.as_str(),
                    "shot_id": req.shot_id,
                    "files": input_entries
                }
            },
            "6": {
                "class_type": "KSampler",
                "inputs": {
                    "model": ["1", 0],
                    "positive": ["2", 0],
                    "negative": ["3", 0],
                    "latent_image": ["4", 0],
                    "bindings": ["5", 0],
                    "seed": req.seed,
                    "steps": profile.steps,
                    "cfg": profile.cfg_scale,
                    "sampler_name": "euler",
                    "scheduler": "normal",
                    "denoise": 1.0
                }
            },
            "7": {
                "class_type": "VAEDecode",
                "inputs": {
                    "samples": ["6", 0],
                    "vae": ["1", 2]
                }
            },
            "8": {
                "class_type": "VcueSaveOutput",
                "inputs": {
                    "images": ["7", 0],
                    "filename_prefix": filename_prefix,
                    "color_space": "bt709"
                }
            }
        }))
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum GpuTicketMode {
    DryRunQueued,
    ReadyForLiveSubmit,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct GpuJobTicket {
    pub mode: GpuTicketMode,
    pub live_submission_allowed: bool,
    pub stage: ModelStage,
    pub tier: QualityTier,
    pub model_id: String,
    pub workload_kind: WorkloadKind,
    pub target_endpoint: ResolvedEndpoint,
    pub payload: Value,
    pub payload_sha256: String,
    pub note: String,
}

/// Resolves an allowed target GPU via `ClusterDispatcher::discover_available_gpus` and builds
/// a deterministic ComfyUI job ticket.
///
/// Safety invariants:
/// - Strictly refuses `reserved-llm:gpu7`, `VCUE_RESERVED_GPUS`, `GpuRole::ReservedLlm`, `never_gpus`, and `allow=false`.
/// - Whenever `catalog.allow_live_gpu == false`:
///   - If `require_live == true`, returns `Err(JobError::ServerRefused(...))`.
///   - If `require_live == false`, returns a `GpuTicketMode::DryRunQueued` ticket only (never live).
/// - Never opens a socket or contacts any ComfyUI server.
#[allow(clippy::too_many_arguments)]
pub fn prepare_gpu_job_ticket(
    catalog: &ModelCatalog,
    dispatcher: &ClusterDispatcher,
    stage: ModelStage,
    tier: QualityTier,
    req: &ComfyUiPayloadRequest,
    preferred_node: Option<&str>,
    preferred_gpu: Option<u32>,
    require_live: bool,
) -> JobResult<GpuJobTicket> {
    catalog.validate()?;
    let profile = catalog.profile(stage, tier).ok_or_else(|| {
        JobError::Task(format!(
            "missing model profile for stage '{}' tier '{}'",
            stage, tier
        ))
    })?;

    let available = dispatcher.discover_available_gpus(profile.workload_kind);
    let endpoint = match (preferred_node, preferred_gpu) {
        (Some(node), Some(gpu)) => {
            if is_reserved_gpu_target(node, gpu) {
                return Err(JobError::ServerRefused(format!(
                    "refused to schedule reserved GPU '{node}:gpu{gpu}'"
                )));
            }
            let resolved = dispatcher.resolve(profile.workload_kind, Some(node), Some(gpu))?;
            if !available.iter().any(|ep| ep.gpu_key == resolved.gpu_key) {
                return Err(JobError::ServerRefused(format!(
                    "resolved GPU '{}' is not in discover_available_gpus",
                    resolved.gpu_key
                )));
            }
            resolved
        }
        (Some(node), None) => {
            let resolved = dispatcher.resolve(profile.workload_kind, Some(node), None)?;
            if !available.iter().any(|ep| ep.gpu_key == resolved.gpu_key) {
                return Err(JobError::ServerRefused(format!(
                    "resolved GPU '{}' is not in discover_available_gpus",
                    resolved.gpu_key
                )));
            }
            resolved
        }
        (None, Some(gpu)) => available
            .iter()
            .find(|ep| ep.gpu_index == gpu)
            .cloned()
            .ok_or_else(|| {
                JobError::ServerRefused(format!(
                    "no allowed GPU with index {} for workload {:?}",
                    gpu, profile.workload_kind
                ))
            })?,
        (None, None) => available.first().cloned().ok_or_else(|| {
            JobError::ServerRefused(format!(
                "no allowed GPU available via discover_available_gpus for workload {:?}",
                profile.workload_kind
            ))
        })?,
    };

    // Defense-in-depth invariant guard
    if is_reserved_gpu_target(&endpoint.node_id, endpoint.gpu_index)
        || is_reserved_gpu_key(&endpoint.gpu_key)
        || endpoint.role == GpuRole::ReservedLlm
    {
        return Err(JobError::ServerRefused(format!(
            "refused reserved GPU '{}'",
            endpoint.gpu_key
        )));
    }

    if !catalog.allow_live_gpu && require_live {
        return Err(JobError::ServerRefused(
            "live GPU submission refused: catalog.allow_live_gpu is false".to_string(),
        ));
    }
    if require_live || catalog.allow_live_gpu {
        vcue_model::validate_live_gpu_target(
            &endpoint.node_id,
            endpoint.gpu_index,
            &endpoint.gpu_key,
            endpoint.role,
        )
        .map_err(JobError::ServerRefused)?;
    }

    let payload = ComfyUiPayloadBuilder::build_payload(profile, req)?;
    let payload_bytes = serde_json::to_vec(&payload)?;
    let payload_sha256 = sha256_bytes(&payload_bytes);

    let (mode, live_submission_allowed, note) = if catalog.allow_live_gpu {
        (
            GpuTicketMode::ReadyForLiveSubmit,
            true,
            format!("GPU '{}' 제출 준비 완료", endpoint.gpu_key),
        )
    } else {
        (
            GpuTicketMode::DryRunQueued,
            false,
            format!(
                "드라이런 대기 티켓 생성됨 (allow_live_gpu=false, 대상 '{}')",
                endpoint.gpu_key
            ),
        )
    };

    Ok(GpuJobTicket {
        mode,
        live_submission_allowed,
        stage,
        tier,
        model_id: profile.model_id.clone(),
        workload_kind: profile.workload_kind,
        target_endpoint: endpoint,
        payload,
        payload_sha256,
        note,
    })
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ResolvedDropFile {
    pub shot_id: String,
    pub stage: ModelStage,
    pub tier: QualityTier,
    pub path: PathBuf,
    pub file_name: String,
    pub sha256: String,
}

/// Scans a local drop folder for files matching `{shot_id}_{stage}_{tier}*`.
#[derive(Debug, Clone)]
pub struct LocalFileDropResolver {
    root_dir: PathBuf,
}

impl LocalFileDropResolver {
    pub fn new(root_dir: impl AsRef<Path>) -> Self {
        Self {
            root_dir: root_dir.as_ref().to_path_buf(),
        }
    }

    pub fn root_dir(&self) -> &Path {
        &self.root_dir
    }

    pub fn expected_prefix(shot_id: &str, stage: ModelStage, tier: QualityTier) -> String {
        format!("{}_{}_{}", shot_id, stage.as_str(), tier.as_str())
    }

    pub fn find_matches(
        &self,
        shot_id: &str,
        stage: ModelStage,
        tier: QualityTier,
    ) -> JobResult<Vec<ResolvedDropFile>> {
        if !self.root_dir.exists() {
            return Ok(Vec::new());
        }
        let prefix = Self::expected_prefix(shot_id, stage, tier);
        let rd = fs::read_dir(&self.root_dir).map_err(|source| JobError::Io {
            path: self.root_dir.display().to_string(),
            source,
        })?;

        let mut matched_paths: Vec<(String, PathBuf)> = Vec::new();
        for entry in rd {
            let entry = entry.map_err(|source| JobError::Io {
                path: self.root_dir.display().to_string(),
                source,
            })?;
            let path = entry.path();
            if !path.is_file() {
                continue;
            }
            let Some(name) = entry.file_name().to_str().map(str::to_string) else {
                continue;
            };
            if name.starts_with('.') {
                continue;
            }
            if matches_drop_prefix(&name, &prefix) {
                matched_paths.push((name, path));
            }
        }
        matched_paths.sort_by(|a, b| a.0.cmp(&b.0));

        let mut results = Vec::with_capacity(matched_paths.len());
        for (file_name, path) in matched_paths {
            let sha256 = sha256_file(&path).map_err(JobError::Model)?;
            results.push(ResolvedDropFile {
                shot_id: shot_id.to_string(),
                stage,
                tier,
                path,
                file_name,
                sha256,
            });
        }
        Ok(results)
    }

    pub fn resolve_latest(
        &self,
        shot_id: &str,
        stage: ModelStage,
        tier: QualityTier,
    ) -> JobResult<Option<ResolvedDropFile>> {
        let mut matches = self.find_matches(shot_id, stage, tier)?;
        Ok(matches.pop())
    }

    pub fn scan_all_for_shot(&self, shot_id: &str) -> JobResult<Vec<ResolvedDropFile>> {
        let mut all = Vec::new();
        for stage in ModelStage::ALL {
            for tier in QualityTier::ALL {
                let mut found = self.find_matches(shot_id, stage, tier)?;
                all.append(&mut found);
            }
        }
        Ok(all)
    }
}

fn matches_drop_prefix(file_name: &str, prefix: &str) -> bool {
    let Some(rest) = file_name.strip_prefix(prefix) else {
        return false;
    };
    match rest.chars().next() {
        None => true,
        Some('.' | '_' | '-') => true,
        Some(_) => false,
    }
}
