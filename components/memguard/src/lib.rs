//! Pure memory guard decisions for `vcue`.
//! No clock, no `/proc`, no display, no I/O, and zero dependencies.
//! Times are milliseconds passed by the caller; memory sizes are KiB (1 MiB = 1024 KiB).

use std::collections::{BTreeMap, BTreeSet, VecDeque};

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Level {
    Ok,
    Orange,
    Red,
}

/// Warning and hard RSS limits for the `vcue` core/GUI process in MiB (1 MiB = 1024 KiB).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Limits {
    pub warn_mib: u64,
    pub limit_mib: u64,
}

impl Default for Limits {
    fn default() -> Self {
        Self {
            warn_mib: 80,
            limit_mib: 100,
        }
    }
}

impl Limits {
    /// Valid when both bounds are positive and warn_mib < limit_mib.
    pub fn valid(&self) -> bool {
        self.warn_mib > 0 && self.warn_mib < self.limit_mib
    }

    /// Classify a process RSS given in KiB.
    pub fn level(&self, rss_kib: u64) -> Level {
        if rss_kib >= self.limit_mib.saturating_mul(1024) {
            Level::Red
        } else if rss_kib >= self.warn_mib.saturating_mul(1024) {
            Level::Orange
        } else {
            Level::Ok
        }
    }

    /// Classify a process RSS given in whole MiB.
    pub fn level_mib(&self, rss_mib: u64) -> Level {
        self.level(rss_mib.saturating_mul(1024))
    }

    /// Integer percentage of `limit_mib` currently consumed (capped at `u32::MAX`).
    pub fn percent_of_limit(&self, rss_kib: u64) -> u32 {
        let limit_kib = self.limit_mib.saturating_mul(1024);
        if limit_kib == 0 {
            return 0;
        }
        let pct = rss_kib.saturating_mul(100) / limit_kib;
        pct.min(u32::MAX as u64) as u32
    }
}

/// Classify host memory from `MemAvailable` vs `MemTotal` in KiB:
/// Orange strictly under 20%, Red strictly under 10%, Ok when total is 0 or >= 20%.
pub fn machine_level(available_kib: u64, total_kib: u64) -> Level {
    if total_kib == 0 {
        Level::Ok
    } else if available_kib.saturating_mul(100) < total_kib.saturating_mul(10) {
        Level::Red
    } else if available_kib.saturating_mul(100) < total_kib.saturating_mul(20) {
        Level::Orange
    } else {
        Level::Ok
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ClosedBy {
    Person,
    Guard,
}

impl ClosedBy {
    pub fn as_str(self) -> &'static str {
        match self {
            ClosedBy::Person => "person",
            ClosedBy::Guard => "guard",
        }
    }

    pub fn parse(s: &str) -> Option<ClosedBy> {
        match s {
            "person" => Some(ClosedBy::Person),
            "guard" => Some(ClosedBy::Guard),
            _ => None,
        }
    }
}

/// Fires a user prompt or coordinator warning once per continuous `Level::Red` episode.
#[derive(Debug, Default)]
pub struct Episodes {
    asked: BTreeSet<String>,
    warned: BTreeSet<String>,
}

impl Episodes {
    pub fn ask(&mut self, id: &str, level: Level) -> bool {
        fire_once(&mut self.asked, id, level)
    }

    pub fn warn_main(&mut self, id: &str, level: Level) -> bool {
        fire_once(&mut self.warned, id, level)
    }

    pub fn forget(&mut self, id: &str) {
        self.asked.remove(id);
        self.warned.remove(id);
    }
}

fn fire_once(seen: &mut BTreeSet<String>, id: &str, level: Level) -> bool {
    if level == Level::Red {
        seen.insert(id.to_string())
    } else {
        seen.remove(id);
        false
    }
}

/// Guard-closed tasks waiting to resume one at a time with a minimum `gap_ms`.
#[derive(Debug)]
pub struct ResumeQueue {
    gap_ms: u64,
    last_ms: Option<u64>,
    waiting: VecDeque<String>,
}

impl ResumeQueue {
    pub fn new(gap_ms: u64) -> Self {
        Self {
            gap_ms,
            last_ms: None,
            waiting: VecDeque::new(),
        }
    }

    /// Accepts only `ClosedBy::Guard` IDs not already queued.
    pub fn push(&mut self, id: &str, by: ClosedBy) -> bool {
        if by != ClosedBy::Guard || self.waiting.iter().any(|w| w == id) {
            return false;
        }
        self.waiting.push_back(id.to_string());
        true
    }

    /// Yields the next waiting ID once `gap_ms` has elapsed since the previous resume.
    pub fn next(&mut self, now_ms: u64) -> Option<String> {
        if self
            .last_ms
            .is_some_and(|t| now_ms < t.saturating_add(self.gap_ms))
        {
            return None;
        }
        let id = self.waiting.pop_front()?;
        self.last_ms = Some(now_ms);
        Some(id)
    }

    pub fn cancel(&mut self, id: &str) {
        self.waiting.retain(|w| w != id);
    }

    pub fn waiting(&self) -> usize {
        self.waiting.len()
    }
}

const LOOP_WINDOW_MS: u64 = 10 * 60_000;

/// Stops automatic guard closes once the same ID has been closed twice within 10 minutes.
#[derive(Debug, Default)]
pub struct LoopGuard {
    closes: BTreeMap<String, Vec<u64>>,
}

impl LoopGuard {
    pub fn closed(&mut self, id: &str, now_ms: u64) {
        self.closes.entry(id.to_string()).or_default().push(now_ms);
    }

    pub fn allowed(&self, id: &str, now_ms: u64) -> bool {
        let recent = self.closes.get(id).map_or(0, |v| {
            v.iter()
                .filter(|&&t| now_ms.saturating_sub(t) <= LOOP_WINDOW_MS)
                .count()
        });
        recent < 2
    }
}

/// Idle check before performing a guard-initiated pause/trim.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Idle {
    pub job_running: bool,
    pub approval_pending: bool,
    pub user_typing: bool,
}

impl Idle {
    pub fn ok(&self) -> bool {
        !self.job_running && !self.approval_pending && !self.user_typing
    }
}

fn clean_name(name: &str) -> String {
    let mut stripped = String::with_capacity(name.len());
    let mut chars = name.chars().peekable();
    while let Some(c) = chars.next() {
        if c == '\u{1b}' {
            // Skip ANSI CSI escape sequences like ESC[31m
            if chars.peek() == Some(&'[') {
                chars.next();
                for next_c in chars.by_ref() {
                    if next_c.is_ascii_alphabetic() {
                        break;
                    }
                }
            }
            stripped.push(' ');
        } else if c.is_control() {
            stripped.push(' ');
        } else {
            stripped.push(c);
        }
    }
    stripped
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .chars()
        .take(40)
        .collect()
}

/// Fixed sanitized warning template for a process approaching or exceeding its MiB limit.
pub fn warning_text(id: &str, name: &str, rss_mib: u64, limit_mib: u64) -> String {
    format!(
        "vcue memory warning: target {id} (name: \"{}\") uses {rss_mib} MiB (limit {limit_mib} MiB). Run `vcue doctor` or release caches to stay within the {limit_mib} MiB budget.",
        clean_name(name)
    )
}

/// Fixed sanitized warning template for host-level low available memory.
pub fn machine_warning_text(active_workers: u32, percent_available: u32, available_mib: u64) -> String {
    format!(
        "vcue host memory warning: {active_workers} workers active with {percent_available} percent memory available ({available_mib} MiB)."
    )
}

/// Default stall threshold in minutes for a working task with no progress.
pub const DEFAULT_STALL_MIN: u64 = 10;

pub fn stalled(working: bool, quiet_secs: u64, stall_secs: u64) -> bool {
    working && stall_secs > 0 && quiet_secs >= stall_secs
}

pub fn quiet_text(quiet_secs: u64) -> String {
    match quiet_secs / 60 {
        0 => "last activity just now".to_string(),
        m if m < 120 => format!("last activity {m} min ago"),
        m => format!("last activity {} h ago", m / 60),
    }
}
