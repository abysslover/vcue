//! V10 Lico Live Session Bridge for Director Remarks.
//!
//! Forwards saved remarks from `vcue_remarks.json` to a configured Lico session via the `lico`
//! CLI (`VCUE_LICO_BIN` > `$HOME/bin/lico` > `PATH`) and persists the reply atomically.
//! Remarks are always saved locally first; any failure marks `lico_status = "offline_saved"`.

use crate::v4_remarks_ops::{
    load_remarks, normalize_lico_session_name, update_remark_lico_state,
};
use serde_json::Value;
use std::env;
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};
use vcue_model::RemarkEntry;

const DEFAULT_LICO_TIMEOUT_SECS: u64 = 180;
const LICO_VERIFY_TOTAL_TIMEOUT: Duration = Duration::from_secs(4);

/// Outcome of verifying a configured Lico session name against the local Lico CLI/host.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum LicoSessionCheck {
    /// Lico host confirmed exactly one session matches (carrying its full ID and optional state).
    Found {
        session_id: String,
        state: Option<String>,
    },
    /// Multiple sessions share the same name or >=7-char ID prefix (Lico send refuses duplicates).
    Ambiguous {
        count: usize,
        ids: Vec<String>,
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

fn first_meaningful_line(primary: &str, fallback: &str) -> Option<String> {
    for src in [primary, fallback] {
        for raw in src.lines() {
            let line = raw.trim().replace('\u{00B7}', " ");
            if line.is_empty() {
                continue;
            }
            if line.starts_with("usage: lico") || line.starts_with("Usage: lico") {
                continue;
            }
            let truncated: String = line.chars().take(120).collect();
            return Some(truncated);
        }
    }
    None
}

fn looks_like_lico_usage_dump(stdout: &str, stderr: &str) -> bool {
    let combined = format!("{stderr}\n{stdout}");
    combined.contains("usage: lico") || combined.contains("Usage: lico")
}

/// Collapse raw `lico` CLI exit code + stdout/stderr into a concise single-line user-facing
/// reason, explicitly distinguishing missing `LICO_SOCKET`/`XDG_RUNTIME_DIR` env vars on
/// exit 1 usage dumps and offline host on exit 3.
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
    if let Some(line) = first_meaningful_line(stderr, stdout) {
        return line;
    }
    match exit_code {
        Some(2) => "session not found".to_string(),
        Some(c) => format!("exit status {c}"),
        None => "terminated by signal".to_string(),
    }
}

struct LicoCmdOut {
    success: bool,
    code: Option<i32>,
    stdout: String,
    stderr: String,
}

fn run_lico_readonly_until(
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
                    // Detach readers on timeout so any grandchild holding pipe FDs cannot stall us.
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
                ids: prefix_ids.into_iter().map(|(id, _)| id).collect(),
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
            ids: name_matches.into_iter().map(|(id, _)| id).collect(),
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

fn is_executable_file(path: &Path) -> bool {
    let Ok(meta) = std::fs::metadata(path) else {
        return false;
    };
    if !meta.is_file() {
        return false;
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        meta.permissions().mode() & 0o111 != 0
    }
    #[cfg(not(unix))]
    {
        true
    }
}

/// Locate the `lico` binary: `VCUE_LICO_BIN` first (strict override when non-empty),
/// then `$HOME/bin/lico`, then `lico` on `PATH`.
pub fn find_lico_bin() -> Option<PathBuf> {
    if let Ok(raw) = env::var("VCUE_LICO_BIN") {
        let trimmed = raw.trim();
        if !trimmed.is_empty() {
            let p = PathBuf::from(trimmed);
            return is_executable_file(&p).then_some(p);
        }
    }
    if let Ok(home) = env::var("HOME") {
        let trimmed = home.trim();
        if !trimmed.is_empty() {
            let cand = PathBuf::from(trimmed).join("bin").join("lico");
            if is_executable_file(&cand) {
                return Some(cand);
            }
        }
    }
    if let Some(path_var) = env::var_os("PATH") {
        for dir in env::split_paths(&path_var) {
            let cand = dir.join("lico");
            if is_executable_file(&cand) {
                return Some(cand);
            }
        }
    }
    None
}

fn format_chapter_time(sec: f64) -> String {
    let clamped = if sec.is_finite() && sec >= 0.0 { sec } else { 0.0 };
    let total_tenths = (clamped * 10.0).round() as u64;
    let (mins, rem) = (total_tenths / 600, total_tenths % 600);
    format!("{mins:02}:{:02}.{}", rem / 10, rem % 10)
}

/// Build a structured plain-text message with full remark, timeline range, and video context.
pub fn format_lico_remark_message(root: &Path, remark: &RemarkEntry) -> String {
    let ctx = &remark.context;
    let mut lines = vec![
        "[VCUE Director Remark]".to_string(),
        format!("Workspace: {}", root.display()),
        format!("Remark ID: {}", remark.id),
        format!("Tab: {}", ctx.tab),
    ];
    if let Some(ref shot_id) = ctx.shot_id {
        lines.push(format!("Shot: {shot_id}"));
    }
    if let (Some(s), Some(e)) = (ctx.range_start_frame, ctx.range_end_frame) {
        lines.push(format!("Frame Range: f{s}..f{e}"));
    } else if let Some(f) = ctx.local_frame {
        lines.push(format!("Frame: f{f}"));
    }
    if let (Some(gs), Some(ge)) = (ctx.range_start_global, ctx.range_end_global) {
        lines.push(format!("Global Range: g{gs}..g{ge}"));
    } else if let Some(gf) = ctx.global_frame {
        lines.push(format!("Global Frame: g{gf}"));
    }
    if let Some(sec) = ctx.chapter_time_sec {
        lines.push(format!("Chapter Time: {}", format_chapter_time(sec)));
    }
    if let Some(ref video_path) = ctx.video_path {
        lines.push(format!("Video: {video_path}"));
    }
    if let Some(ref bgm_id) = ctx.bgm_candidate_id {
        let label = ctx.bgm_label.as_deref().unwrap_or(bgm_id.as_str());
        match ctx.bgm_pos_sec {
            Some(sec) => lines.push(format!("BGM: {label} ({})", format_chapter_time(sec))),
            None => lines.push(format!("BGM: {label}")),
        }
    }
    lines.push(String::new());
    lines.push("Remark:".to_string());
    lines.push(remark.text.clone());
    lines.join("\n")
}

fn extract_json_answer(v: &Value) -> Option<String> {
    v.get("answer")
        .and_then(Value::as_str)
        .map(|s| s.trim().replace('\u{00B7}', " "))
        .filter(|s| !s.is_empty())
}

fn parse_lico_answer(stdout: &str) -> Option<String> {
    let trimmed = stdout.trim();
    if trimmed.is_empty() {
        return None;
    }
    if let Ok(val) = serde_json::from_str::<Value>(trimmed) {
        if val.is_object() {
            return extract_json_answer(&val);
        }
    }
    for line in trimmed.lines().rev() {
        if let Ok(val) = serde_json::from_str::<Value>(line.trim()) {
            if val.is_object() && val.get("answer").is_some() {
                return extract_json_answer(&val);
            }
        }
    }
    let clean = trimmed.replace('\u{00B7}', " ");
    (!clean.is_empty()).then_some(clean)
}

fn mark_offline(root: &Path, remark_id: &str, session: &str) {
    let _ = update_remark_lico_state(root, remark_id, Some(session), "offline_saved", None);
}

/// Forward an already-saved remark to a live Lico session and persist its reply atomically.
pub fn send_remark_to_lico_and_store_reply(
    root: &Path,
    remark_id: &str,
    session_name: &str,
    timeout_secs: u64,
) -> Result<String, String> {
    let Some(session_owned) = normalize_lico_session_name(session_name) else {
        return Err("lico session name must not be empty".to_string());
    };
    let session = session_owned.as_str();
    let store = load_remarks(root)?;
    let target = remark_id.trim();
    let target_seq = target.parse::<u64>().ok().or_else(|| {
        target
            .strip_prefix("rem_")
            .or_else(|| target.strip_prefix("REM_"))
            .and_then(|s| s.parse::<u64>().ok())
    });
    let remark = store
        .remarks
        .iter()
        .find(|r| r.id.eq_ignore_ascii_case(target) || target_seq == Some(r.seq))
        .cloned()
        .ok_or_else(|| format!("remark '{target}' not found"))?;

    let Some(lico_bin) = find_lico_bin() else {
        mark_offline(root, &remark.id, session);
        return Err("lico CLI not found (remark saved locally)".to_string());
    };

    update_remark_lico_state(root, &remark.id, Some(session), "sending", None)?;

    let message = format_lico_remark_message(root, &remark);
    let timeout_str = timeout_secs.max(1).to_string();
    let mut child = Command::new(&lico_bin)
        .args([
            "session", "send", session, "-", "--request-id", &remark.id, "--wait", "--timeout",
            &timeout_str,
        ])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|e| {
            mark_offline(root, &remark.id, session);
            format!("failed to spawn lico CLI: {e}")
        })?;

    if let Some(mut stdin) = child.stdin.take() {
        if let Err(e) = stdin.write_all(message.as_bytes()) {
            let _ = child.kill();
            let _ = child.wait();
            mark_offline(root, &remark.id, session);
            return Err(format!("failed to write remark to lico stdin: {e}"));
        }
    }

    let output = child.wait_with_output().map_err(|e| {
        mark_offline(root, &remark.id, session);
        format!("failed waiting for lico CLI: {e}")
    })?;

    if !output.status.success() {
        mark_offline(root, &remark.id, session);
        let stdout = String::from_utf8_lossy(&output.stdout);
        let stderr = String::from_utf8_lossy(&output.stderr);
        let detail = concise_lico_failure_reason(output.status.code(), &stdout, &stderr);
        return Err(format!("lico session send failed ({detail})"));
    }

    let stdout = String::from_utf8_lossy(&output.stdout);
    let Some(answer) = parse_lico_answer(&stdout) else {
        mark_offline(root, &remark.id, session);
        return Err("lico returned empty answer (remark saved locally)".to_string());
    };

    update_remark_lico_state(root, &remark.id, Some(session), "replied", Some(&answer))?;
    Ok(answer)
}

/// Spawn a detached background thread to forward a saved remark to Lico and store the reply.
pub fn spawn_lico_remark_send(root: PathBuf, remark_id: String, session_name: String) {
    let (fb_root, fb_id, fb_sess) = (root.clone(), remark_id.clone(), session_name.clone());
    if std::thread::Builder::new()
        .name("vcue-lico-send".into())
        .spawn(move || {
            let _ = send_remark_to_lico_and_store_reply(
                &root,
                &remark_id,
                &session_name,
                DEFAULT_LICO_TIMEOUT_SECS,
            );
        })
        .is_err()
    {
        mark_offline(&fb_root, &fb_id, &fb_sess);
    }
}
