//! V10 Lico Live Session Bridge for Director Remarks.
//!
//! Forwards saved remarks from `vcue_remarks.json` to a configured Lico session via the `lico`
//! CLI (`VCUE_LICO_BIN` > `$HOME/bin/lico` > `PATH`) and persists the reply atomically.
//! Remarks are always saved locally first; any failure marks `lico_status = "offline_saved"`.

use crate::v4_lico_verify::{
    looks_like_lico_usage_dump, run_lico_readonly_until, LICO_VERIFY_TOTAL_TIMEOUT,
};
pub use crate::v4_lico_verify::{
    concise_lico_failure_reason, verify_lico_session, verify_lico_session_with_timeout,
    LicoSessionCheck,
};
use crate::v4_remarks_ops::{
    load_remarks, normalize_lico_session_name, update_remark_lico_delivery,
};
use serde_json::Value;
use std::env;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::Instant;
use vcue_model::{sha256_bytes, RemarkEntry, REMARKS_V1_FILENAME};

const DEFAULT_LICO_TIMEOUT_SECS: u64 = 180;

/// Build a workspace-scoped idempotent `--request-id` for Lico so distinct workspaces (including
/// copied folders) that both have `rem_0001` never collide in Lico's deduplication table.
/// `retry_seq == 0` is the initial send; confirmed rejections increment `retry_seq` (`_r1`, `_r2`)
/// while uncertain retries reuse the exact same ID.
pub fn workspace_lico_request_id(root: &Path, remark_id: &str, retry_seq: u32) -> String {
    let canon = std::fs::canonicalize(root).unwrap_or_else(|_| root.to_path_buf());
    let ws_hash = sha256_bytes(canon.to_string_lossy().as_bytes());
    let ws_tag = &ws_hash[..10];
    if retry_seq == 0 {
        format!("vcue_{ws_tag}_{remark_id}")
    } else {
        format!("vcue_{ws_tag}_{remark_id}_r{retry_seq}")
    }
}

fn select_request_id_for_send(root: &Path, remark: &RemarkEntry) -> (String, u32) {
    if let Some(ref existing) = remark.lico_request_id {
        let uncertain = remark.lico_delivery_uncertain == Some(true)
            || remark.lico_status.as_deref() == Some("delivered_waiting");
        if uncertain {
            return (existing.clone(), remark.lico_retry_seq.unwrap_or(0));
        }
        let next_seq = remark.lico_retry_seq.unwrap_or(0).saturating_add(1);
        return (
            workspace_lico_request_id(root, &remark.id, next_seq),
            next_seq,
        );
    }
    (workspace_lico_request_id(root, &remark.id, 0), 0)
}

fn is_lico_timeout_response(exit_code: Option<i32>, stdout: &str, stderr: &str) -> bool {
    if exit_code == Some(4) {
        return true;
    }
    for src in [stdout, stderr] {
        let trimmed = src.trim();
        if trimmed.contains("\"error\":\"timeout\"") || trimmed.contains("\"error\": \"timeout\"") {
            return true;
        }
        if let Ok(val) = serde_json::from_str::<Value>(trimmed) {
            if val.get("error").and_then(Value::as_str) == Some("timeout") {
                return true;
            }
        }
    }
    false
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

fn mark_delivery_failed(
    root: &Path,
    remark_id: &str,
    session: &str,
    reason: &str,
    req_id: &str,
    retry_seq: u32,
    uncertain: bool,
) {
    let _ = update_remark_lico_delivery(
        root,
        remark_id,
        Some(session),
        "delivery_failed",
        Some(Some(reason)),
        Some(req_id),
        Some(retry_seq),
        Some(Some(uncertain)),
        None,
    );
}

fn mark_delivered_waiting(
    root: &Path,
    remark_id: &str,
    session: &str,
    req_id: &str,
    retry_seq: u32,
) {
    let _ = update_remark_lico_delivery(
        root,
        remark_id,
        Some(session),
        "delivered_waiting",
        Some(None),
        Some(req_id),
        Some(retry_seq),
        Some(Some(true)),
        None,
    );
}

/// Forward an already-saved remark to a live Lico session and persist its delivery state/reply
/// atomically, distinguishing `"delivered_waiting"` (exit 4 / timeout) from `"delivery_failed"`
/// with a concise one-line reason and workspace-scoped `--request-id`.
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

    let (req_id, retry_seq) = select_request_id_for_send(root, &remark);

    let Some(lico_bin) = find_lico_bin() else {
        let reason = "lico CLI not found";
        mark_delivery_failed(root, &remark.id, session, reason, &req_id, retry_seq, false);
        return Err(format!("{reason} (remark saved locally)"));
    };

    update_remark_lico_delivery(
        root,
        &remark.id,
        Some(session),
        "sending",
        Some(None),
        Some(&req_id),
        Some(retry_seq),
        Some(Some(true)),
        None,
    )?;

    let message = format_lico_remark_message(root, &remark);
    let timeout_str = timeout_secs.max(1).to_string();
    let mut child = Command::new(&lico_bin)
        .args([
            "session", "send", session, "-", "--request-id", &req_id, "--wait", "--timeout",
            &timeout_str,
        ])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|e| {
            let reason = format!("failed to spawn lico CLI: {e}");
            mark_delivery_failed(root, &remark.id, session, &reason, &req_id, retry_seq, false);
            reason
        })?;

    if let Some(mut stdin) = child.stdin.take() {
        if let Err(e) = stdin.write_all(message.as_bytes()) {
            let _ = child.kill();
            let _ = child.wait();
            let reason = format!("failed writing remark to lico stdin: {e}");
            mark_delivery_failed(root, &remark.id, session, &reason, &req_id, retry_seq, true);
            return Err(reason);
        }
    }

    let output = child.wait_with_output().map_err(|e| {
        let reason = format!("failed waiting for lico CLI: {e}");
        mark_delivery_failed(root, &remark.id, session, &reason, &req_id, retry_seq, true);
        reason
    })?;

    let stdout = String::from_utf8_lossy(&output.stdout);
    let stderr = String::from_utf8_lossy(&output.stderr);
    let code = output.status.code();

    if !output.status.success() {
        if is_lico_timeout_response(code, &stdout, &stderr) {
            mark_delivered_waiting(root, &remark.id, session, &req_id, retry_seq);
            return Err("delivered to Lico, waiting for reply (timeout)".to_string());
        }
        let detail = concise_lico_failure_reason(code, &stdout, &stderr);
        let confirmed_not_delivered = matches!(code, Some(1 | 2 | 3))
            || looks_like_lico_usage_dump(&stdout, &stderr)
            || stderr.to_ascii_lowercase().contains("cannot reach the host");
        mark_delivery_failed(
            root,
            &remark.id,
            session,
            &detail,
            &req_id,
            retry_seq,
            !confirmed_not_delivered,
        );
        return Err(format!("lico session send failed ({detail})"));
    }

    let Some(answer) = parse_lico_answer(&stdout) else {
        mark_delivered_waiting(root, &remark.id, session, &req_id, retry_seq);
        return Err("delivered to Lico, waiting for reply (empty response)".to_string());
    };

    update_remark_lico_delivery(
        root,
        &remark.id,
        Some(session),
        "replied",
        Some(None),
        Some(&req_id),
        Some(retry_seq),
        Some(None),
        Some(&answer),
    )?;
    Ok(answer)
}

/// Poll `lico input status <session> <request_id>` for remarks currently in `"delivered_waiting"`
/// so late replies from long agent turns transition cleanly into `"replied"`.
pub fn poll_lico_waiting_replies(root: &Path) -> Result<usize, String> {
    if !root.join(REMARKS_V1_FILENAME).is_file() {
        return Ok(0);
    }
    let Some(lico_bin) = find_lico_bin() else {
        return Ok(0);
    };
    let store = load_remarks(root)?;
    let waiting: Vec<(String, String, String, u32)> = store
        .remarks
        .iter()
        .filter(|r| r.lico_status.as_deref() == Some("delivered_waiting") && r.reply.is_none())
        .filter_map(|r| {
            let sess = r
                .lico_session
                .as_deref()
                .and_then(normalize_lico_session_name)?;
            let req_id = r.lico_request_id.clone()?;
            Some((r.id.clone(), sess, req_id, r.lico_retry_seq.unwrap_or(0)))
        })
        .collect();
    if waiting.is_empty() {
        return Ok(0);
    }
    let deadline = Instant::now() + LICO_VERIFY_TOTAL_TIMEOUT;
    let mut updated = 0usize;
    for (rid, sess, req_id, retry_seq) in waiting {
        let Ok(out) = run_lico_readonly_until(&lico_bin, &["input", "status", &sess, &req_id], deadline) else {
            break;
        };
        if !out.success {
            continue;
        }
        if let Some(answer) = parse_lico_answer(&out.stdout) {
            if update_remark_lico_delivery(
                root,
                &rid,
                Some(&sess),
                "replied",
                Some(None),
                Some(&req_id),
                Some(retry_seq),
                Some(None),
                Some(&answer),
            )
            .is_ok()
            {
                updated += 1;
            }
        }
    }
    Ok(updated)
}

/// Spawn a detached background thread to forward a saved remark to Lico and store its state/reply.
pub fn spawn_lico_remark_send(root: PathBuf, remark_id: String, session_name: String) {
    let (fb_root, fb_id, fb_sess) = (root.clone(), remark_id.clone(), session_name.clone());
    if std::thread::Builder::new()
        .name("vcue-lico-send".into())
        .spawn(move || {
            if let Err(err) = send_remark_to_lico_and_store_reply(
                &root,
                &remark_id,
                &session_name,
                DEFAULT_LICO_TIMEOUT_SECS,
            ) {
                if let Ok(store) = load_remarks(&root) {
                    let still_sending = store.remarks.iter().any(|r| {
                        r.id == remark_id
                            && matches!(r.lico_status.as_deref(), None | Some("sending"))
                    });
                    if still_sending {
                        let req_id = workspace_lico_request_id(&root, &remark_id, 0);
                        mark_delivery_failed(
                            &root,
                            &remark_id,
                            &session_name,
                            &err,
                            &req_id,
                            0,
                            false,
                        );
                    }
                }
            }
        })
        .is_err()
    {
        let req_id = workspace_lico_request_id(&fb_root, &fb_id, 0);
        mark_delivery_failed(
            &fb_root,
            &fb_id,
            &fb_sess,
            "failed to spawn background Lico sender thread",
            &req_id,
            0,
            false,
        );
    }
}
