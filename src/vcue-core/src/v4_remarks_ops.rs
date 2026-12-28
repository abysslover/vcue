//! V8 Remarks core operations & `vcue remarks` CLI handler.
//!
//! Always reloads the latest `vcue_remarks.json` from disk immediately before mutating and
//! saves atomically so concurrent GUI submissions and CLI agent replies never clobber each other.

use crate::cmd_helpers::is_flag_true;
use crate::commands::{CommandOutcome, DispatchOptions};
use crate::v4_lico_bridge::send_remark_to_lico_and_store_reply;
use serde_json::{json, Value};
use std::path::Path;
use std::time::{SystemTime, UNIX_EPOCH};
use vcue_model::{
    ProjectV4, RemarkContext, RemarkEntry, RemarkStatus, RemarksStore, PROJECT_V4_FILENAME,
    REMARKS_V1_FILENAME,
};

/// Pure-std UTC RFC3339 timestamp (`YYYY-MM-DDTHH:MM:SSZ`) using Howard Hinnant's civil-from-days.
pub fn utc_now_rfc3339() -> String {
    let secs = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);
    format_unix_secs_rfc3339(secs)
}

pub fn format_unix_secs_rfc3339(unix_secs: u64) -> String {
    let days = (unix_secs / 86_400) as i64;
    let rem = unix_secs % 86_400;
    let hour = rem / 3600;
    let min = (rem % 3600) / 60;
    let sec = rem % 60;

    let z = days + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = (z - era * 146_097) as u64;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let y = (yoe as i64) + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = if m <= 2 { y + 1 } else { y };
    format!("{year:04}-{m:02}-{d:02}T{hour:02}:{min:02}:{sec:02}Z")
}

/// Load `vcue_remarks.json` from `workspace_dir`, returning an empty store if missing.
pub fn load_remarks(workspace_dir: &Path) -> Result<RemarksStore, String> {
    let path = workspace_dir.join(REMARKS_V1_FILENAME);
    if !path.exists() {
        return Ok(RemarksStore::new());
    }
    RemarksStore::load(&path).map_err(|e| format!("failed to load {REMARKS_V1_FILENAME}: {e}"))
}

/// Reload latest `vcue_remarks.json` from disk, append a new remark with monotonic `seq` +
/// `rem_{seq:04}`, and save atomically.
pub fn add_remark(
    workspace_dir: &Path,
    text: &str,
    mut context: RemarkContext,
) -> Result<RemarkEntry, String> {
    let clean_text = text.trim().replace('\u{00B7}', " ");
    if clean_text.is_empty() {
        return Err("remark text must not be empty".to_string());
    }
    if context.tab.trim().is_empty() {
        context.tab = "general".to_string();
    } else {
        context.tab = context.tab.trim().to_string();
    }

    let mut store = load_remarks(workspace_dir)?;
    let max_seq = store.remarks.iter().map(|r| r.seq).max().unwrap_or(0);
    let seq = store.next_seq.max(max_seq.saturating_add(1)).max(1);
    let entry = RemarkEntry {
        id: format!("rem_{seq:04}"),
        seq,
        created_at: utc_now_rfc3339(),
        text: clean_text,
        context,
        status: RemarkStatus::Open,
        reply: None,
        replied_at: None,
        lico_session: None,
        lico_status: None,
        fixed_watch_again: None,
    };
    store.next_seq = seq.saturating_add(1);
    store.remarks.push(entry.clone());

    let path = workspace_dir.join(REMARKS_V1_FILENAME);
    store
        .save_atomic(&path)
        .map_err(|e| format!("failed to save {REMARKS_V1_FILENAME}: {e}"))?;
    Ok(entry)
}

enum SinceFilter<'a> {
    SeqGreater(u64),
    TimestampAfter(&'a str),
}

fn parse_since_filter(raw: &str) -> Option<SinceFilter<'_>> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return None;
    }
    if let Ok(n) = trimmed.parse::<u64>() {
        return Some(SinceFilter::SeqGreater(n));
    }
    if let Some(rest) = trimmed
        .strip_prefix("rem_")
        .or_else(|| trimmed.strip_prefix("REM_"))
    {
        if let Ok(n) = rest.parse::<u64>() {
            return Some(SinceFilter::SeqGreater(n));
        }
    }
    Some(SinceFilter::TimestampAfter(trimmed))
}

/// List remarks from `workspace_dir`, optionally filtered by `--since <seq|id|ts>` and `--open-only`.
pub fn list_remarks(
    workspace_dir: &Path,
    since: Option<&str>,
    open_only: bool,
) -> Result<Vec<RemarkEntry>, String> {
    let store = load_remarks(workspace_dir)?;
    let filter = since.and_then(parse_since_filter);
    let out = store
        .remarks
        .into_iter()
        .filter(|r| {
            if open_only && r.status != RemarkStatus::Open {
                return false;
            }
            match &filter {
                None => true,
                Some(SinceFilter::SeqGreater(n)) => r.seq > *n,
                Some(SinceFilter::TimestampAfter(ts)) => r.created_at.as_str() > *ts,
            }
        })
        .collect();
    Ok(out)
}

/// Reload latest `vcue_remarks.json` from disk, attach `reply_text` + `status` + `replied_at`
/// to the remark matching `id_or_seq` (e.g. `"rem_0001"` or `"1"`), and save atomically.
pub fn reply_remark(
    workspace_dir: &Path,
    id_or_seq: &str,
    reply_text: &str,
    status: RemarkStatus,
) -> Result<RemarkEntry, String> {
    let target = id_or_seq.trim();
    if target.is_empty() {
        return Err("remark id or seq must not be empty".to_string());
    }
    let clean_reply = reply_text.trim().replace('\u{00B7}', " ");
    if clean_reply.is_empty() {
        return Err("reply text must not be empty".to_string());
    }

    let mut store = load_remarks(workspace_dir)?;
    let target_seq = target.parse::<u64>().ok().or_else(|| {
        target
            .strip_prefix("rem_")
            .or_else(|| target.strip_prefix("REM_"))
            .and_then(|s| s.parse::<u64>().ok())
    });

    let entry = store
        .remarks
        .iter_mut()
        .find(|r| r.id.eq_ignore_ascii_case(target) || target_seq == Some(r.seq))
        .ok_or_else(|| format!("remark '{target}' not found in {REMARKS_V1_FILENAME}"))?;

    entry.reply = Some(clean_reply);
    entry.status = status;
    entry.replied_at = Some(utc_now_rfc3339());
    if status == RemarkStatus::Done {
        entry.fixed_watch_again = Some(true);
    }
    let updated = entry.clone();

    let path = workspace_dir.join(REMARKS_V1_FILENAME);
    store
        .save_atomic(&path)
        .map_err(|e| format!("failed to save {REMARKS_V1_FILENAME}: {e}"))?;
    Ok(updated)
}

/// Read the project-level configured Lico session name from `vcue_remarks.json` (default `None`).
pub fn get_remarks_lico_session(root: &Path) -> Result<Option<String>, String> {
    let store = load_remarks(root)?;
    Ok(store.lico_session)
}

/// Set (or clear when `None` / blank) the project-level Lico session name in `vcue_remarks.json`.
pub fn set_remarks_lico_session(
    root: &Path,
    session: Option<&str>,
) -> Result<Option<String>, String> {
    let mut store = load_remarks(root)?;
    let normalized = session
        .map(|s| s.trim().replace('\u{00B7}', " "))
        .filter(|s| !s.is_empty());
    store.lico_session = normalized.clone();
    let path = root.join(REMARKS_V1_FILENAME);
    store
        .save_atomic(&path)
        .map_err(|e| format!("failed to save {REMARKS_V1_FILENAME}: {e}"))?;
    Ok(normalized)
}

/// Atomically update a remark's Lico delivery state (`lico_session`, `lico_status`, optional `reply`).
pub fn update_remark_lico_state(
    root: &Path,
    remark_id: &str,
    lico_session: Option<&str>,
    lico_status: &str,
    reply: Option<&str>,
) -> Result<RemarkEntry, String> {
    let target = remark_id.trim();
    if target.is_empty() {
        return Err("remark id or seq must not be empty".to_string());
    }
    let clean_status = lico_status.trim().replace('\u{00B7}', " ");
    if clean_status.is_empty() {
        return Err("lico_status must not be empty".to_string());
    }

    let mut store = load_remarks(root)?;
    let target_seq = target.parse::<u64>().ok().or_else(|| {
        target
            .strip_prefix("rem_")
            .or_else(|| target.strip_prefix("REM_"))
            .and_then(|s| s.parse::<u64>().ok())
    });

    let entry = store
        .remarks
        .iter_mut()
        .find(|r| r.id.eq_ignore_ascii_case(target) || target_seq == Some(r.seq))
        .ok_or_else(|| format!("remark '{target}' not found in {REMARKS_V1_FILENAME}"))?;

    if let Some(sess) = lico_session
        .map(|s| s.trim().replace('\u{00B7}', " "))
        .filter(|s| !s.is_empty())
    {
        entry.lico_session = Some(sess);
    }
    entry.lico_status = Some(clean_status);
    if let Some(raw_reply) = reply {
        let clean_reply = raw_reply.trim().replace('\u{00B7}', " ");
        if !clean_reply.is_empty() {
            entry.reply = Some(clean_reply);
            entry.replied_at = Some(utc_now_rfc3339());
        }
    }

    let updated = entry.clone();
    let path = root.join(REMARKS_V1_FILENAME);
    store
        .save_atomic(&path)
        .map_err(|e| format!("failed to save {REMARKS_V1_FILENAME}: {e}"))?;
    Ok(updated)
}

/// Set `fixed_watch_again = Some(true)` on open/replied remarks matching `shot_id`.
/// Returns the number of remarks updated without creating `vcue_remarks.json` if absent.
pub fn mark_shot_remarks_fixed(root: &Path, shot_id: &str) -> Result<usize, String> {
    let path = root.join(REMARKS_V1_FILENAME);
    if !path.is_file() {
        return Ok(0);
    }
    let target_shot = shot_id.trim();
    if target_shot.is_empty() {
        return Ok(0);
    }

    let mut store = load_remarks(root)?;
    let mut updated_count = 0usize;
    for remark in &mut store.remarks {
        let shot_matches = remark
            .context
            .shot_id
            .as_deref()
            .map(|s| s.eq_ignore_ascii_case(target_shot))
            .unwrap_or(false);
        let eligible = remark.status != RemarkStatus::WontFix
            && (remark.status == RemarkStatus::Open
                || remark.reply.is_some()
                || remark.lico_status.as_deref() == Some("replied"));
        if shot_matches && eligible && remark.fixed_watch_again != Some(true) {
            remark.fixed_watch_again = Some(true);
            updated_count += 1;
        }
    }

    if updated_count > 0 {
        store
            .save_atomic(&path)
            .map_err(|e| format!("failed to save {REMARKS_V1_FILENAME}: {e}"))?;
    }
    Ok(updated_count)
}

fn value_as_string(v: &Value) -> Option<String> {
    match v {
        Value::String(s) => {
            let t = s.trim();
            if t.is_empty() {
                None
            } else {
                Some(t.to_string())
            }
        }
        Value::Number(n) => Some(n.to_string()),
        _ => None,
    }
}

fn value_as_u32(v: &Value) -> Option<u32> {
    match v {
        Value::Number(n) => n.as_u64().and_then(|x| u32::try_from(x).ok()),
        Value::String(s) => s.trim().parse::<u32>().ok(),
        _ => None,
    }
}

fn value_as_f64(v: &Value) -> Option<f64> {
    match v {
        Value::Number(n) => n.as_f64(),
        Value::String(s) => s.trim().parse::<f64>().ok(),
        _ => None,
    }
}

fn resolve_shot_selected_video_path(root: &Path, shot_id: &str) -> Option<String> {
    let project_path = root.join(PROJECT_V4_FILENAME);
    if !project_path.is_file() {
        return None;
    }
    let project = ProjectV4::load(&project_path).ok()?;
    let shot = project.shot(shot_id)?;
    let take_id = shot.selected_take_id.as_deref()?;
    project.take(take_id).map(|t| t.video.path.clone())
}

/// Unified `vcue remarks` CLI command handler (list / `--add` / `--reply` / `--set-session` / `--clear-session`).
pub(crate) fn cmd_remarks(root: &Path, args: &Value, opts: &DispatchOptions) -> CommandOutcome {
    let add_text = args.get("add").and_then(value_as_string);
    let reply_target = args.get("reply").and_then(value_as_string);
    let set_session = args.get("set_session").and_then(value_as_string);
    let clear_session = is_flag_true(args, "clear_session");
    let send_lico = is_flag_true(args, "send_lico");
    let since = args.get("since").and_then(value_as_string);
    let open_only = is_flag_true(args, "open_only");

    if set_session.is_some() && clear_session {
        return CommandOutcome::err(
            "remarks",
            2,
            opts.dry_run,
            "cannot combine --set-session and --clear-session in the same command",
        );
    }
    if add_text.is_some() && reply_target.is_some() {
        return CommandOutcome::err(
            "remarks",
            2,
            opts.dry_run,
            "cannot combine --add and --reply in the same command",
        );
    }

    if opts.dry_run {
        let mode = if set_session.is_some() {
            "set_session"
        } else if clear_session {
            "clear_session"
        } else if add_text.is_some() {
            "add"
        } else if reply_target.is_some() {
            "reply"
        } else {
            "list"
        };
        let data = json!({
            "status": "dry_run",
            "mode": mode,
            "root": root.display().to_string(),
            "since": since,
            "open_only": open_only,
            "send_lico": send_lico,
            "set_session": set_session,
            "clear_session": clear_session,
        });
        let human = format!(
            "remarks (dry-run): mode={mode} root={} since={:?} open_only={open_only}",
            root.display(),
            since
        );
        return CommandOutcome::ok("remarks", true, data, human);
    }

    if let Some(session_name) = set_session {
        return match set_remarks_lico_session(root, Some(&session_name)) {
            Ok(saved) => {
                let human = format!(
                    "remarks: lico_session set to {}",
                    saved.as_deref().unwrap_or("<none>")
                );
                CommandOutcome::ok(
                    "remarks",
                    false,
                    json!({ "status": "ok", "lico_session": saved }),
                    human,
                )
            }
            Err(e) => CommandOutcome::err("remarks", 1, false, e),
        };
    }

    if clear_session {
        return match set_remarks_lico_session(root, None) {
            Ok(_) => CommandOutcome::ok(
                "remarks",
                false,
                json!({ "status": "ok", "lico_session": Value::Null }),
                "remarks: lico_session cleared".to_string(),
            ),
            Err(e) => CommandOutcome::err("remarks", 1, false, e),
        };
    }

    if let Some(text) = add_text {
        let shot_id = args.get("shot").and_then(value_as_string);
        let video_path = args
            .get("video_path")
            .and_then(value_as_string)
            .or_else(|| {
                shot_id
                    .as_deref()
                    .and_then(|sid| resolve_shot_selected_video_path(root, sid))
            });
        let ctx = RemarkContext {
            tab: args
                .get("tab")
                .and_then(value_as_string)
                .unwrap_or_else(|| "general".to_string()),
            shot_id,
            local_frame: args.get("frame").and_then(value_as_u32),
            global_frame: args.get("global_frame").and_then(value_as_u32),
            range_start_frame: args
                .get("range_start")
                .or_else(|| args.get("range_start_frame"))
                .and_then(value_as_u32),
            range_end_frame: args
                .get("range_end")
                .or_else(|| args.get("range_end_frame"))
                .and_then(value_as_u32),
            range_start_global: args.get("range_start_global").and_then(value_as_u32),
            range_end_global: args.get("range_end_global").and_then(value_as_u32),
            chapter_time_sec: args.get("chapter_time_sec").and_then(value_as_f64),
            video_path,
            bgm_candidate_id: args.get("bgm_id").and_then(value_as_string),
            bgm_label: args.get("bgm_label").and_then(value_as_string),
            bgm_pos_sec: args.get("bgm_sec").and_then(value_as_f64),
        };
        return match add_remark(root, &text, ctx) {
            Ok(mut entry) => {
                let mut lico_error: Option<String> = None;
                let mut lico_replied = false;
                if send_lico {
                    let target_session = args
                        .get("session")
                        .and_then(value_as_string)
                        .or_else(|| get_remarks_lico_session(root).ok().flatten());
                    if let Some(session_name) = target_session {
                        match send_remark_to_lico_and_store_reply(root, &entry.id, &session_name, 180)
                        {
                            Ok(_) => lico_replied = true,
                            Err(e) => lico_error = Some(e),
                        }
                        if let Ok(store) = load_remarks(root) {
                            if let Some(fresh) = store.remarks.into_iter().find(|r| r.id == entry.id)
                            {
                                entry = fresh;
                            }
                        }
                    }
                }
                let mut human = format!(
                    "remarks: added {} (seq={}, tab={}): {}",
                    entry.id, entry.seq, entry.context.tab, entry.text
                );
                if lico_replied {
                    human.push_str(&format!(
                        " [lico: replied -> {}]",
                        entry.reply.as_deref().unwrap_or("")
                    ));
                } else if let Some(ref err) = lico_error {
                    human.push_str(&format!(" [lico: offline_saved ({err})]"));
                }
                CommandOutcome::ok(
                    "remarks",
                    false,
                    json!({
                        "status": "ok",
                        "remark": entry,
                        "lico_replied": lico_replied,
                        "lico_error": lico_error,
                    }),
                    human,
                )
            }
            Err(e) => CommandOutcome::err("remarks", 1, false, e),
        };
    }

    if let Some(target) = reply_target {
        let Some(reply_text) = args.get("text").and_then(value_as_string) else {
            return CommandOutcome::err(
                "remarks",
                2,
                false,
                "missing required flag --text \"<reply>\" with --reply",
            );
        };
        let status = match args.get("status").and_then(value_as_string) {
            Some(raw) => match RemarkStatus::parse_str(&raw) {
                Ok(s) => s,
                Err(e) => return CommandOutcome::err("remarks", 2, false, e),
            },
            None => RemarkStatus::Done,
        };
        return match reply_remark(root, &target, &reply_text, status) {
            Ok(entry) => {
                let human = format!(
                    "remarks: replied to {} (status={}): {}",
                    entry.id,
                    entry.status.as_str(),
                    entry.reply.as_deref().unwrap_or("")
                );
                CommandOutcome::ok(
                    "remarks",
                    false,
                    json!({ "status": "ok", "remark": entry }),
                    human,
                )
            }
            Err(e) => CommandOutcome::err("remarks", 1, false, e),
        };
    }

    let configured_session = get_remarks_lico_session(root).ok().flatten();
    match list_remarks(root, since.as_deref(), open_only) {
        Ok(remarks) => {
            let mut lines = vec![format!("remarks: {} item(s)", remarks.len())];
            for r in &remarks {
                let mut ctx_parts = vec![r.context.tab.clone()];
                if let Some(ref s) = r.context.shot_id {
                    if let Some(f) = r.context.local_frame {
                        ctx_parts.push(format!("{s} #{f}"));
                    } else {
                        ctx_parts.push(s.clone());
                    }
                }
                if let Some(ref bid) = r.context.bgm_candidate_id {
                    if let Some(sec) = r.context.bgm_pos_sec {
                        ctx_parts.push(format!("{bid} {sec:.1}s"));
                    } else {
                        ctx_parts.push(bid.clone());
                    }
                }
                let mut line = format!(
                    "  {} [{}] ({}) {}",
                    r.id,
                    r.status.as_str(),
                    ctx_parts.join(" | "),
                    r.text
                );
                if let Some(ref rep) = r.reply {
                    line.push_str(&format!(" -> Reply: {rep}"));
                }
                lines.push(line);
            }
            CommandOutcome::ok(
                "remarks",
                false,
                json!({
                    "status": "ok",
                    "count": remarks.len(),
                    "lico_session": configured_session,
                    "remarks": remarks,
                }),
                lines.join("\n"),
            )
        }
        Err(e) => CommandOutcome::err("remarks", 1, false, e),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn unix_timestamp_formats_known_rfc3339_dates() {
        assert_eq!(format_unix_secs_rfc3339(0), "1970-01-01T00:00:00Z");
        assert_eq!(format_unix_secs_rfc3339(1_700_000_000), "2023-11-14T22:13:20Z");
        assert_eq!(format_unix_secs_rfc3339(1_735_689_599), "2024-12-31T23:59:59Z");
    }
}
