//! V8 Persistent Remarks Store (`vcue_remarks.json`, schema `vcue.remarks/v1`).
//!
//! Stores user remarks with auto-captured UI context (active tab, shot/frame, BGM candidate
//! & playback position) alongside agent replies and resolution status.

use crate::io::{load_json, save_json_atomic, SaveReport};
use crate::{ModelError, ModelResult};
use serde::{Deserialize, Serialize};
use std::path::Path;

pub const REMARKS_V1_FILENAME: &str = "vcue_remarks.json";
pub const SCHEMA_REMARKS_V1: &str = "vcue.remarks/v1";

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RemarkStatus {
    Open,
    Done,
    WontFix,
}

impl RemarkStatus {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Open => "open",
            Self::Done => "done",
            Self::WontFix => "wont_fix",
        }
    }

    pub fn parse_str(raw: &str) -> Result<Self, String> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "open" => Ok(Self::Open),
            "done" | "resolved" | "closed" => Ok(Self::Done),
            "wont_fix" | "wontfix" | "ignored" => Ok(Self::WontFix),
            other => Err(format!(
                "invalid remark status '{other}': expected open|done|wont_fix"
            )),
        }
    }
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RemarkContext {
    pub tab: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub shot_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub local_frame: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub global_frame: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub range_start_frame: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub range_end_frame: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub range_start_global: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub range_end_global: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub chapter_time_sec: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub video_path: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub bgm_candidate_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub bgm_label: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub bgm_pos_sec: Option<f64>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RemarkEntry {
    pub id: String,
    pub seq: u64,
    pub created_at: String,
    pub text: String,
    pub context: RemarkContext,
    pub status: RemarkStatus,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reply: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub replied_at: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub lico_session: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub lico_status: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fixed_watch_again: Option<bool>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RemarksStore {
    pub schema: String,
    #[serde(default)]
    pub next_seq: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub lico_session: Option<String>,
    #[serde(default)]
    pub remarks: Vec<RemarkEntry>,
}

pub type RemarksFile = RemarksStore;

impl Default for RemarksStore {
    fn default() -> Self {
        Self::new()
    }
}

impl RemarksStore {
    pub fn new() -> Self {
        Self {
            schema: SCHEMA_REMARKS_V1.to_string(),
            next_seq: 1,
            lico_session: None,
            remarks: Vec::new(),
        }
    }

    pub fn load(path: impl AsRef<Path>) -> ModelResult<Self> {
        let mut store: Self = load_json(path)?;
        if store.schema != SCHEMA_REMARKS_V1 {
            return Err(ModelError::Validation(format!(
                "invalid remarks schema '{}', expected '{}'",
                store.schema, SCHEMA_REMARKS_V1
            )));
        }
        let max_seq = store.remarks.iter().map(|r| r.seq).max().unwrap_or(0);
        if store.next_seq <= max_seq {
            store.next_seq = max_seq.saturating_add(1);
        }
        Ok(store)
    }

    pub fn save_atomic(&self, path: impl AsRef<Path>) -> ModelResult<SaveReport> {
        save_json_atomic(path, self)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn remarks_store_roundtrip_and_deny_unknown_fields() {
        let mut store = RemarksStore::new();
        store.remarks.push(RemarkEntry {
            id: "rem_0001".to_string(),
            seq: 1,
            created_at: "2026-12-28T09:00:00Z".to_string(),
            text: "Darken lighting slightly".to_string(),
            context: RemarkContext {
                tab: "video".to_string(),
                shot_id: Some("sh_01".to_string()),
                local_frame: Some(57),
                global_frame: Some(157),
                range_start_frame: Some(48),
                range_end_frame: Some(72),
                range_start_global: Some(148),
                range_end_global: Some(172),
                chapter_time_sec: Some(6.54),
                video_path: Some("media/takes/sh_01_imp_0001.mp4".to_string()),
                bgm_candidate_id: None,
                bgm_label: None,
                bgm_pos_sec: None,
            },
            status: RemarkStatus::Open,
            reply: None,
            replied_at: None,
            lico_session: None,
            lico_status: None,
            fixed_watch_again: None,
        });
        store.next_seq = 2;

        let json = serde_json::to_string_pretty(&store).expect("serialize");
        let parsed: RemarksStore = serde_json::from_str(&json).expect("deserialize");
        assert_eq!(parsed, store);

        let bad = r#"{"schema":"vcue.remarks/v1","next_seq":1,"remarks":[],"extra":true}"#;
        assert!(serde_json::from_str::<RemarksStore>(bad).is_err());
    }
}
