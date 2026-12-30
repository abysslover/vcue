//! 2-tier Lico video-session selector config (`~/.config/lico/vcue_sessions.json` +
//! `<workspace>/.lico/vcue_sessions.json`) and live `lico session list` / `session show`
//! catalog filtering.

use crate::v4_lico_bridge::find_lico_bin;
use crate::v4_lico_verify::{concise_lico_failure_reason, run_lico_readonly_until};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::env;
use std::fs;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

pub const SCHEMA_LICO_SESSIONS_V1: &str = "vcue.lico_sessions/v1";
pub const GLOBAL_LICO_SESSIONS_ENV: &str = "VCUE_LICO_SESSIONS_CONFIG";
pub const LICO_SESSIONS_REL_PATH: &str = ".lico/vcue_sessions.json";
pub const LICO_LIST_DEFAULT_TIMEOUT: Duration = Duration::from_secs(4);

fn default_schema() -> String {
    SCHEMA_LICO_SESSIONS_V1.to_string()
}

fn default_allow_manual_input() -> bool {
    true
}

/// Resolved 2-tier configuration controlling which live Lico sessions appear in the VCUE
/// remarks session picker and whether manual session name input remains enabled.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct LicoSessionsConfig {
    #[serde(default = "default_schema")]
    pub schema: String,
    pub replace: bool,
    pub sessions: Vec<String>,
    pub name_patterns: Vec<String>,
    pub folder_prefixes: Vec<String>,
    pub exclude_names: Vec<String>,
    #[serde(default = "default_allow_manual_input")]
    pub allow_manual_input: bool,
}

impl Default for LicoSessionsConfig {
    fn default() -> Self {
        Self {
            schema: default_schema(),
            replace: false,
            sessions: Vec::new(),
            name_patterns: Vec::new(),
            folder_prefixes: Vec::new(),
            exclude_names: Vec::new(),
            allow_manual_input: true,
        }
    }
}

impl LicoSessionsConfig {
    pub fn has_allow_rules(&self) -> bool {
        !self.sessions.is_empty()
            || !self.name_patterns.is_empty()
            || !self.folder_prefixes.is_empty()
    }
}

#[derive(Clone, Debug, Default, Deserialize)]
struct RawLicoSessionsFile {
    #[serde(default)]
    schema: Option<String>,
    #[serde(default)]
    replace: bool,
    #[serde(default)]
    sessions: Option<Vec<String>>,
    #[serde(default)]
    name_patterns: Option<Vec<String>>,
    #[serde(default)]
    folder_prefixes: Option<Vec<String>>,
    #[serde(default)]
    exclude_names: Option<Vec<String>>,
    #[serde(default)]
    allow_manual_input: Option<bool>,
}

/// Outcome of loading and merging global + project `.lico/vcue_sessions.json` config files.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LoadedLicoSessionsConfig {
    pub config: LicoSessionsConfig,
    /// Stable source tag: `"project"`, `"global"`, `"project+global"`, or `"none"`.
    pub source_label: String,
    pub has_config: bool,
    pub warning: Option<String>,
}

/// Single live Lico session candidate returned to the UI selector.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LicoSessionOption {
    pub id: String,
    pub name: String,
    pub state: Option<String>,
    pub busy: bool,
    pub folder: Option<String>,
    pub kind: Option<String>,
    /// True when 2+ live Lico sessions share this `name` (case-insensitive), so selection
    /// must store/send `id` rather than `name` to avoid duplicate-name rejection.
    pub ambiguous_name: bool,
}

impl LicoSessionOption {
    /// Display name (`name` when non-empty, else `id`).
    pub fn select_target(&self) -> &str {
        let trimmed = self.name.trim();
        if !trimmed.is_empty() {
            trimmed
        } else {
            self.id.trim()
        }
    }

    /// Unambiguous value to store in `vcue_remarks.json` and pass to `lico session send`:
    /// uses `id` whenever `ambiguous_name` is true or `name` is empty, otherwise `name`.
    pub fn preferred_select_value(&self) -> &str {
        if self.ambiguous_name || self.name.trim().is_empty() {
            self.id.trim()
        } else {
            self.name.trim()
        }
    }

    /// Concise display label for selector rows; appends `kind` + 7-char `id` whenever
    /// `ambiguous_name` is true (or `force_disambiguate` is set).
    pub fn display_label(&self, force_disambiguate: bool) -> String {
        let base = self.select_target();
        if !(self.ambiguous_name || force_disambiguate) {
            return base.to_string();
        }
        let short_id: String = self.id.chars().take(7).collect();
        match self.kind.as_deref().map(str::trim).filter(|k| !k.is_empty()) {
            Some(kind) => format!("{base} ({kind} {short_id})"),
            None => format!("{base} ({short_id})"),
        }
    }

    /// Compact folder basename for picker row display (e.g. `/work/studio/ep01` -> `ep01`).
    pub fn folder_basename(&self) -> Option<&str> {
        let raw = self.folder.as_deref()?.trim().trim_end_matches('/');
        if raw.is_empty() {
            return None;
        }
        Path::new(raw)
            .file_name()
            .and_then(|s| s.to_str())
            .filter(|s| !s.is_empty())
            .or(Some(raw))
    }
}

/// Structured result of querying and filtering live Lico sessions for a workspace.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LicoSessionCatalog {
    pub source_label: String,
    pub entries: Vec<LicoSessionOption>,
    pub allow_manual_input: bool,
    pub warning: Option<String>,
}

fn sanitize_no_middot(s: &str) -> String {
    s.replace('\u{00B7}', " ")
}

fn clean_list(items: Vec<String>, strip_at: bool) -> Vec<String> {
    items
        .into_iter()
        .map(|s| {
            let trimmed = s.trim();
            let stripped = if strip_at {
                trimmed.trim_start_matches('@').trim()
            } else {
                trimmed
            };
            sanitize_no_middot(stripped)
        })
        .filter(|s| !s.is_empty())
        .collect()
}

/// Resolve the global Lico sessions config file path:
/// 1. `VCUE_LICO_SESSIONS_CONFIG` env override if set and non-empty
/// 2. `$XDG_CONFIG_HOME/lico/vcue_sessions.json` if set and non-empty
/// 3. `$HOME/.config/lico/vcue_sessions.json`
pub fn global_lico_sessions_config_path() -> Option<PathBuf> {
    if let Ok(raw) = env::var(GLOBAL_LICO_SESSIONS_ENV) {
        let trimmed = raw.trim();
        if !trimmed.is_empty() {
            return Some(PathBuf::from(trimmed));
        }
    }
    if let Ok(xdg) = env::var("XDG_CONFIG_HOME") {
        let trimmed = xdg.trim();
        if !trimmed.is_empty() {
            return Some(PathBuf::from(trimmed).join("lico").join("vcue_sessions.json"));
        }
    }
    if let Ok(home) = env::var("HOME") {
        let trimmed = home.trim();
        if !trimmed.is_empty() {
            return Some(
                PathBuf::from(trimmed)
                    .join(".config")
                    .join("lico")
                    .join("vcue_sessions.json"),
            );
        }
    }
    None
}

/// Project-scoped Lico sessions config path (`<workspace_dir>/.lico/vcue_sessions.json`).
pub fn project_lico_sessions_config_path(workspace_dir: &Path) -> PathBuf {
    workspace_dir.join(LICO_SESSIONS_REL_PATH)
}

fn read_raw_config_file(path: &Path, tier: &str) -> (Option<RawLicoSessionsFile>, Option<String>) {
    if !path.exists() {
        return (None, None);
    }
    let text = match fs::read_to_string(path) {
        Ok(t) => t,
        Err(e) => {
            return (
                None,
                Some(sanitize_no_middot(&format!(
                    "Failed to read {tier} Lico sessions config ({}): {e}",
                    path.display()
                ))),
            );
        }
    };
    match serde_json::from_str::<RawLicoSessionsFile>(&text) {
        Ok(parsed) => (Some(parsed), None),
        Err(e) => (
            None,
            Some(sanitize_no_middot(&format!(
                "Invalid JSON in {tier} Lico sessions config ({}): {e}",
                path.display()
            ))),
        ),
    }
}

fn resolve_raw_single(raw: RawLicoSessionsFile) -> LicoSessionsConfig {
    LicoSessionsConfig {
        schema: raw
            .schema
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty())
            .unwrap_or_else(default_schema),
        replace: raw.replace,
        sessions: raw
            .sessions
            .map(|v| clean_list(v, true))
            .unwrap_or_default(),
        name_patterns: raw
            .name_patterns
            .map(|v| clean_list(v, false))
            .unwrap_or_default(),
        folder_prefixes: raw
            .folder_prefixes
            .map(|v| clean_list(v, false))
            .unwrap_or_default(),
        exclude_names: raw
            .exclude_names
            .map(|v| clean_list(v, true))
            .unwrap_or_default(),
        allow_manual_input: raw.allow_manual_input.unwrap_or(true),
    }
}

fn merge_global_and_project(
    global: LicoSessionsConfig,
    proj_raw: RawLicoSessionsFile,
) -> (LicoSessionsConfig, &'static str) {
    if proj_raw.replace {
        return (resolve_raw_single(proj_raw), "project");
    }
    let proj_sessions = proj_raw.sessions.map(|v| clean_list(v, true));
    let proj_patterns = proj_raw.name_patterns.map(|v| clean_list(v, false));
    let proj_folders = proj_raw.folder_prefixes.map(|v| clean_list(v, false));
    let proj_excludes = proj_raw.exclude_names.map(|v| clean_list(v, true));

    let proj_defines_nonempty_allow = proj_sessions.as_ref().is_some_and(|v| !v.is_empty())
        || proj_patterns.as_ref().is_some_and(|v| !v.is_empty())
        || proj_folders.as_ref().is_some_and(|v| !v.is_empty());

    let (sessions, name_patterns, folder_prefixes) = if proj_defines_nonempty_allow {
        (
            proj_sessions.unwrap_or_default(),
            proj_patterns.unwrap_or_default(),
            proj_folders.unwrap_or_default(),
        )
    } else {
        (
            proj_sessions.unwrap_or(global.sessions),
            proj_patterns.unwrap_or(global.name_patterns),
            proj_folders.unwrap_or(global.folder_prefixes),
        )
    };

    let merged = LicoSessionsConfig {
        schema: proj_raw
            .schema
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty())
            .unwrap_or(global.schema),
        replace: false,
        sessions,
        name_patterns,
        folder_prefixes,
        exclude_names: proj_excludes.unwrap_or(global.exclude_names),
        allow_manual_input: proj_raw
            .allow_manual_input
            .unwrap_or(global.allow_manual_input),
    };
    let label = if proj_defines_nonempty_allow {
        "project"
    } else {
        "project+global"
    };
    (merged, label)
}

fn combine_warnings(a: Option<String>, b: Option<String>) -> Option<String> {
    match (a, b) {
        (Some(x), Some(y)) => Some(format!("{x}; {y}")),
        (Some(x), None) => Some(x),
        (None, Some(y)) => Some(y),
        (None, None) => None,
    }
}

/// Load 2-tier Lico sessions config (global + project override) without panicking on
/// missing or malformed JSON files.
///
/// Precedence rules:
/// - If project config sets `"replace": true`, project completely replaces global.
/// - If project config defines any non-empty allowlist rule (`sessions`, `name_patterns`,
///   or `folder_prefixes`), project allowlist rules take precedence over global allowlist
///   rules while `exclude_names` and `allow_manual_input` override when present.
/// - Otherwise, each explicitly provided project field overrides the corresponding global
///   field and omitted fields inherit from global.
pub fn load_lico_sessions_config(workspace_dir: &Path) -> LoadedLicoSessionsConfig {
    let global_path = global_lico_sessions_config_path();
    let project_path = project_lico_sessions_config_path(workspace_dir);

    let (global_raw, global_warn) = match global_path.as_deref() {
        Some(p) => read_raw_config_file(p, "global"),
        None => (None, None),
    };
    let (project_raw, project_warn) = read_raw_config_file(&project_path, "project");
    let warning = combine_warnings(global_warn, project_warn);

    match (global_raw, project_raw) {
        (None, None) => LoadedLicoSessionsConfig {
            config: LicoSessionsConfig::default(),
            source_label: "none".to_string(),
            has_config: false,
            warning,
        },
        (Some(g), None) => LoadedLicoSessionsConfig {
            config: resolve_raw_single(g),
            source_label: "global".to_string(),
            has_config: true,
            warning,
        },
        (None, Some(p)) => LoadedLicoSessionsConfig {
            config: resolve_raw_single(p),
            source_label: "project".to_string(),
            has_config: true,
            warning,
        },
        (Some(g), Some(p)) => {
            let (cfg, label) = merge_global_and_project(resolve_raw_single(g), p);
            LoadedLicoSessionsConfig {
                config: cfg,
                source_label: label.to_string(),
                has_config: true,
                warning,
            }
        }
    }
}

/// Case-insensitive `*` wildcard glob matcher (Unicode-safe, linear backtracking).
pub fn wildcard_match_case_insensitive(pattern: &str, text: &str) -> bool {
    let p: Vec<char> = pattern.trim().to_lowercase().chars().collect();
    let t: Vec<char> = text.trim().to_lowercase().chars().collect();
    let (mut pi, mut ti) = (0usize, 0usize);
    let mut star_pi: Option<usize> = None;
    let mut star_ti: usize = 0;

    while ti < t.len() {
        if pi < p.len() && p[pi] == '*' {
            star_pi = Some(pi);
            pi += 1;
            star_ti = ti;
        } else if pi < p.len() && p[pi] == t[ti] {
            pi += 1;
            ti += 1;
        } else if let Some(sp) = star_pi {
            star_ti += 1;
            ti = star_ti;
            pi = sp + 1;
        } else {
            return false;
        }
    }
    while pi < p.len() && p[pi] == '*' {
        pi += 1;
    }
    pi == p.len()
}

fn normalize_path_prefix(raw: &str) -> String {
    let trimmed = raw.trim().replace('\\', "/");
    let expanded = if let Some(rest) = trimmed.strip_prefix("~/") {
        if let Ok(home) = env::var("HOME") {
            let h = home.trim().trim_end_matches('/');
            if !h.is_empty() {
                format!("{h}/{rest}")
            } else {
                trimmed
            }
        } else {
            trimmed
        }
    } else if trimmed == "~" {
        env::var("HOME")
            .ok()
            .map(|h| h.trim().to_string())
            .filter(|h| !h.is_empty())
            .unwrap_or(trimmed)
    } else {
        trimmed
    };
    if expanded == "/" {
        "/".to_string()
    } else {
        expanded.trim_end_matches('/').to_string()
    }
}

fn folder_matches_prefix(folder: &str, prefix: &str) -> bool {
    let norm_f = normalize_path_prefix(folder);
    let norm_p = normalize_path_prefix(prefix);
    if norm_f.is_empty() || norm_p.is_empty() {
        return false;
    }
    if norm_p == "/" {
        return norm_f.starts_with('/');
    }
    if norm_f == norm_p {
        return true;
    }
    norm_f
        .strip_prefix(&norm_p)
        .is_some_and(|rest| rest.starts_with('/'))
}

fn session_is_excluded(opt: &LicoSessionOption, excludes: &[String]) -> bool {
    excludes.iter().any(|rule| {
        (!opt.name.trim().is_empty() && wildcard_match_case_insensitive(rule, &opt.name))
            || (!opt.id.trim().is_empty() && wildcard_match_case_insensitive(rule, &opt.id))
    })
}

fn session_matches_allowlist(opt: &LicoSessionOption, cfg: &LicoSessionsConfig) -> bool {
    if !cfg.has_allow_rules() {
        return true;
    }
    if cfg.sessions.iter().any(|s| {
        opt.id == *s
            || (!opt.name.trim().is_empty()
                && opt.name.trim().to_lowercase() == s.trim().to_lowercase())
    }) {
        return true;
    }
    if !opt.name.trim().is_empty()
        && cfg
            .name_patterns
            .iter()
            .any(|pat| wildcard_match_case_insensitive(pat, &opt.name))
    {
        return true;
    }
    if let Some(ref folder) = opt.folder {
        if cfg
            .folder_prefixes
            .iter()
            .any(|pfx| folder_matches_prefix(folder, pfx))
        {
            return true;
        }
    }
    false
}

/// Filter a slice of live Lico sessions using the resolved config (`exclude_names` always
/// wins over allowlist rules).
pub fn filter_lico_sessions(
    sessions: &[LicoSessionOption],
    cfg: &LicoSessionsConfig,
) -> Vec<LicoSessionOption> {
    sessions
        .iter()
        .filter(|opt| !session_is_excluded(opt, &cfg.exclude_names))
        .filter(|opt| session_matches_allowlist(opt, cfg))
        .cloned()
        .collect()
}

fn extract_str(obj: &serde_json::Map<String, Value>, keys: &[&str]) -> Option<String> {
    for k in keys {
        if let Some(s) = obj
            .get(*k)
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|v| !v.is_empty())
        {
            return Some(sanitize_no_middot(s));
        }
    }
    None
}

fn extract_busy(obj: &serde_json::Map<String, Value>, state: Option<&str>) -> bool {
    if let Some(b) = obj.get("busy").and_then(Value::as_bool) {
        return b;
    }
    state.is_some_and(|s| s.eq_ignore_ascii_case("busy"))
}

fn parse_session_list_entries(stdout: &str) -> Result<Vec<LicoSessionOption>, String> {
    let trimmed = stdout.trim();
    if trimmed.is_empty() {
        return Ok(Vec::new());
    }
    let items: Vec<Value> = match serde_json::from_str::<Value>(trimmed) {
        Ok(Value::Array(arr)) => arr,
        Ok(Value::Object(mut obj)) => match obj.remove("sessions") {
            Some(Value::Array(arr)) => arr,
            _ => return Err("unexpected JSON object from lico session list".to_string()),
        },
        Ok(_) => return Err("unexpected JSON value from lico session list".to_string()),
        Err(_) => {
            let mut lines_out = Vec::new();
            for line in trimmed.lines() {
                let l = line.trim();
                if l.is_empty() {
                    continue;
                }
                let v = serde_json::from_str::<Value>(l)
                    .map_err(|_| "invalid JSON from lico session list".to_string())?;
                if !v.is_object() {
                    return Err("invalid JSON line from lico session list".to_string());
                }
                lines_out.push(v);
            }
            lines_out
        }
    };

    let mut out = Vec::with_capacity(items.len());
    for item in items {
        let Some(obj) = item.as_object() else {
            return Err("invalid session entry in lico session list".to_string());
        };
        let Some(id) = extract_str(obj, &["session", "id"]) else {
            return Err("missing session id in lico session list".to_string());
        };
        let name = extract_str(obj, &["name"]).unwrap_or_default();
        let state = extract_str(obj, &["state", "status"]);
        let busy = extract_busy(obj, state.as_deref());
        let folder = extract_str(obj, &["folder", "cwd", "workspace", "dir"]);
        let kind = extract_str(obj, &["kind"]);
        out.push(LicoSessionOption {
            id,
            name,
            state,
            busy,
            folder,
            kind,
            ambiguous_name: false,
        });
    }
    Ok(out)
}

fn mark_ambiguous_names(sessions: &mut [LicoSessionOption]) {
    let mut counts: std::collections::HashMap<String, usize> = std::collections::HashMap::new();
    for s in sessions.iter() {
        let key = s.name.trim().to_lowercase();
        if !key.is_empty() {
            *counts.entry(key).or_insert(0) += 1;
        }
    }
    for s in sessions.iter_mut() {
        let key = s.name.trim().to_lowercase();
        s.ambiguous_name = !key.is_empty() && counts.get(&key).copied().unwrap_or(0) > 1;
    }
}

fn enrich_entry_from_show(entry: &mut LicoSessionOption, stdout: &str) {
    let Ok(val) = serde_json::from_str::<Value>(stdout.trim()) else {
        return;
    };
    let Some(obj) = val.as_object() else {
        return;
    };
    if entry.name.is_empty() {
        if let Some(name) = extract_str(obj, &["name"]) {
            entry.name = name;
        }
    }
    if let Some(st) = extract_str(obj, &["state", "status"]) {
        entry.state = Some(st);
    }
    entry.busy = extract_busy(obj, entry.state.as_deref());
    if entry.folder.is_none() {
        entry.folder = extract_str(obj, &["folder", "cwd", "workspace", "dir"]);
    }
    if entry.kind.is_none() {
        entry.kind = extract_str(obj, &["kind"]);
    }
}

/// Query live Lico sessions (`lico session list` + `lico session show <id>` when metadata
/// such as `name` or `folder` is absent), filter them via the 2-tier `.lico/vcue_sessions.json`
/// config, and return a non-panicking structured catalog for the GUI selector.
pub fn list_configured_lico_sessions(
    workspace_dir: &Path,
    timeout: Duration,
) -> LicoSessionCatalog {
    let loaded = load_lico_sessions_config(workspace_dir);
    let allow_manual_input = loaded.config.allow_manual_input;

    let Some(lico_bin) = find_lico_bin() else {
        return LicoSessionCatalog {
            source_label: loaded.source_label,
            entries: Vec::new(),
            allow_manual_input,
            warning: combine_warnings(loaded.warning, Some("lico CLI not found".to_string())),
        };
    };

    let deadline = Instant::now() + timeout;
    let list_out = match run_lico_readonly_until(&lico_bin, &["session", "list"], deadline) {
        Ok(o) => o,
        Err(reason) => {
            return LicoSessionCatalog {
                source_label: loaded.source_label,
                entries: Vec::new(),
                allow_manual_input,
                warning: combine_warnings(loaded.warning, Some(sanitize_no_middot(&reason))),
            };
        }
    };
    if !list_out.success {
        let reason = concise_lico_failure_reason(list_out.code, &list_out.stdout, &list_out.stderr);
        return LicoSessionCatalog {
            source_label: loaded.source_label,
            entries: Vec::new(),
            allow_manual_input,
            warning: combine_warnings(loaded.warning, Some(sanitize_no_middot(&reason))),
        };
    }

    let mut live = match parse_session_list_entries(&list_out.stdout) {
        Ok(v) => v,
        Err(reason) => {
            return LicoSessionCatalog {
                source_label: loaded.source_label,
                entries: Vec::new(),
                allow_manual_input,
                warning: combine_warnings(loaded.warning, Some(sanitize_no_middot(&reason))),
            };
        }
    };

    let mut runtime_warn: Option<String> = None;
    for entry in &mut live {
        if !entry.name.is_empty() && entry.folder.is_some() {
            continue;
        }
        if Instant::now() >= deadline {
            runtime_warn.get_or_insert_with(|| "lico session metadata fetch timed out".to_string());
            break;
        }
        match run_lico_readonly_until(&lico_bin, &["session", "show", &entry.id], deadline) {
            Ok(show_out) if show_out.success => {
                enrich_entry_from_show(entry, &show_out.stdout);
            }
            Ok(_) => {}
            Err(e) => {
                runtime_warn.get_or_insert_with(|| sanitize_no_middot(&e));
                break;
            }
        }
    }

    mark_ambiguous_names(&mut live);
    let entries = filter_lico_sessions(&live, &loaded.config);
    let mut warning = combine_warnings(loaded.warning, runtime_warn);
    if !loaded.has_config && warning.is_none() {
        warning = Some(
            "No config file (~/.config/lico/vcue_sessions.json or .lico/vcue_sessions.json); showing all live sessions"
                .to_string(),
        );
    }

    LicoSessionCatalog {
        source_label: loaded.source_label,
        entries,
        allow_manual_input,
        warning,
    }
}
