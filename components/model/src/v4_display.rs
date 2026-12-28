//! Display-name helpers for character reference sheets (V13) and bulletin-board status
//! classification for director remarks (V14).

use crate::{ProjectV4, RemarkAbout, RemarkEntry, RemarkStatus, Sheet};

/// Version alignment state of a remark against the active `ProjectV4` media (V16).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RemarkVersionState {
    /// Belongs to the currently selected take / audio version.
    Current,
    /// Belongs to an earlier take / audio version (archived, never deleted).
    PriorVersion,
    /// Legacy remark lacking version metadata (`video_path`/`take_id`) while the shot has a take.
    UnknownVersion,
}

impl RemarkVersionState {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Current => "current",
            Self::PriorVersion => "prior",
            Self::UnknownVersion => "unknown",
        }
    }

    pub fn is_current(self) -> bool {
        self == Self::Current
    }

    pub fn is_prior(self) -> bool {
        self != Self::Current
    }
}

/// Collect sorted voice WAV paths attached to `shot_id` in `project`.
pub fn current_shot_voice_paths(project: &ProjectV4, shot_id: &str) -> Vec<String> {
    let Some(shot) = project.shot(shot_id) else {
        return Vec::new();
    };
    let mut paths: Vec<String> = shot
        .lines
        .iter()
        .filter_map(|lr| project.line(&lr.line_id))
        .filter(|l| !l.subtitle_only)
        .filter_map(|l| l.audio.as_ref().map(|a| a.path.trim().replace('\\', "/")))
        .filter(|p| !p.is_empty())
        .collect();
    paths.sort();
    paths.dedup();
    paths
}

/// Collect sorted active BGM audio paths for `project`.
pub fn current_chapter_music_paths(project: &ProjectV4) -> Vec<String> {
    let mut paths: Vec<String> = project
        .chapter
        .bgm_regions
        .iter()
        .map(|r| r.audio.path.trim().replace('\\', "/"))
        .filter(|p| !p.is_empty())
        .collect();
    if let Some(cand) = project.chapter.selected_bgm_candidate() {
        let p = cand.audio.path.trim().replace('\\', "/");
        if !p.is_empty() {
            paths.push(p);
        }
    }
    paths.sort();
    paths.dedup();
    paths
}

fn norm_rel_path(p: &str) -> String {
    p.trim().replace('\\', "/")
}

/// Evaluate whether `entry` applies to the currently selected media version in `project` (V16).
pub fn remark_version_state(project: &ProjectV4, entry: &RemarkEntry) -> RemarkVersionState {
    match entry.effective_about() {
        RemarkAbout::Video => {
            let Some(sid) = entry.context.shot_id.as_deref().map(str::trim).filter(|s| !s.is_empty()) else {
                return RemarkVersionState::Current;
            };
            let cur_take = project
                .shot(sid)
                .and_then(|s| s.selected_take_id.as_deref())
                .and_then(|tid| project.take(tid));

            let saved_tid = entry.context.take_id.as_deref().map(str::trim).filter(|s| !s.is_empty());
            let saved_vpath = entry.context.video_path.as_deref().map(norm_rel_path).filter(|s| !s.is_empty());

            match (cur_take, saved_tid, saved_vpath) {
                (Some(tk), Some(tid), _) => {
                    if tk.id == tid {
                        RemarkVersionState::Current
                    } else {
                        RemarkVersionState::PriorVersion
                    }
                }
                (Some(tk), None, Some(vp)) => {
                    if norm_rel_path(&tk.video.path) == vp {
                        RemarkVersionState::Current
                    } else {
                        RemarkVersionState::PriorVersion
                    }
                }
                (Some(_), None, None) => RemarkVersionState::UnknownVersion,
                (None, Some(_), _) | (None, None, Some(_)) => RemarkVersionState::PriorVersion,
                (None, None, None) => RemarkVersionState::Current,
            }
        }
        RemarkAbout::Voice => {
            let Some(ref saved) = entry.context.audio_paths else {
                return RemarkVersionState::Current;
            };
            let Some(sid) = entry.context.shot_id.as_deref().map(str::trim).filter(|s| !s.is_empty()) else {
                return RemarkVersionState::Current;
            };
            let mut saved_norm: Vec<String> = saved.iter().map(|s| norm_rel_path(s)).filter(|s| !s.is_empty()).collect();
            saved_norm.sort();
            saved_norm.dedup();
            let cur = current_shot_voice_paths(project, sid);
            if saved_norm == cur {
                RemarkVersionState::Current
            } else {
                RemarkVersionState::PriorVersion
            }
        }
        RemarkAbout::Music => {
            let Some(ref saved) = entry.context.audio_paths else {
                return RemarkVersionState::Current;
            };
            let mut saved_norm: Vec<String> = saved.iter().map(|s| norm_rel_path(s)).filter(|s| !s.is_empty()).collect();
            saved_norm.sort();
            saved_norm.dedup();
            let cur = current_chapter_music_paths(project);
            if saved_norm == cur {
                RemarkVersionState::Current
            } else {
                RemarkVersionState::PriorVersion
            }
        }
    }
}

/// Returns `true` when `entry` belongs to the active media version in `project`.
pub fn remark_is_current(project: &ProjectV4, entry: &RemarkEntry) -> bool {
    remark_version_state(project, entry).is_current()
}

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

/// Filter selector for the V14/V16 remarks bulletin board
/// (`0=All (Current), 1=Waiting, 2=InProgress, 3=Fixed, 4=Answered, 5=Prior Version`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum RemarkBoardFilter {
    #[default]
    All,
    Waiting,
    InProgress,
    Fixed,
    Answered,
    Prior,
}

impl RemarkBoardFilter {
    pub fn from_code(code: u8) -> Self {
        match code {
            1 => Self::Waiting,
            2 => Self::InProgress,
            3 => Self::Fixed,
            4 => Self::Answered,
            5 => Self::Prior,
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
            Self::Prior => 5,
        }
    }

    pub fn matches(self, status: RemarkBoardStatus) -> bool {
        match self {
            Self::All => true,
            Self::Waiting => status == RemarkBoardStatus::Waiting,
            Self::InProgress => status == RemarkBoardStatus::InProgress,
            Self::Fixed => status == RemarkBoardStatus::Fixed,
            Self::Answered => status == RemarkBoardStatus::Answered,
            Self::Prior => false,
        }
    }

    pub fn matches_entry(self, project: &ProjectV4, entry: &RemarkEntry) -> bool {
        let ver = remark_version_state(project, entry);
        match self {
            Self::Prior => ver.is_prior(),
            other => ver.is_current() && other.matches(remark_board_status(entry)),
        }
    }
}

/// Classify a remark into its V14 bulletin-board status bucket.
pub fn remark_board_status(entry: &RemarkEntry) -> RemarkBoardStatus {
    if entry.status == RemarkStatus::Done && entry.fixed_watch_again == Some(true) {
        return RemarkBoardStatus::Fixed;
    }
    if entry.status == RemarkStatus::Done || entry.status == RemarkStatus::WontFix {
        return RemarkBoardStatus::Answered;
    }
    let has_reply = entry
        .reply
        .as_deref()
        .map(str::trim)
        .is_some_and(|s| !s.is_empty());
    if !has_reply {
        RemarkBoardStatus::Waiting
    } else {
        RemarkBoardStatus::InProgress
    }
}

/// Counts of remarks in each V14/V16 bulletin-board bucket.
/// `all`, `waiting`, `in_progress`, `fixed`, `answered` count current-version remarks;
/// `prior` counts prior + unknown-version remarks; `unknown` is the unknown-version subset.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct RemarkBoardCounts {
    pub all: usize,
    pub waiting: usize,
    pub in_progress: usize,
    pub fixed: usize,
    pub answered: usize,
    pub prior: usize,
    pub unknown: usize,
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

/// Count current-version vs prior-version remarks against `project` (V16 canonical counter).
pub fn count_remark_board_statuses_for_project(
    project: &ProjectV4,
    entries: &[RemarkEntry],
) -> RemarkBoardCounts {
    let mut c = RemarkBoardCounts::default();
    for e in entries {
        match remark_version_state(project, e) {
            RemarkVersionState::Current => {
                c.all += 1;
                match remark_board_status(e) {
                    RemarkBoardStatus::Waiting => c.waiting += 1,
                    RemarkBoardStatus::InProgress => c.in_progress += 1,
                    RemarkBoardStatus::Fixed => c.fixed += 1,
                    RemarkBoardStatus::Answered => c.answered += 1,
                }
            }
            RemarkVersionState::PriorVersion => c.prior += 1,
            RemarkVersionState::UnknownVersion => {
                c.prior += 1;
                c.unknown += 1;
            }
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
