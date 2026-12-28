//! V10 Lico Live Session Bridge for Director Remarks.
//!
//! Forwards saved remarks from `vcue_remarks.json` to a configured Lico session via the `lico`
//! CLI (`VCUE_LICO_BIN` > `$HOME/bin/lico` > `PATH`) and persists the reply atomically.
//! Remarks are always saved locally first; any failure marks `lico_status = "offline_saved"`.

use crate::v4_remarks_ops::{load_remarks, update_remark_lico_state};
use serde_json::Value;
use std::env;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use vcue_model::RemarkEntry;

const DEFAULT_LICO_TIMEOUT_SECS: u64 = 180;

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
    let session = session_name.trim();
    if session.is_empty() {
        return Err("lico session name must not be empty".to_string());
    }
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
        let stderr = String::from_utf8_lossy(&output.stderr).trim().to_string();
        let detail = if stderr.is_empty() {
            format!("exit status {}", output.status)
        } else {
            stderr
        };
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
