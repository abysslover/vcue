//! Display-name helpers for character reference sheets (V13) and bulletin-board status
//! classification for director remarks (V14).

use crate::{ProjectV4, RemarkEntry, RemarkStatus, Sheet};

/// Bulletin-board status bucket derived from existing `RemarkEntry` fields (V14).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RemarkBoardStatus {
    /// No reply yet (`reply` is `None` or whitespace).
    Waiting,
    /// `status == Open` with a reply.
    InProgress,
    /// `status == Done` and `fixed_watch_again == Some(true)`.
    Fixed,
    /// Remaining `Done` (without `fixed_watch_again`) or `WontFix` with reply.
    Answered,
}

impl RemarkBoardStatus {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Waiting => "waiting",
            Self::InProgress => "in_progress",
            Self::Fixed => "fixed",
            Self::Answered => "answered",
        }
    }

    pub fn filter_code(self) -> u8 {
        match self {
            Self::Waiting => 1,
            Self::InProgress => 2,
            Self::Fixed => 3,
            Self::Answered => 4,
        }
    }

    pub fn i18n_key(self) -> &'static str {
        match self {
            Self::Waiting => "remarks.board.status.waiting",
            Self::InProgress => "remarks.board.status.in_progress",
            Self::Fixed => "remarks.board.status.fixed",
            Self::Answered => "remarks.board.status.answered",
        }
    }
}

/// Filter selector for the V14 remarks bulletin board (`0=All, 1=Waiting, 2=InProgress, 3=Fixed, 4=Answered`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum RemarkBoardFilter {
    #[default]
    All,
    Waiting,
    InProgress,
    Fixed,
    Answered,
}

impl RemarkBoardFilter {
    pub fn from_code(code: u8) -> Self {
        match code {
            1 => Self::Waiting,
            2 => Self::InProgress,
            3 => Self::Fixed,
            4 => Self::Answered,
            _ => Self::All,
        }
    }

    pub fn code(self) -> u8 {
        match self {
            Self::All => 0,
            Self::Waiting => 1,
            Self::InProgress => 2,
            Self::Fixed => 3,
            Self::Answered => 4,
        }
    }

    pub fn matches(self, status: RemarkBoardStatus) -> bool {
        match self {
            Self::All => true,
            Self::Waiting => status == RemarkBoardStatus::Waiting,
            Self::InProgress => status == RemarkBoardStatus::InProgress,
            Self::Fixed => status == RemarkBoardStatus::Fixed,
            Self::Answered => status == RemarkBoardStatus::Answered,
        }
    }
}

/// Classify a remark into its V14 bulletin-board status bucket.
pub fn remark_board_status(entry: &RemarkEntry) -> RemarkBoardStatus {
    let has_reply = entry
        .reply
        .as_deref()
        .map(str::trim)
        .is_some_and(|s| !s.is_empty());
    if !has_reply {
        RemarkBoardStatus::Waiting
    } else if entry.status == RemarkStatus::Open {
        RemarkBoardStatus::InProgress
    } else if entry.status == RemarkStatus::Done && entry.fixed_watch_again == Some(true) {
        RemarkBoardStatus::Fixed
    } else {
        RemarkBoardStatus::Answered
    }
}

/// Counts of remarks in each V14 bulletin-board bucket (`all, waiting, in_progress, fixed, answered`).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct RemarkBoardCounts {
    pub all: usize,
    pub waiting: usize,
    pub in_progress: usize,
    pub fixed: usize,
    pub answered: usize,
}

pub fn count_remark_board_statuses(entries: &[RemarkEntry]) -> RemarkBoardCounts {
    let mut c = RemarkBoardCounts {
        all: entries.len(),
        ..Default::default()
    };
    for e in entries {
        match remark_board_status(e) {
            RemarkBoardStatus::Waiting => c.waiting += 1,
            RemarkBoardStatus::InProgress => c.in_progress += 1,
            RemarkBoardStatus::Fixed => c.fixed += 1,
            RemarkBoardStatus::Answered => c.answered += 1,
        }
    }
    c
}

/// Resolve a human-friendly display name for a character `Sheet` (V13).
///
/// Priority:
/// 1. Explicit `sheet.display_name` (also deserialized from `name_ko` alias)
/// 2. Label found on any `shot.blocking.characters` matching `sheet.character_id`
/// 3. Known canonical character key localization or clean prefix-stripped fallback
pub fn sheet_display_name(project: &ProjectV4, sheet: &Sheet, lang: &str) -> String {
    if let Some(explicit) = sheet
        .display_name
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        return explicit.to_string();
    }
    for shot in &project.shots {
        if let Some(ref blk) = shot.blocking {
            for bc in &blk.characters {
                if bc.character_id == sheet.character_id {
                    let lbl = bc.label.trim();
                    if !lbl.is_empty() && lbl != sheet.character_id {
                        return lbl.to_string();
                    }
                }
            }
        }
    }
    friendly_character_id_name(&sheet.character_id, lang)
}

/// Map a raw `character_id` like `chr_era1_ham` into a clean localized display name when no
/// explicit `display_name` or blocking label is present.
pub fn friendly_character_id_name(character_id: &str, lang: &str) -> String {
    let trimmed = character_id.trim();
    if trimmed.is_empty() {
        return String::new();
    }
    let ko = lang.trim().to_ascii_lowercase().starts_with("ko");
    let lower = trimmed.to_ascii_lowercase();
    let short = lower.rsplit('_').next().unwrap_or(lower.as_str());
    if lower.starts_with("chr_") {
        match short {
            "noah" => return if ko { "노아" } else { "Noah" }.to_string(),
            "shem" => return if ko { "셈" } else { "Shem" }.to_string(),
            "ham" => return if ko { "함" } else { "Ham" }.to_string(),
            "japheth" => return if ko { "야벳" } else { "Japheth" }.to_string(),
            "canaan" => return if ko { "가나안" } else { "Canaan" }.to_string(),
            _ => {
                let mut chars = short.chars();
                if let Some(first) = chars.next() {
                    return format!("{}{}", first.to_uppercase(), chars.as_str());
                }
            }
        }
    }
    trimmed.to_string()
}

/// Resolve a human-friendly age/stage label for a character `Sheet` (V13).
pub fn sheet_age_display(sheet: &Sheet, lang: &str) -> String {
    if let Some(explicit) = sheet
        .age_label
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        return explicit.to_string();
    }
    friendly_stage_age_label(&sheet.age, lang)
}

/// Map a canonical age/stage tag like `young33` or `graying` to a readable label.
pub fn friendly_stage_age_label(age: &str, lang: &str) -> String {
    let trimmed = age.trim();
    if trimmed.is_empty() {
        return String::new();
    }
    let ko = lang.trim().to_ascii_lowercase().starts_with("ko");
    match trimmed.to_ascii_lowercase().as_str() {
        "young33" => if ko { "33세 외형" } else { "Age 33" }.to_string(),
        "graying" => if ko { "첫 흰 가닥" } else { "Graying" }.to_string(),
        "white80" => if ko { "완전한 백발" } else { "White Hair" }.to_string(),
        "late20s" => if ko { "20대 후반" } else { "Late 20s" }.to_string(),
        "20s" => if ko { "20대" } else { "20s" }.to_string(),
        "30s" => if ko { "30대" } else { "30s" }.to_string(),
        "40s" => if ko { "40대" } else { "40s" }.to_string(),
        "60s" => if ko { "60대" } else { "60s" }.to_string(),
        "adult" => if ko { "성인" } else { "Adult" }.to_string(),
        _ => trimmed.to_string(),
    }
}

/// Combined readable title for a sheet card or header (e.g. `"노아 (33세 외형)"`).
pub fn sheet_title_display(project: &ProjectV4, sheet: &Sheet, lang: &str) -> String {
    let name = sheet_display_name(project, sheet, lang);
    let age = sheet_age_display(sheet, lang);
    if age.is_empty() {
        name
    } else {
        format!("{name} ({age})")
    }
}
