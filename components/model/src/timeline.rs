use crate::CanonicalAngle;
use serde::{Deserialize, Serialize};

fn default_fps() -> u32 {
    24
}

fn default_width() -> u32 {
    1344
}

fn default_height() -> u32 {
    768
}

fn default_head_trim() -> u32 {
    9
}

fn default_overlap_frames() -> u32 {
    15
}

fn default_fade_ms() -> u32 {
    120
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum LatentGrid {
    /// MiniMax H3 latent cadence: `17k + 5`.
    H3,
    /// Wan latent cadence: `4k + 1`.
    Wan,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ColorSpace {
    #[default]
    Bt709,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SegmentStatus {
    #[default]
    Planned,
    AudioReady,
    Blocked,
    Rendered,
    Spliced,
    Approved,
    NeedsRepair,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AudioCue {
    pub id: String,
    pub speaker: String,
    pub text: String,
    #[serde(default)]
    pub tts_text: Option<String>,
    #[serde(default)]
    pub wav_path: Option<String>,
    pub start_ms: u64,
    pub end_ms: u64,
    #[serde(default)]
    pub speech_spans_ms: Vec<[u64; 2]>,
    #[serde(default)]
    pub silence_clamped: bool,
    #[serde(default = "default_fade_ms")]
    pub fade_ms: u32,
}

impl AudioCue {
    pub fn duration_ms(&self) -> u64 {
        self.end_ms.saturating_sub(self.start_ms)
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PngLedgerEntry {
    pub frame_index: u32,
    pub path: String,
    #[serde(default)]
    pub sha256: Option<String>,
    #[serde(default)]
    pub color_space: ColorSpace,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RoiBox {
    pub x: u32,
    pub y: u32,
    pub width: u32,
    pub height: u32,
}

/// Genesis One-Take Frame-Anchored Repair record attached to a micro-segment.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct OneTakeRepair {
    pub id: String,
    pub segment_id: String,
    pub prior_clean_frame: u32,
    pub prior_clean_png: String,
    pub next_keyframe: u32,
    pub next_keyframe_png: String,
    #[serde(default)]
    pub bridge_take: Option<String>,
    pub splice_span: [u32; 2],
    #[serde(default = "default_overlap_frames")]
    pub overlap_frames: u32,
    #[serde(default)]
    pub seam_psnr_db: Option<f64>,
    #[serde(default)]
    pub roi_crop: Option<RoiBox>,
    pub reason: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct MicroSegment {
    pub id: String,
    pub scene_id: String,
    pub shot_id: String,
    pub order: u32,
    pub start_frame: u32,
    pub duration_frames: u32,
    pub render_frames: u32,
    #[serde(default = "default_head_trim")]
    pub head_trim_frames: u32,
    pub grid: LatentGrid,
    #[serde(default)]
    pub audio_cue_ids: Vec<String>,
    #[serde(default)]
    pub character_ids: Vec<String>,
    #[serde(default)]
    pub active_views: Vec<CanonicalAngle>,
    #[serde(default)]
    pub color_space: ColorSpace,
    #[serde(default)]
    pub png_ledger_dir: Option<String>,
    #[serde(default)]
    pub png_ledger: Vec<PngLedgerEntry>,
    #[serde(default)]
    pub must_review: bool,
    #[serde(default)]
    pub status: SegmentStatus,
    #[serde(default)]
    pub repairs: Vec<OneTakeRepair>,
}

/// Audio-First Master Clock and Micro-Segment Ledger stored in `vcue_timeline.json`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Timeline {
    pub schema: String,
    pub id: String,
    #[serde(default = "default_fps")]
    pub fps: u32,
    #[serde(default = "default_width")]
    pub width: u32,
    #[serde(default = "default_height")]
    pub height: u32,
    #[serde(default)]
    pub color_space: ColorSpace,
    #[serde(default)]
    pub audio_cues: Vec<AudioCue>,
    #[serde(default)]
    pub segments: Vec<MicroSegment>,
    #[serde(default)]
    pub bgm_cue_id: Option<String>,
}

impl Timeline {
    pub fn total_frames(&self) -> u32 {
        self.segments
            .iter()
            .map(|s| s.start_frame.saturating_add(s.duration_frames))
            .max()
            .unwrap_or(0)
    }

    pub fn segment(&self, id: &str) -> Option<&MicroSegment> {
        self.segments.iter().find(|s| s.id == id)
    }

    pub fn segment_mut(&mut self, id: &str) -> Option<&mut MicroSegment> {
        self.segments.iter_mut().find(|s| s.id == id)
    }
}
