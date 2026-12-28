//! Lightweight zero-dependency JSON persistence for VCUE user preferences.
//!
//! Stored at `$VCUE_CONFIG_DIR/prefs.json` when `VCUE_CONFIG_DIR` is set, or
//! `~/.config/vcue/prefs.json` otherwise. All I/O operations degrade gracefully and never panic.

use crate::i18n::{push_json_string, JsonCursor, DEFAULT_LANG};
use std::fs;
use std::path::{Path, PathBuf};

pub const MAX_RECENT_PROJECTS: usize = 8;
pub const DEFAULT_THEME: &str = "dark";
pub const CONFIG_DIR_ENV: &str = "VCUE_CONFIG_DIR";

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
}

impl Default for UserPrefs {
    fn default() -> Self {
        Self {
            lang: DEFAULT_LANG.to_string(),
            theme: DEFAULT_THEME.to_string(),
            recent_projects: Vec::new(),
        }
    }
}

impl UserPrefs {
    /// Load preferences from [`prefs_path`], returning defaults on any missing or invalid file.
    pub fn load() -> Self {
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

    /// Persist preferences to [`prefs_path`]. Never panics on I/O errors.
    pub fn save(&self) -> Result<(), String> {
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
        let tmp_name = format!(
            ".{}.tmp.{}",
            path.file_name()
                .and_then(|n| n.to_str())
                .unwrap_or("prefs.json"),
            std::process::id()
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

    pub fn to_json(&self) -> String {
        let mut out = String::from("{\n  \"lang\": ");
        push_json_string(&mut out, &self.lang);
        out.push_str(",\n  \"theme\": ");
        push_json_string(&mut out, &self.theme);
        out.push_str(",\n  \"recent_projects\": [");
        for (idx, item) in self.recent_projects.iter().take(MAX_RECENT_PROJECTS).enumerate() {
            if idx == 0 {
                out.push('\n');
            } else {
                out.push_str(",\n");
            }
            out.push_str("    ");
            push_json_string(&mut out, item);
        }
        if !self.recent_projects.is_empty() {
            out.push_str("\n  ");
        }
        out.push_str("]\n}\n");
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
                    prefs.recent_projects = parse_string_array(&mut cur)?;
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

fn parse_string_array(cur: &mut JsonCursor<'_>) -> Result<Vec<String>, String> {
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
            && out.len() < MAX_RECENT_PROJECTS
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
                    "expected ',' or ']' in recent_projects at byte {}, found {:?}",
                    cur.pos, other
                ));
            }
        }
    }
    Ok(out)
}
