//! Lightweight zero-dependency JSON persistence for VCUE user preferences.
//!
//! Stored at `$VCUE_CONFIG_DIR/prefs.json` when `VCUE_CONFIG_DIR` is set, or
//! `~/.config/vcue/prefs.json` otherwise. All I/O operations degrade gracefully and never panic.

use crate::i18n::{push_json_string, JsonCursor, DEFAULT_LANG};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

pub const MAX_RECENT_PROJECTS: usize = 8;
pub const MAX_RECENT_PLANS: usize = 8;
pub const DEFAULT_THEME: &str = "dark";
pub const CONFIG_DIR_ENV: &str = "VCUE_CONFIG_DIR";
pub const DISABLE_USER_PREFS_ENV: &str = "VCUE_DISABLE_USER_PREFS";

/// Return `true` when `p` points inside the system temporary directory or `$TMPDIR`.
pub fn is_temp_path(p: &Path) -> bool {
    let sys_tmp = std::env::temp_dir();
    if p.starts_with(&sys_tmp) {
        return true;
    }
    if let Some(env_tmp) = std::env::var_os("TMPDIR").filter(|v| !v.is_empty()) {
        if p.starts_with(Path::new(&env_tmp)) {
            return true;
        }
    }
    let mut comps = p.components();
    matches!(
        (comps.next(), comps.next()),
        (
            Some(std::path::Component::RootDir),
            Some(std::path::Component::Normal(s))
        ) if s == "tmp"
    )
}

/// Detect whether the current process is a Cargo test harness (unit OR integration `tests/*.rs`)
/// or explicitly opted out via `VCUE_DISABLE_USER_PREFS`.
pub fn is_test_harness_process() -> bool {
    if cfg!(test) {
        return true;
    }
    if std::env::var_os(DISABLE_USER_PREFS_ENV)
        .is_some_and(|v| !v.is_empty() && v != "0" && v != "false")
    {
        return true;
    }
    if let Ok(exe) = std::env::current_exe() {
        let parent_is_deps = exe
            .parent()
            .and_then(|p| p.file_name())
            .and_then(|n| n.to_str())
            == Some("deps");
        if parent_is_deps {
            return true;
        }
        if let Some(stem) = exe.file_stem().and_then(|s| s.to_str()) {
            if let Some((_, suffix)) = stem.rsplit_once('-') {
                let is_hash = suffix.len() == 16
                    && suffix.bytes().all(|b| b.is_ascii_hexdigit());
                let under_target = exe
                    .ancestors()
                    .any(|a| a.file_name().and_then(|n| n.to_str()) == Some("target"));
                if is_hash && under_target {
                    return true;
                }
            }
        }
    }
    false
}

/// Return `true` when reading/writing `UserPrefs` is allowed.
///
/// Explicitly isolated `$VCUE_CONFIG_DIR` is always allowed; otherwise real user preferences
/// (`~/.config/vcue/prefs.json`) are never touched when running under `cargo test` (`tests/*.rs`
/// integration tests included).
pub fn should_use_user_prefs() -> bool {
    if std::env::var_os(CONFIG_DIR_ENV).is_some_and(|v| !v.is_empty()) {
        return true;
    }
    !is_test_harness_process()
}

/// Return `true` when recording `path` into user recent/last-visited preference fields is allowed.
pub fn should_record_recent_path(path: &Path) -> bool {
    if std::env::var_os(CONFIG_DIR_ENV).is_some_and(|v| !v.is_empty()) {
        return true;
    }
    should_use_user_prefs() && !is_temp_path(path)
}

/// Resolve the VCUE configuration directory (`$VCUE_CONFIG_DIR` or `~/.config/vcue`).
pub fn config_dir() -> Option<PathBuf> {
    if let Some(dir) = std::env::var_os(CONFIG_DIR_ENV) {
        if !dir.is_empty() {
            return Some(PathBuf::from(dir));
        }
    }
    if let Some(home) = std::env::var_os("HOME") {
        if !home.is_empty() {
            return Some(PathBuf::from(home).join(".config").join("vcue"));
        }
    }
    if let Some(profile) = std::env::var_os("USERPROFILE") {
        if !profile.is_empty() {
            return Some(PathBuf::from(profile).join(".config").join("vcue"));
        }
    }
    None
}

/// Resolve the active preferences file path (`<config_dir>/prefs.json`).
pub fn prefs_path() -> Option<PathBuf> {
    config_dir().map(|d| d.join("prefs.json"))
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct UserPrefs {
    pub lang: String,
    pub theme: String,
    pub recent_projects: Vec<String>,
    pub last_plan_path: Option<String>,
    pub last_plan_dir: Option<String>,
    pub last_media_dir: Option<String>,
    pub last_project_dir: Option<String>,
    pub recent_plans: Vec<String>,
    pub blender_bin: Option<String>,
    pub cinema_subtitle: bool,
}

impl Default for UserPrefs {
    fn default() -> Self {
        Self {
            lang: DEFAULT_LANG.to_string(),
            theme: DEFAULT_THEME.to_string(),
            recent_projects: Vec::new(),
            last_plan_path: None,
            last_plan_dir: None,
            last_media_dir: None,
            last_project_dir: None,
            recent_plans: Vec::new(),
            blender_bin: None,
            cinema_subtitle: false,
        }
    }
}

impl UserPrefs {
    /// Load preferences from [`prefs_path`], returning defaults on any missing or invalid file
    /// or when running inside a test harness without `$VCUE_CONFIG_DIR`.
    pub fn load() -> Self {
        if !should_use_user_prefs() {
            return Self::default();
        }
        let Some(path) = prefs_path() else {
            return Self::default();
        };
        Self::load_from(&path)
    }

    /// Load preferences from an explicit file path, returning defaults on any I/O or parse error.
    pub fn load_from(path: &Path) -> Self {
        let Ok(raw) = fs::read_to_string(path) else {
            return Self::default();
        };
        Self::parse_json(&raw).unwrap_or_default()
    }

    /// Persist preferences to [`prefs_path`]. Never panics on I/O errors; becomes a safe no-op
    /// inside test harnesses when `$VCUE_CONFIG_DIR` is not set.
    pub fn save(&self) -> Result<(), String> {
        if !should_use_user_prefs() {
            return Ok(());
        }
        let Some(path) = prefs_path() else {
            return Err("unable to resolve VCUE config directory".to_string());
        };
        self.save_to(&path)
    }

    /// Persist preferences atomically to `path`. Never panics on I/O errors.
    pub fn save_to(&self, path: &Path) -> Result<(), String> {
        if let Some(parent) = path.parent() {
            if !parent.as_os_str().is_empty() {
                fs::create_dir_all(parent).map_err(|e| e.to_string())?;
            }
        }
        let payload = self.to_json();
        static TMP_SEQ: AtomicU64 = AtomicU64::new(0);
        let seq = TMP_SEQ.fetch_add(1, Ordering::Relaxed);
        let tmp_name = format!(
            ".{}.tmp.{}.{}",
            path.file_name()
                .and_then(|n| n.to_str())
                .unwrap_or("prefs.json"),
            std::process::id(),
            seq,
        );
        let tmp_path = path.with_file_name(tmp_name);
        fs::write(&tmp_path, payload.as_bytes()).map_err(|e| e.to_string())?;
        if let Err(rename_err) = fs::rename(&tmp_path, path) {
            let _ = fs::remove_file(&tmp_path);
            fs::write(path, payload.as_bytes())
                .map_err(|w_err| format!("{rename_err}; fallback write failed: {w_err}"))?;
        }
        Ok(())
    }

    /// Insert `path` at the front of `recent_projects`, deduplicating and capping at 8 entries.
    pub fn record_recent(&mut self, path: &Path) {
        let entry = path.to_string_lossy().trim().to_string();
        if entry.is_empty() {
            return;
        }
        self.recent_projects.retain(|existing| existing != &entry);
        self.recent_projects.insert(0, entry);
        self.recent_projects.truncate(MAX_RECENT_PROJECTS);
    }

    /// Record a Markdown plan path verbatim (preserving symlinks/FUSE paths), updating
    /// `last_plan_path`, `last_plan_dir` (from `path.parent()`), and `recent_plans` (cap 8).
    pub fn record_recent_plan(&mut self, path: &Path) {
        let entry = path.to_string_lossy().trim().to_string();
        if entry.is_empty() {
            return;
        }
        self.last_plan_path = Some(entry.clone());
        if let Some(parent) = path.parent() {
            let parent_str = parent.to_string_lossy().trim().to_string();
            if !parent_str.is_empty() {
                self.last_plan_dir = Some(parent_str);
            }
        }
        self.recent_plans.retain(|existing| existing != &entry);
        self.recent_plans.insert(0, entry);
        self.recent_plans.truncate(MAX_RECENT_PLANS);
    }

    /// Record the last browsed external media directory verbatim (preserving symlinks/FUSE paths).
    pub fn record_media_dir(&mut self, dir: &Path) {
        let entry = dir.to_string_lossy().trim().to_string();
        if !entry.is_empty() {
            self.last_media_dir = Some(entry);
        }
    }

    /// Record the last browsed project/episode directory verbatim (preserving symlinks/FUSE paths).
    pub fn record_project_dir(&mut self, dir: &Path) {
        let entry = dir.to_string_lossy().trim().to_string();
        if !entry.is_empty() {
            self.last_project_dir = Some(entry);
        }
    }

    /// Set or clear the user-configured Blender executable path verbatim.
    pub fn set_blender_bin(&mut self, path: Option<&str>) {
        self.blender_bin = path
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(ToOwned::to_owned);
    }

    pub fn to_json(&self) -> String {
        let mut out = String::from("{\n  \"lang\": ");
        push_json_string(&mut out, &self.lang);
        out.push_str(",\n  \"theme\": ");
        push_json_string(&mut out, &self.theme);
        out.push_str(",\n  \"recent_projects\": ");
        push_json_string_array(&mut out, &self.recent_projects, MAX_RECENT_PROJECTS);
        push_json_opt_field(&mut out, "last_plan_path", self.last_plan_path.as_deref());
        push_json_opt_field(&mut out, "last_plan_dir", self.last_plan_dir.as_deref());
        push_json_opt_field(&mut out, "last_media_dir", self.last_media_dir.as_deref());
        push_json_opt_field(&mut out, "last_project_dir", self.last_project_dir.as_deref());
        out.push_str(",\n  \"recent_plans\": ");
        push_json_string_array(&mut out, &self.recent_plans, MAX_RECENT_PLANS);
        push_json_opt_field(&mut out, "blender_bin", self.blender_bin.as_deref());
        out.push_str(",\n  \"cinema_subtitle\": ");
        out.push_str(if self.cinema_subtitle { "true" } else { "false" });
        out.push_str("\n}\n");
        out
    }

    pub fn parse_json(raw: &str) -> Result<Self, String> {
        let mut cur = JsonCursor::new(raw);
        cur.skip_ws();
        cur.expect_byte(b'{')?;
        let mut prefs = Self::default();
        cur.skip_ws();
        if cur.peek() == Some(b'}') {
            cur.pos += 1;
            cur.skip_ws();
            if !cur.is_eof() {
                return Err(format!("trailing content at byte {}", cur.pos));
            }
            return Ok(prefs);
        }
        loop {
            cur.skip_ws();
            let key = cur.parse_string()?;
            cur.skip_ws();
            cur.expect_byte(b':')?;
            cur.skip_ws();
            match key.as_str() {
                "lang" => {
                    let v = cur.parse_string()?;
                    let trimmed = v.trim();
                    if !trimmed.is_empty() {
                        prefs.lang = trimmed.to_ascii_lowercase();
                    }
                }
                "theme" => {
                    let v = cur.parse_string()?;
                    let trimmed = v.trim();
                    if !trimmed.is_empty() {
                        prefs.theme = trimmed.to_ascii_lowercase();
                    }
                }
                "recent_projects" => {
                    prefs.recent_projects = parse_string_array(&mut cur, MAX_RECENT_PROJECTS)?;
                }
                "last_plan_path" => {
                    prefs.last_plan_path = parse_optional_string(&mut cur)?;
                }
                "last_plan_dir" => {
                    prefs.last_plan_dir = parse_optional_string(&mut cur)?;
                }
                "last_media_dir" => {
                    prefs.last_media_dir = parse_optional_string(&mut cur)?;
                }
                "last_project_dir" => {
                    prefs.last_project_dir = parse_optional_string(&mut cur)?;
                }
                "recent_plans" => {
                    prefs.recent_plans = parse_string_array(&mut cur, MAX_RECENT_PLANS)?;
                }
                "blender_bin" => {
                    prefs.blender_bin = parse_optional_string(&mut cur)?;
                }
                "cinema_subtitle" => {
                    cur.skip_ws();
                    if cur.bytes.get(cur.pos..cur.pos + 4) == Some(b"true") {
                        cur.pos += 4;
                        prefs.cinema_subtitle = true;
                    } else if cur.bytes.get(cur.pos..cur.pos + 5) == Some(b"false") {
                        cur.pos += 5;
                        prefs.cinema_subtitle = false;
                    } else {
                        return Err(format!("expected boolean at byte {}", cur.pos));
                    }
                }
                _ => {
                    cur.skip_value()?;
                }
            }
            cur.skip_ws();
            match cur.peek() {
                Some(b',') => {
                    cur.pos += 1;
                    cur.skip_ws();
                    if cur.peek() == Some(b'}') {
                        cur.pos += 1;
                        break;
                    }
                }
                Some(b'}') => {
                    cur.pos += 1;
                    break;
                }
                other => {
                    return Err(format!(
                        "expected ',' or '}}' at byte {}, found {:?}",
                        cur.pos, other
                    ));
                }
            }
        }
        cur.skip_ws();
        if !cur.is_eof() {
            return Err(format!("trailing content at byte {}", cur.pos));
        }
        Ok(prefs)
    }
}

fn push_json_opt_field(out: &mut String, key: &str, val: Option<&str>) {
    out.push_str(",\n  \"");
    out.push_str(key);
    out.push_str("\": ");
    match val.map(str::trim).filter(|s| !s.is_empty()) {
        Some(s) => push_json_string(out, s),
        None => out.push_str("null"),
    }
}

fn push_json_string_array(out: &mut String, items: &[String], cap: usize) {
    out.push('[');
    let mut count = 0usize;
    for item in items.iter().take(cap) {
        if count == 0 {
            out.push('\n');
        } else {
            out.push_str(",\n");
        }
        out.push_str("    ");
        push_json_string(out, item);
        count += 1;
    }
    if count > 0 {
        out.push_str("\n  ");
    }
    out.push(']');
}

fn parse_optional_string(cur: &mut JsonCursor<'_>) -> Result<Option<String>, String> {
    cur.skip_ws();
    if cur.bytes.get(cur.pos..cur.pos + 4) == Some(b"null") {
        cur.pos += 4;
        return Ok(None);
    }
    let v = cur.parse_string()?;
    let trimmed = v.trim();
    if trimmed.is_empty() {
        Ok(None)
    } else {
        Ok(Some(trimmed.to_string()))
    }
}

fn parse_string_array(cur: &mut JsonCursor<'_>, cap: usize) -> Result<Vec<String>, String> {
    cur.expect_byte(b'[')?;
    let mut out: Vec<String> = Vec::new();
    cur.skip_ws();
    if cur.peek() == Some(b']') {
        cur.pos += 1;
        return Ok(out);
    }
    loop {
        cur.skip_ws();
        let item = cur.parse_string()?;
        let trimmed = item.trim();
        if !trimmed.is_empty()
            && !out.iter().any(|existing| existing == trimmed)
            && out.len() < cap
        {
            out.push(trimmed.to_string());
        }
        cur.skip_ws();
        match cur.peek() {
            Some(b',') => {
                cur.pos += 1;
                cur.skip_ws();
                if cur.peek() == Some(b']') {
                    cur.pos += 1;
                    break;
                }
            }
            Some(b']') => {
                cur.pos += 1;
                break;
            }
            other => {
                return Err(format!(
                    "expected ',' or ']' in string array at byte {}, found {:?}",
                    cur.pos, other
                ));
            }
        }
    }
    Ok(out)
}
