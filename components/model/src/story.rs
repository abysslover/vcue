use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SayMode {
    Voice,
    SubtitleOnly,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TtsChangeKind {
    Pronounce,
    Comma,
    Spacing,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TtsChange {
    pub kind: TtsChangeKind,
    #[serde(default)]
    pub from: Option<String>,
    #[serde(default)]
    pub to: Option<String>,
    #[serde(default)]
    pub after: Option<String>,
    pub why: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ReadingItem {
    pub id: String,
    pub verse: String,
    pub speaker: String,
    pub text: String,
    pub text_en: String,
    pub say: SayMode,
    #[serde(default)]
    pub subtitle_only_because: Option<String>,
    #[serde(default)]
    pub tts_text: Option<String>,
    #[serde(default)]
    pub tts_changes: Vec<TtsChange>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AdaptedItem {
    pub id: String,
    pub shot_id: String,
    pub speaker: String,
    pub text: String,
    pub text_en: String,
    pub tag: String,
    pub why: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CanonOverride {
    pub verse: String,
    pub from: String,
    pub to: String,
    pub why: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct StoryDoc {
    pub schema: String,
    pub id: String,
    pub book: String,
    pub chapter: u32,
    pub title_ko: String,
    pub era_ko: String,
    #[serde(default)]
    pub en_overrides: Vec<CanonOverride>,
    pub reading: Vec<ReadingItem>,
    #[serde(default)]
    pub adapted: Vec<AdaptedItem>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FootnotePosition {
    Suffix,
    Inline,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct FootnoteRule {
    pub book: String,
    pub chapter: u32,
    pub verse: u32,
    pub marker: String,
    pub text: String,
    pub position: FootnotePosition,
    #[serde(default)]
    pub note: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct FootnotesConfig {
    pub schema: String,
    pub translation: String,
    pub rules: Vec<FootnoteRule>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PronounceEntry {
    pub from: String,
    pub to: String,
    pub verified_in: String,
    pub why: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PronounceConfig {
    pub schema: String,
    pub language: String,
    pub entries: Vec<PronounceEntry>,
}
