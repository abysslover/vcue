//! Read-only Lico session verification (`session list` + per-session `session show <full_id>`)
//! and concise CLI failure classification with concurrent stdout/stderr pipe draining.

use crate::v4_lico_bridge::find_lico_bin;
use crate::v4_remarks_ops::normalize_lico_session_name;
use serde_json::Value;
use std::env;
use std::io::Read;
use std::path::Path;
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

pub(crate) const LICO_VERIFY_TOTAL_TIMEOUT: Duration = Duration::from_secs(4);

/// Outcome of verifying a configured Lico session name against the local Lico CLI/host.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum LicoSessionCheck {
    /// Lico host confirmed exactly one session matches (carrying its full ID and optional state).
    Found {
        session_id: String,
        state: Option<String>,
    },
    /// Multiple sessions share the same name or >=7-char ID prefix (Lico send refuses duplicates).
    /// `sessions` stores `(full_id, state)` so UI can show e.g. `s38f7aa(running), sa5c4eb(disconnected)`.
    Ambiguous {
        count: usize,
        ids: Vec<String>,
        sessions: Vec<(String, Option<String>)>,
    },
    /// `session list` and EVERY `session show` succeeded with valid JSON and zero sessions matched.
    NotFound(String),
    /// Could not verify with certainty (CLI absent, socket env unset, offline, `list` failed,
    /// any `show` failed/timed out/closed mid-check, or invalid JSON). Never blocks saving.
    Unverified(String),
}

impl LicoSessionCheck {
    pub fn is_disconnected_state(state: Option<&str>) -> bool {
        state.is_some_and(|s| {
            let low = s.trim().to_ascii_lowercase();
            matches!(low.as_str(), "disconnected" | "stopped" | "closed" | "dead")
        })
    }
}

fn lico_socket_env_missing() -> bool {
    let has_sock = env::var("LICO_SOCKET")
        .map(|v| !v.trim().is_empty())
        .unwrap_or(false);
    let has_xdg = env::var("XDG_RUNTIME_DIR")
        .map(|v| !v.trim().is_empty())
        .unwrap_or(false);
    !has_sock && !has_xdg
}

fn is_ignorable_lico_stderr_line(line: &str) -> bool {
    let low = line.to_ascii_lowercase();
    low.starts_with("usage: lico") || low.starts_with("request id ")
}

fn extract_json_error_field(src: &str) -> Option<String> {
    let trimmed = src.trim();
    if trimmed.is_empty() {
        return None;
    }
    let parse_obj = |s: &str| -> Option<String> {
        let v: Value = serde_json::from_str(s).ok()?;
        let err = v.get("error").and_then(Value::as_str)?.trim();
        if err.is_empty() {
            return None;
        }
        Some(err.replace('\u{00B7}', " ").chars().take(120).collect())
    };
    if let Some(e) = parse_obj(trimmed) {
        return Some(e);
    }
    for line in trimmed.lines().rev() {
        if let Some(e) = parse_obj(line.trim()) {
            return Some(e);
        }
    }
    None
}

fn first_meaningful_line(primary: &str, fallback: &str) -> Option<String> {
    for src in [primary, fallback] {
        for raw in src.lines() {
            let line = raw.trim().replace('\u{00B7}', " ");
            if line.is_empty() || is_ignorable_lico_stderr_line(&line) {
                continue;
            }
            let truncated: String = line.chars().take(120).collect();
            return Some(truncated);
        }
    }
    None
}

pub(crate) fn looks_like_lico_usage_dump(stdout: &str, stderr: &str) -> bool {
    let combined = format!("{stderr}\n{stdout}");
    combined.contains("usage: lico") || combined.contains("Usage: lico")
}

/// Collapse raw `lico` CLI exit code + stdout/stderr into a concise single-line user-facing
/// reason, explicitly distinguishing missing `LICO_SOCKET`/`XDG_RUNTIME_DIR` env vars on
/// exit 1 usage dumps, offline host on exit 3, JSON `{"ok":0,"error":"..."}` replies, and
/// skipping Lico's unconditional `request id <rid>` stderr echo line.
pub fn concise_lico_failure_reason(
    exit_code: Option<i32>,
    stdout: &str,
    stderr: &str,
) -> String {
    let usage_dump = looks_like_lico_usage_dump(stdout, stderr);
    if usage_dump {
        if lico_socket_env_missing() {
            return "Lico socket env missing (LICO_SOCKET / XDG_RUNTIME_DIR unset)".to_string();
        }
        return format!(
            "Lico CLI rejected request (exit {})",
            exit_code.unwrap_or(1)
        );
    }
    if exit_code == Some(3)
        || stderr.to_ascii_lowercase().contains("cannot reach the host")
        || stdout.to_ascii_lowercase().contains("cannot reach the host")
    {
        return "cannot reach Lico host (offline)".to_string();
    }
    if exit_code == Some(4) || stdout.contains("\"timeout\"") || stderr.contains("\"timeout\"") {
        return "timed out waiting for reply".to_string();
    }
    if let Some(err) = extract_json_error_field(stdout).or_else(|| extract_json_error_field(stderr))
    {
        return err;
    }
    if let Some(line) = first_meaningful_line(stderr, stdout) {
        return line;
    }
    match exit_code {
        Some(2) => "session not found".to_string(),
        Some(c) => format!("exit status {c}"),
        None => "terminated by signal".to_string(),
    }
}

pub(crate) struct LicoCmdOut {
    pub success: bool,
    pub code: Option<i32>,
    pub stdout: String,
    pub stderr: String,
}

pub(crate) fn run_lico_readonly_until(
    lico_bin: &Path,
    args: &[&str],
    deadline: Instant,
) -> Result<LicoCmdOut, String> {
    if Instant::now() >= deadline {
        return Err("lico verification timed out".to_string());
    }
    let mut child = Command::new(lico_bin)
        .args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|e| format!("failed to launch lico CLI: {e}"))?;

    // Drain stdout and stderr concurrently so outputs larger than the 64 KiB OS pipe buffer
    // never deadlock the child while waiting for exit.
    let stdout_pipe = child.stdout.take();
    let stderr_pipe = child.stderr.take();
    let out_reader = std::thread::spawn(move || {
        let mut buf = Vec::new();
        if let Some(mut r) = stdout_pipe {
            let _ = r.read_to_end(&mut buf);
        }
        buf
    });
    let err_reader = std::thread::spawn(move || {
        let mut buf = Vec::new();
        if let Some(mut r) = stderr_pipe {
            let _ = r.read_to_end(&mut buf);
        }
        buf
    });

    let status = loop {
        match child.try_wait() {
            Ok(Some(st)) => break st,
            Ok(None) => {
                if Instant::now() >= deadline {
                    let _ = child.kill();
                    let _ = child.wait();
                    return Err("lico verification timed out".to_string());
                }
                std::thread::sleep(Duration::from_millis(12));
            }
            Err(e) => {
                let _ = child.kill();
                let _ = child.wait();
                return Err(format!("lico check failed: {e}"));
            }
        }
    };
    let stdout_bytes = out_reader.join().unwrap_or_default();
    let stderr_bytes = err_reader.join().unwrap_or_default();
    Ok(LicoCmdOut {
        success: status.success(),
        code: status.code(),
        stdout: String::from_utf8_lossy(&stdout_bytes).into_owned(),
        stderr: String::from_utf8_lossy(&stderr_bytes).into_owned(),
    })
}

fn parse_lico_session_list(stdout: &str) -> Result<Vec<(String, Option<String>)>, String> {
    let trimmed = stdout.trim();
    if trimmed.is_empty() {
        return Err("empty output from lico session list".to_string());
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
            if lines_out.is_empty() {
                return Err("invalid JSON from lico session list".to_string());
            }
            lines_out
        }
    };

    let mut out = Vec::with_capacity(items.len());
    for item in items {
        let Some(obj) = item.as_object() else {
            return Err("invalid session entry in lico session list".to_string());
        };
        let Some(id) = obj
            .get("session")
            .or_else(|| obj.get("id"))
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
        else {
            return Err("missing session id in lico session list".to_string());
        };
        let state = obj
            .get("state")
            .or_else(|| obj.get("status"))
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(ToOwned::to_owned);
        out.push((id.to_string(), state));
    }
    Ok(out)
}

/// Probe whether `raw_session` (normalized without leading `@`) exists in the local Lico host
/// using `lico session list` + per-session `lico session show <full_id>` under a single overall
/// timeout budget. Rejects as `NotFound` ONLY when `list` and every `show` succeed with valid
/// JSON and zero sessions match; any partial failure, timeout, or mid-check session close
/// returns `Unverified` so saving is never falsely blocked.
pub fn verify_lico_session(raw_session: &str) -> LicoSessionCheck {
    verify_lico_session_with_timeout(raw_session, LICO_VERIFY_TOTAL_TIMEOUT)
}

pub fn verify_lico_session_with_timeout(
    raw_session: &str,
    total_timeout: Duration,
) -> LicoSessionCheck {
    let Some(target) = normalize_lico_session_name(raw_session) else {
        return LicoSessionCheck::NotFound("session name must not be empty".to_string());
    };
    let Some(lico_bin) = find_lico_bin() else {
        return LicoSessionCheck::Unverified("lico CLI not found".to_string());
    };
    let deadline = Instant::now() + total_timeout;

    let list_out = match run_lico_readonly_until(&lico_bin, &["session", "list"], deadline) {
        Ok(o) => o,
        Err(reason) => return LicoSessionCheck::Unverified(reason),
    };
    if !list_out.success {
        let reason = concise_lico_failure_reason(list_out.code, &list_out.stdout, &list_out.stderr);
        return LicoSessionCheck::Unverified(reason);
    }
    let sessions = match parse_lico_session_list(&list_out.stdout) {
        Ok(s) => s,
        Err(reason) => return LicoSessionCheck::Unverified(reason),
    };

    // Direct ID match: exact full ID, or >= 7-char ID prefix (per `lico session send` rules).
    let exact_id: Vec<(String, Option<String>)> = sessions
        .iter()
        .filter(|(id, _)| id == &target)
        .cloned()
        .collect();
    if exact_id.len() == 1 {
        let (session_id, state) = exact_id.into_iter().next().unwrap();
        return LicoSessionCheck::Found { session_id, state };
    }
    if target.len() >= 7 {
        let prefix_ids: Vec<(String, Option<String>)> = sessions
            .iter()
            .filter(|(id, _)| id.starts_with(&target))
            .cloned()
            .collect();
        if prefix_ids.len() == 1 {
            let (session_id, state) = prefix_ids.into_iter().next().unwrap();
            return LicoSessionCheck::Found { session_id, state };
        }
        if prefix_ids.len() >= 2 {
            return LicoSessionCheck::Ambiguous {
                count: prefix_ids.len(),
                ids: prefix_ids.iter().map(|(id, _)| id.clone()).collect(),
                sessions: prefix_ids,
            };
        }
    }

    // Name match: call `lico session show <full_id>` for each listed session under shared deadline.
    let mut name_matches: Vec<(String, Option<String>)> = Vec::new();
    let mut incomplete_reason: Option<String> = None;

    for (full_id, list_state) in sessions {
        let show_out =
            match run_lico_readonly_until(&lico_bin, &["session", "show", &full_id], deadline) {
                Ok(o) => o,
                Err(reason) => {
                    incomplete_reason.get_or_insert(reason);
                    break;
                }
            };
        if !show_out.success {
            let reason = if show_out.code == Some(2) {
                "session closed during verification".to_string()
            } else {
                concise_lico_failure_reason(show_out.code, &show_out.stdout, &show_out.stderr)
            };
            incomplete_reason.get_or_insert(reason);
            continue;
        }
        let Ok(val) = serde_json::from_str::<Value>(show_out.stdout.trim()) else {
            incomplete_reason
                .get_or_insert_with(|| "invalid JSON from lico session show".to_string());
            continue;
        };
        let Some(obj) = val.as_object() else {
            incomplete_reason
                .get_or_insert_with(|| "unexpected JSON from lico session show".to_string());
            continue;
        };
        let name = obj
            .get("name")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty());
        let state = obj
            .get("state")
            .or_else(|| obj.get("status"))
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(ToOwned::to_owned)
            .or(list_state);
        if name == Some(target.as_str()) {
            name_matches.push((full_id, state));
        }
    }

    if name_matches.len() >= 2 {
        return LicoSessionCheck::Ambiguous {
            count: name_matches.len(),
            ids: name_matches.iter().map(|(id, _)| id.clone()).collect(),
            sessions: name_matches,
        };
    }
    if name_matches.len() == 1 {
        let (session_id, state) = name_matches.into_iter().next().unwrap();
        return LicoSessionCheck::Found { session_id, state };
    }
    if let Some(reason) = incomplete_reason {
        return LicoSessionCheck::Unverified(reason);
    }
    LicoSessionCheck::NotFound(format!("no session named '{target}'"))
}
