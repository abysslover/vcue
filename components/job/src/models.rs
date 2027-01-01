//! Pluggable model registry (`vcue.models/v1`, `vcue_models.json`) defining 7 pipeline stages
//! across 3 quality tiers (`Draft` / `Standard` / `Highlight`) with pre-GPU safety defaults.

use crate::{JobError, JobResult, WorkloadKind};
use serde::{Deserialize, Serialize};
use std::collections::BTreeSet;
use std::fmt;
use std::path::Path;
use vcue_model::{
    contains_middle_dot, load_json, save_json_atomic, save_json_atomic_no_fsync, sha256_bytes,
    QualityTier, SaveReport,
};

pub const SCHEMA_MODELS_V1: &str = "vcue.models/v1";
pub const MODELS_V1_FILENAME: &str = "vcue_models.json";

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ModelStage {
    TtsVoice,
    BgmMusic,
    CharacterSheet4View,
    ShotKeyframe,
    VideoShot,
    VideoRepairBridge,
    AudioPrefilter,
}

impl ModelStage {
    pub const ALL: [ModelStage; 7] = [
        ModelStage::TtsVoice,
        ModelStage::BgmMusic,
        ModelStage::CharacterSheet4View,
        ModelStage::ShotKeyframe,
        ModelStage::VideoShot,
        ModelStage::VideoRepairBridge,
        ModelStage::AudioPrefilter,
    ];

    pub fn as_str(self) -> &'static str {
        match self {
            Self::TtsVoice => "tts_voice",
            Self::BgmMusic => "bgm_music",
            Self::CharacterSheet4View => "character_sheet_4view",
            Self::ShotKeyframe => "shot_keyframe",
            Self::VideoShot => "video_shot",
            Self::VideoRepairBridge => "video_repair_bridge",
            Self::AudioPrefilter => "audio_prefilter",
        }
    }

    pub fn label_ko(self) -> &'static str {
        match self {
            Self::TtsVoice => "대사 음성 합성",
            Self::BgmMusic => "배경 음악 생성",
            Self::CharacterSheet4View => "캐릭터 4면 시트",
            Self::ShotKeyframe => "샷 키프레임",
            Self::VideoShot => "샷 영상 생성",
            Self::VideoRepairBridge => "구간 수선 브리지",
            Self::AudioPrefilter => "오디오 사전 검증",
        }
    }

    pub fn is_visual(self) -> bool {
        matches!(
            self,
            Self::CharacterSheet4View
                | Self::ShotKeyframe
                | Self::VideoShot
                | Self::VideoRepairBridge
        )
    }

    pub fn is_video(self) -> bool {
        matches!(self, Self::VideoShot | Self::VideoRepairBridge)
    }

    pub fn default_workload_kind(self) -> WorkloadKind {
        match self {
            Self::TtsVoice | Self::BgmMusic | Self::AudioPrefilter => WorkloadKind::AudioLipsync,
            Self::CharacterSheet4View | Self::ShotKeyframe => WorkloadKind::General,
            Self::VideoShot | Self::VideoRepairBridge => WorkloadKind::VideoSegment,
        }
    }
}

impl fmt::Display for ModelStage {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum ModelBackendKind {
    #[default]
    MockSynthetic,
    LocalFileDrop,
    ComfyUiWorkflow,
    ExternalCli,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ModelProfile {
    pub stage: ModelStage,
    pub tier: QualityTier,
    pub model_id: String,
    pub display_name_ko: String,
    pub backend: ModelBackendKind,
    pub workflow_template: String,
    pub workflow_sha: String,
    pub width: u32,
    pub height: u32,
    pub fps: u32,
    pub steps: u32,
    pub cfg_scale: f32,
    pub candidates_per_run: u32,
    pub overlap_frames: u32,
    pub estimated_vram_gb: u32,
    pub cost_weight: u32,
    pub requires_4view_sheet: bool,
    pub requires_keyframe_approval: bool,
    pub require_prefilter_pass: bool,
    pub workload_kind: WorkloadKind,
    #[serde(default, skip_serializing_if = "Option::is_none")] pub min_vram_gib: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")] pub quant: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")] pub preferred_resolution: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")] pub source_provenance: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TtsProviderEntry {
    pub id: String,
    pub display_name: String,
    #[serde(default = "default_tts_voice_profile")] pub voice_profile: String,
    #[serde(default = "default_tts_fx_chain")] pub fx_chain: String,
    #[serde(default = "default_tts_sample_rate")] pub sample_rate: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")] pub endpoint: Option<String>,
    #[serde(default)] pub default: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")] pub min_vram_gib: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")] pub quant: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")] pub preferred_resolution: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")] pub source_provenance: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct StillProviderEntry {
    pub id: String,
    pub display_name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")] pub mode: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")] pub endpoint: Option<String>,
    #[serde(default)] pub default: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")] pub min_vram_gib: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")] pub quant: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")] pub preferred_resolution: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")] pub source_provenance: Option<String>,
}

fn default_tts_voice_profile() -> String { "default".to_string() }
fn default_tts_fx_chain() -> String { "none".to_string() }
fn default_tts_sample_rate() -> u32 { 48_000 }
fn opt_s(s: &str) -> Option<String> { Some(s.to_string()) }

pub fn default_tts_providers() -> Vec<TtsProviderEntry> {
    let e = |id: &str, name: &str, vp: &str, fx: &str, def: bool, vram: u32, q: Option<&str>, prov: Option<&str>| TtsProviderEntry {
        id: id.into(), display_name: name.into(), voice_profile: vp.into(), fx_chain: fx.into(),
        sample_rate: 48_000, endpoint: None, default: def, min_vram_gib: Some(vram),
        quant: q.map(str::to_string), preferred_resolution: None, source_provenance: prov.map(str::to_string),
    };
    vec![
        e("mock", "Mock Synthetic TTS", "default", "none", true, 0, None, None),
        e("supertonic-3", "Supertonic-3", "god_deep_v1", "god_cathedral_v1", false, 4, Some("fp16"), Some("supertonic-3-builtin")),
        e("drop", "Local File Drop TTS", "default", "none", false, 0, None, None),
    ]
}

pub fn default_still_providers() -> Vec<StillProviderEntry> {
    let e = |id: &str, name: &str, mode: &str, def: bool, vram: u32, q: Option<&str>, prov: &str| StillProviderEntry {
        id: id.into(), display_name: name.into(), mode: Some(mode.into()), endpoint: None, default: def,
        min_vram_gib: Some(vram), quant: q.map(str::to_string),
        preferred_resolution: opt_s("1024x1024"), source_provenance: opt_s(prov),
    };
    vec![
        e("p-image-oss", "P-Image OSS", "txt2img", true, 24, Some("w4a8"), "p-image-oss-builtin"),
        e("qwen-edit", "Qwen Image Edit", "img_edit", false, 16, Some("fp8"), "qwen-edit-builtin"),
        e("ideogram-4.6", "Ideogram 4.6", "txt2img", false, 0, None, "ideogram-4.6-api"),
    ]
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ModelCatalog {
    pub schema: String,
    #[serde(default, skip_serializing_if = "Option::is_none")] pub catalog_version: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")] pub source_provenance: Option<String>,
    #[serde(default)] pub allow_live_gpu: bool,
    #[serde(default)] pub active_backend: ModelBackendKind,
    pub local_drop_dir: String,
    pub profiles: Vec<ModelProfile>,
    #[serde(default = "default_tts_providers")] pub tts_providers: Vec<TtsProviderEntry>,
    #[serde(default = "default_still_providers")] pub still_providers: Vec<StillProviderEntry>,
}

impl Default for ModelCatalog {
    fn default() -> Self {
        Self::default_pre_gpu()
    }
}

impl ModelCatalog {
    /// Pre-GPU default catalog covering all 7 stages x 3 tiers (21 profiles) with
    /// `allow_live_gpu = false` and `active_backend = MockSynthetic`.
    pub fn default_pre_gpu() -> Self {
        let mut profiles = Vec::with_capacity(ModelStage::ALL.len() * QualityTier::ALL.len());
        for stage in ModelStage::ALL {
            for tier in QualityTier::ALL {
                profiles.push(build_default_profile(stage, tier));
            }
        }
        Self {
            schema: SCHEMA_MODELS_V1.to_string(),
            catalog_version: opt_s("0.0.62"),
            source_provenance: opt_s("vcue-builtin-defaults"),
            allow_live_gpu: false,
            active_backend: ModelBackendKind::MockSynthetic,
            local_drop_dir: "drop_inbox".to_string(),
            profiles,
            tts_providers: default_tts_providers(),
            still_providers: default_still_providers(),
        }
    }

    pub fn tts_provider(&self, id: &str) -> Option<&TtsProviderEntry> {
        self.tts_providers.iter().find(|p| p.id.eq_ignore_ascii_case(id))
    }

    pub fn default_tts_provider(&self) -> Option<&TtsProviderEntry> {
        self.tts_providers.iter().find(|p| p.default).or_else(|| self.tts_providers.first())
    }

    pub fn still_provider(&self, id: &str) -> Option<&StillProviderEntry> {
        self.still_providers.iter().find(|p| p.id.eq_ignore_ascii_case(id))
    }

    pub fn load(path: impl AsRef<Path>) -> JobResult<Self> {
        let catalog: Self = load_json(path).map_err(JobError::Model)?;
        catalog.validate()?;
        Ok(catalog)
    }

    pub fn save_atomic(&self, path: impl AsRef<Path>) -> JobResult<SaveReport> {
        self.validate()?;
        save_json_atomic(path, self).map_err(JobError::Model)
    }

    pub fn save_atomic_no_fsync(&self, path: impl AsRef<Path>) -> JobResult<SaveReport> {
        self.validate()?;
        save_json_atomic_no_fsync(path, self).map_err(JobError::Model)
    }

    pub fn profile(&self, stage: ModelStage, tier: QualityTier) -> Option<&ModelProfile> {
        self.profiles
            .iter()
            .find(|p| p.stage == stage && p.tier == tier)
    }

    pub fn profile_mut(&mut self, stage: ModelStage, tier: QualityTier) -> Option<&mut ModelProfile> {
        self.profiles
            .iter_mut()
            .find(|p| p.stage == stage && p.tier == tier)
    }

    pub fn validate(&self) -> JobResult<()> {
        if self.schema != SCHEMA_MODELS_V1 {
            return Err(JobError::Task(format!(
                "invalid model catalog schema '{}', expected '{}'",
                self.schema, SCHEMA_MODELS_V1
            )));
        }
        if self.local_drop_dir.trim().is_empty() {
            return Err(JobError::Task(
                "local_drop_dir must not be empty".to_string(),
            ));
        }
        if contains_middle_dot(&self.local_drop_dir) {
            return Err(JobError::Task(
                "local_drop_dir contains forbidden U+00B7 middle dot".to_string(),
            ));
        }

        let mut seen = BTreeSet::new();
        for p in &self.profiles {
            if !seen.insert((p.stage, p.tier)) {
                return Err(JobError::Task(format!(
                    "duplicate model profile for stage '{}' tier '{}'",
                    p.stage, p.tier
                )));
            }
            validate_profile(p)?;
        }

        for stage in ModelStage::ALL {
            for tier in QualityTier::ALL {
                if !seen.contains(&(stage, tier)) {
                    return Err(JobError::Task(format!(
                        "missing model profile for stage '{}' tier '{}'",
                        stage, tier
                    )));
                }
            }
        }
        if self.catalog_version.as_deref().is_some_and(contains_middle_dot)
            || self.source_provenance.as_deref().is_some_and(contains_middle_dot)
        {
            return Err(JobError::Task("catalog metadata contains forbidden U+00B7".to_string()));
        }
        for p in &self.tts_providers {
            if p.id.trim().is_empty() || p.sample_rate == 0 || contains_middle_dot(&p.id)
                || contains_middle_dot(&p.display_name) || contains_middle_dot(&p.voice_profile)
                || contains_middle_dot(&p.fx_chain)
                || p.quant.as_deref().is_some_and(contains_middle_dot)
                || p.preferred_resolution.as_deref().is_some_and(contains_middle_dot)
                || p.source_provenance.as_deref().is_some_and(contains_middle_dot)
            {
                return Err(JobError::Task(format!("invalid tts_provider entry '{}'", p.id)));
            }
        }
        for p in &self.still_providers {
            if p.id.trim().is_empty() || contains_middle_dot(&p.id)
                || contains_middle_dot(&p.display_name)
                || p.quant.as_deref().is_some_and(contains_middle_dot)
                || p.preferred_resolution.as_deref().is_some_and(contains_middle_dot)
                || p.source_provenance.as_deref().is_some_and(contains_middle_dot)
            {
                return Err(JobError::Task(format!("invalid still_provider entry '{}'", p.id)));
            }
        }
        Ok(())
    }
}

fn validate_profile(p: &ModelProfile) -> JobResult<()> {
    if p.model_id.trim().is_empty() {
        return Err(JobError::Task(format!(
            "profile ({}, {}) model_id must not be empty",
            p.stage, p.tier
        )));
    }
    if p.display_name_ko.trim().is_empty() {
        return Err(JobError::Task(format!(
            "profile ({}, {}) display_name_ko must not be empty",
            p.stage, p.tier
        )));
    }
    if p.workflow_template.trim().is_empty() || p.workflow_sha.trim().is_empty() {
        return Err(JobError::Task(format!(
            "profile ({}, {}) workflow_template and workflow_sha must not be empty",
            p.stage, p.tier
        )));
    }
    for s in [
        p.model_id.as_str(),
        p.display_name_ko.as_str(),
        p.workflow_template.as_str(),
        p.workflow_sha.as_str(),
    ] {
        if contains_middle_dot(s) {
            return Err(JobError::Task(format!(
                "profile ({}, {}) contains forbidden U+00B7 middle dot",
                p.stage, p.tier
            )));
        }
    }
    if p.steps == 0 {
        return Err(JobError::Task(format!(
            "profile ({}, {}) steps must be > 0",
            p.stage, p.tier
        )));
    }
    if !p.cfg_scale.is_finite() || p.cfg_scale <= 0.0 {
        return Err(JobError::Task(format!(
            "profile ({}, {}) cfg_scale must be finite and > 0",
            p.stage, p.tier
        )));
    }
    if p.candidates_per_run == 0 {
        return Err(JobError::Task(format!(
            "profile ({}, {}) candidates_per_run must be >= 1",
            p.stage, p.tier
        )));
    }
    if p.cost_weight == 0 {
        return Err(JobError::Task(format!(
            "profile ({}, {}) cost_weight must be >= 1",
            p.stage, p.tier
        )));
    }
    if p.stage.is_visual() && (p.width == 0 || p.height == 0) {
        return Err(JobError::Task(format!(
            "visual profile ({}, {}) requires non-zero width and height",
            p.stage, p.tier
        )));
    }
    if p.stage.is_video() && (p.fps == 0 || p.overlap_frames == 0) {
        return Err(JobError::Task(format!(
            "video profile ({}, {}) requires non-zero fps and overlap_frames",
            p.stage, p.tier
        )));
    }
    Ok(())
}

fn build_default_profile(stage: ModelStage, tier: QualityTier) -> ModelProfile {
    let overlap_frames = match tier {
        QualityTier::Draft => 15,
        QualityTier::Standard => 17,
        QualityTier::Highlight => 22,
    };
    let cost_weight = tier.cost_weight();
    let workload_kind = stage.default_workload_kind();
    let backend = ModelBackendKind::MockSynthetic;

    let (
        model_id,
        display_name_ko,
        workflow_template,
        width,
        height,
        fps,
        steps,
        cfg_scale,
        candidates_per_run,
        estimated_vram_gb,
        requires_4view_sheet,
        requires_keyframe_approval,
        require_prefilter_pass,
    ) = match (stage, tier) {
        (ModelStage::TtsVoice, QualityTier::Draft) => (
            "tts_fast_draft_v1",
            "음성 초안 고속 합성",
            "workflows/tts_voice_draft.json",
            0,
            0,
            0,
            8,
            1.0,
            1,
            4,
            false,
            false,
            false,
        ),
        (ModelStage::TtsVoice, QualityTier::Standard) => (
            "tts_balanced_std_v1",
            "음성 일반 균형 합성",
            "workflows/tts_voice_standard.json",
            0,
            0,
            0,
            16,
            1.5,
            1,
            6,
            false,
            false,
            true,
        ),
        (ModelStage::TtsVoice, QualityTier::Highlight) => (
            "tts_hero_expressive_v1",
            "음성 하이라이트 감정 합성",
            "workflows/tts_voice_highlight.json",
            0,
            0,
            0,
            24,
            2.0,
            3,
            8,
            false,
            false,
            true,
        ),
        (ModelStage::BgmMusic, QualityTier::Draft) => (
            "bgm_sketch_draft_v1",
            "배경음악 초안 스케치",
            "workflows/bgm_music_draft.json",
            0,
            0,
            0,
            16,
            3.0,
            1,
            6,
            false,
            false,
            false,
        ),
        (ModelStage::BgmMusic, QualityTier::Standard) => (
            "bgm_score_std_v1",
            "배경음악 일반 스코어",
            "workflows/bgm_music_standard.json",
            0,
            0,
            0,
            32,
            4.0,
            1,
            8,
            false,
            false,
            true,
        ),
        (ModelStage::BgmMusic, QualityTier::Highlight) => (
            "bgm_master_hero_v1",
            "배경음악 하이라이트 마스터",
            "workflows/bgm_music_highlight.json",
            0,
            0,
            0,
            48,
            5.0,
            3,
            12,
            false,
            false,
            true,
        ),
        (ModelStage::CharacterSheet4View, QualityTier::Draft) => (
            "sheet4_draft_v1",
            "4면 시트 초안 생성",
            "workflows/sheet_4view_draft.json",
            512,
            512,
            0,
            12,
            4.5,
            1,
            6,
            false,
            false,
            false,
        ),
        (ModelStage::CharacterSheet4View, QualityTier::Standard) => (
            "sheet4_std_v1",
            "4면 시트 일반 생성",
            "workflows/sheet_4view_standard.json",
            768,
            768,
            0,
            22,
            5.5,
            2,
            10,
            true,
            false,
            false,
        ),
        (ModelStage::CharacterSheet4View, QualityTier::Highlight) => (
            "sheet4_hero_v1",
            "4면 시트 하이라이트 정밀",
            "workflows/sheet_4view_highlight.json",
            1024,
            1024,
            0,
            32,
            6.5,
            3,
            16,
            true,
            true,
            false,
        ),
        (ModelStage::ShotKeyframe, QualityTier::Draft) => (
            "keyframe_fast_480_v1",
            "키프레임 초안 480x272",
            "workflows/shot_keyframe_draft.json",
            480,
            272,
            0,
            10,
            4.0,
            1,
            6,
            false,
            false,
            false,
        ),
        (ModelStage::ShotKeyframe, QualityTier::Standard) => (
            "keyframe_std_672_v1",
            "키프레임 일반 672x384",
            "workflows/shot_keyframe_standard.json",
            672,
            384,
            0,
            20,
            5.5,
            2,
            10,
            true,
            false,
            false,
        ),
        (ModelStage::ShotKeyframe, QualityTier::Highlight) => (
            "keyframe_hero_1280_v1",
            "키프레임 하이라이트 1280x720",
            "workflows/shot_keyframe_highlight.json",
            1280,
            720,
            0,
            32,
            6.5,
            3,
            16,
            true,
            true,
            false,
        ),
        (ModelStage::VideoShot, QualityTier::Draft) => (
            "video_draft_480p_v1",
            "영상 초안 480x272 고속",
            "workflows/video_shot_draft.json",
            480,
            272,
            24,
            12,
            4.0,
            1,
            8,
            false,
            false,
            false,
        ),
        (ModelStage::VideoShot, QualityTier::Standard) => (
            "video_std_672p_wan_v1",
            "영상 일반 672x384 균형",
            "workflows/video_shot_standard.json",
            672,
            384,
            24,
            24,
            5.5,
            1,
            14,
            true,
            false,
            true,
        ),
        (ModelStage::VideoShot, QualityTier::Highlight) => (
            "video_hero_1280p_h3_v1",
            "영상 하이라이트 1280x720 H3",
            "workflows/video_shot_highlight_h3.json",
            1280,
            720,
            24,
            36,
            6.5,
            3,
            22,
            true,
            true,
            true,
        ),
        (ModelStage::VideoRepairBridge, QualityTier::Draft) => (
            "repair_draft_480p_v1",
            "수선 브리지 초안 480x272",
            "workflows/video_repair_draft.json",
            480,
            272,
            24,
            14,
            4.5,
            1,
            8,
            false,
            false,
            false,
        ),
        (ModelStage::VideoRepairBridge, QualityTier::Standard) => (
            "repair_std_672p_v1",
            "수선 브리지 일반 672x384",
            "workflows/video_repair_standard.json",
            672,
            384,
            24,
            24,
            5.5,
            2,
            16,
            true,
            false,
            true,
        ),
        (ModelStage::VideoRepairBridge, QualityTier::Highlight) => (
            "repair_hero_1280p_h3_v1",
            "수선 브리지 하이라이트 1280x720 H3",
            "workflows/video_repair_highlight_h3.json",
            1280,
            720,
            24,
            36,
            6.5,
            3,
            22,
            true,
            true,
            true,
        ),
        (ModelStage::AudioPrefilter, QualityTier::Draft) => (
            "prefilter_vad_draft_v1",
            "오디오 초안 VAD 검증",
            "workflows/audio_prefilter_draft.json",
            0,
            0,
            0,
            1,
            1.0,
            1,
            2,
            false,
            false,
            true,
        ),
        (ModelStage::AudioPrefilter, QualityTier::Standard) => (
            "prefilter_vad_std_v1",
            "오디오 일반 VAD/클리핑 검증",
            "workflows/audio_prefilter_standard.json",
            0,
            0,
            0,
            2,
            1.0,
            1,
            4,
            false,
            false,
            true,
        ),
        (ModelStage::AudioPrefilter, QualityTier::Highlight) => (
            "prefilter_vad_hero_v1",
            "오디오 하이라이트 정밀 검증",
            "workflows/audio_prefilter_highlight.json",
            0,
            0,
            0,
            4,
            1.0,
            3,
            6,
            false,
            false,
            true,
        ),
    };

    let sha_seed = format!(
        "{SCHEMA_MODELS_V1}:{}:{}:{model_id}:{workflow_template}:{width}x{height}@{fps}:{overlap_frames}",
        stage.as_str(),
        tier.as_str()
    );
    let workflow_sha = sha256_bytes(sha_seed.as_bytes());

    ModelProfile {
        stage,
        tier,
        model_id: model_id.to_string(),
        display_name_ko: display_name_ko.to_string(),
        backend,
        workflow_template: workflow_template.to_string(),
        workflow_sha,
        width,
        height,
        fps,
        steps,
        cfg_scale,
        candidates_per_run,
        overlap_frames,
        estimated_vram_gb,
        cost_weight,
        requires_4view_sheet,
        requires_keyframe_approval,
        require_prefilter_pass,
        workload_kind,
        min_vram_gib: Some(estimated_vram_gb),
        quant: None,
        preferred_resolution: (width > 0 && height > 0).then(|| format!("{width}x{height}")),
        source_provenance: None,
    }
}
