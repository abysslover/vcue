//! Chapter-level BGM mixing configuration (smooth God-speech ducking, quiet-passage lift)
//! and explicit shot-anchored BGM dip descriptors.

use crate::v4::{ProjectV4, ShotAnchor};
use serde::{Deserialize, Serialize};

fn default_under_talk_db() -> f32 {
    -9.0
}

fn default_god_fade_down_ms() -> u32 {
    2000
}

fn default_god_fade_up_ms() -> u32 {
    3000
}

fn default_min_gap_to_raise_ms() -> u32 {
    6000
}

fn default_quiet_lift_max_db() -> f32 {
    9.0
}

fn default_dip_fade_down_ms() -> u32 {
    1200
}

fn default_dip_fade_up_ms() -> u32 {
    2000
}

/// Optional chapter-wide BGM mixing curve parameters.
///
/// When `Chapter.bgm_mix` is `None` or `under_god_db` is `None`, legacy hard-mute (`0.0`
/// digital silence) applies during God's speech. When `under_god_db` is `Some(db)`, smoothstep
/// attenuation with gap merging and optional quiet-passage lift applies instead.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct BgmMixConfig {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub under_god_db: Option<f32>,
    #[serde(default = "default_under_talk_db")]
    pub under_talk_db: f32,
    #[serde(default = "default_god_fade_down_ms")]
    pub god_fade_down_ms: u32,
    #[serde(default = "default_god_fade_up_ms")]
    pub god_fade_up_ms: u32,
    #[serde(default = "default_min_gap_to_raise_ms")]
    pub min_gap_to_raise_ms: u32,
    #[serde(default = "default_quiet_lift_max_db")]
    pub quiet_lift_max_db: f32,
}

impl Default for BgmMixConfig {
    fn default() -> Self {
        Self {
            under_god_db: None,
            under_talk_db: default_under_talk_db(),
            god_fade_down_ms: default_god_fade_down_ms(),
            god_fade_up_ms: default_god_fade_up_ms(),
            min_gap_to_raise_ms: default_min_gap_to_raise_ms(),
            quiet_lift_max_db: default_quiet_lift_max_db(),
        }
    }
}

/// Explicit shot-anchored BGM level dip (e.g., hushed dramatic beat or SFX moment).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct BgmDip {
    pub id: String,
    pub start: ShotAnchor,
    pub end: ShotAnchor,
    pub db: f32,
    #[serde(default = "default_dip_fade_down_ms")]
    pub fade_down_ms: u32,
    #[serde(default = "default_dip_fade_up_ms")]
    pub fade_up_ms: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
}

impl ProjectV4 {
    /// Resolves a `BgmDip`'s shot-anchored start and end to absolute chapter frame indices.
    pub fn resolve_bgm_dip_frames(&self, dip: &BgmDip) -> Option<(u32, u32)> {
        let spans = self.computed_shot_spans();
        let start_span = spans.iter().find(|s| s.shot_id == dip.start.shot_id)?;
        let end_span = spans.iter().find(|s| s.shot_id == dip.end.shot_id)?;
        let start_frame = start_span
            .start_frame
            .saturating_add(dip.start.offset_frames);
        let end_frame = end_span
            .start_frame
            .saturating_add(dip.end.offset_frames);
        if end_frame <= start_frame {
            return None;
        }
        Some((start_frame, end_frame))
    }
}
