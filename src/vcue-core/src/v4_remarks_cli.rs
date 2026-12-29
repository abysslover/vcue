//! CLI handler for `vcue remarks` (V8/V10/V16: list with version scoping, `--add`, `--reply`,
//! `--resolve`, `--carry-forward`, `--set-session`, `--clear-session`).

use crate::cmd_helpers::is_flag_true;
use crate::commands::{CommandOutcome, DispatchOptions};
use crate::v4_lico_bridge::{
    send_remark_to_lico_and_store_reply, verify_lico_session, LicoSessionCheck,
};
use crate::v4_remarks_ops::{
    add_remark_with_about, carry_forward_remark, get_remarks_lico_session, list_remarks,
    load_remarks, normalize_lico_session_name, reply_remark_with_about, resolve_remark,
    set_remarks_lico_session,
};
use serde_json::{json, Value};
use std::path::Path;
use vcue_model::{
    count_remark_board_statuses_for_project, remark_version_state, ProjectV4, RemarkAbout,
    RemarkContext, RemarkEntry, RemarkStatus, RemarkVersionState, PROJECT_V4_FILENAME,
};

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

/// Unified `vcue remarks` CLI command handler (list / `--add` / `--reply` / `--resolve` /
/// `--carry-forward` / `--set-session` / `--clear-session`).
pub(crate) fn cmd_remarks(root: &Path, args: &Value, opts: &DispatchOptions) -> CommandOutcome {
    let add_text = args.get("add").and_then(value_as_string);
    let reply_target = args.get("reply").and_then(value_as_string);
    let resolve_target = args.get("resolve").and_then(value_as_string);
    let carry_target = args.get("carry_forward").and_then(value_as_string);
    let set_session = args.get("set_session").and_then(value_as_string);
    let clear_session = is_flag_true(args, "clear_session");
    let send_lico = is_flag_true(args, "send_lico");
    let since = args.get("since").and_then(value_as_string);
    let open_only = is_flag_true(args, "open_only");
    let show_all = is_flag_true(args, "all");
    let show_prior = is_flag_true(args, "prior");
    let about_opt = match args.get("about").and_then(value_as_string) {
        Some(raw) => match RemarkAbout::parse_str(&raw) {
            Ok(a) => Some(a),
            Err(e) => return CommandOutcome::err("remarks", 2, opts.dry_run, e),
        },
        None => None,
    };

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
        } else if resolve_target.is_some() {
            "resolve"
        } else if carry_target.is_some() {
            "carry_forward"
        } else {
            "list"
        };
        let data = json!({
            "status": "dry_run",
            "mode": mode,
            "root": root.display().to_string(),
            "since": since,
            "open_only": open_only,
            "all": show_all,
            "prior": show_prior,
            "about": about_opt.map(RemarkAbout::as_str),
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

    if let Some(target) = resolve_target {
        return match resolve_remark(root, &target) {
            Ok(entry) => CommandOutcome::ok(
                "remarks",
                false,
                json!({ "status": "ok", "remark": entry }),
                format!("remarks: resolved {} (status=done)", entry.id),
            ),
            Err(e) => CommandOutcome::err("remarks", 1, false, e),
        };
    }

    if let Some(target) = carry_target {
        return match carry_forward_remark(root, &target) {
            Ok(entry) => CommandOutcome::ok(
                "remarks",
                false,
                json!({ "status": "ok", "remark": entry }),
                format!(
                    "remarks: carried forward {} -> {} (current version)",
                    entry.parent_remark_id.as_deref().unwrap_or(&target),
                    entry.id
                ),
            ),
            Err(e) => CommandOutcome::err("remarks", 1, false, e),
        };
    }

    if let Some(session_name) = set_session {
        let Some(norm) = normalize_lico_session_name(&session_name) else {
            return match set_remarks_lico_session(root, None) {
                Ok(_) => CommandOutcome::ok(
                    "remarks",
                    false,
                    json!({ "status": "ok", "lico_session": Value::Null, "verification": "cleared" }),
                    "remarks: lico_session cleared".to_string(),
                ),
                Err(e) => CommandOutcome::err("remarks", 1, false, e),
            };
        };
        let check = verify_lico_session(&norm);
        match &check {
            LicoSessionCheck::NotFound(reason) => {
                return CommandOutcome::err(
                    "remarks",
                    1,
                    false,
                    format!("Lico session '{norm}' not found: {reason}"),
                );
            }
            LicoSessionCheck::Ambiguous { count, sessions, .. } => {
                let id_list = sessions
                    .iter()
                    .map(|(id, st)| match st.as_deref() {
                        Some(s) => format!("{}({s})", &id[..id.len().min(7)]),
                        None => id[..id.len().min(7)].to_string(),
                    })
                    .collect::<Vec<_>>()
                    .join(", ");
                return CommandOutcome::err(
                    "remarks",
                    1,
                    false,
                    format!("Multiple Lico sessions named '{norm}' ({count}: {id_list}); enter one of these IDs"),
                );
            }
            LicoSessionCheck::Found { .. } | LicoSessionCheck::Unverified(_) => {}
        }
        return match set_remarks_lico_session(root, Some(&norm)) {
            Ok(saved) => match check {
                LicoSessionCheck::Found { session_id, state } => {
                    let human = if LicoSessionCheck::is_disconnected_state(state.as_deref()) {
                        format!(
                            "remarks: lico_session set to {} (state: {})",
                            saved.as_deref().unwrap_or("<none>"),
                            state.as_deref().unwrap_or("disconnected")
                        )
                    } else {
                        format!(
                            "remarks: lico_session set to {}",
                            saved.as_deref().unwrap_or("<none>")
                        )
                    };
                    CommandOutcome::ok(
                        "remarks",
                        false,
                        json!({
                            "status": "ok",
                            "lico_session": saved,
                            "session_id": session_id,
                            "session_state": state,
                            "verification": "found",
                        }),
                        human,
                    )
                }
                LicoSessionCheck::Unverified(reason) => CommandOutcome::ok(
                    "remarks",
                    false,
                    json!({
                        "status": "ok",
                        "lico_session": saved,
                        "verification": "unverified",
                        "verification_reason": reason,
                    }),
                    format!(
                        "remarks: lico_session set to {} (unverified: {reason})",
                        saved.as_deref().unwrap_or("<none>")
                    ),
                ),
                LicoSessionCheck::NotFound(_) | LicoSessionCheck::Ambiguous { .. } => unreachable!(),
            },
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
            take_id: args.get("take_id").and_then(value_as_string),
            video_path,
            audio_paths: None,
            bgm_candidate_id: args.get("bgm_id").and_then(value_as_string),
            bgm_label: args.get("bgm_label").and_then(value_as_string),
            bgm_pos_sec: args.get("bgm_sec").and_then(value_as_f64),
            referenced_takes: None,
        };
        return match add_remark_with_about(root, &text, ctx, about_opt, None) {
            Ok(mut entry) => {
                let mut lico_error: Option<String> = None;
                let mut lico_replied = false;
                if send_lico {
                    let target_session = args
                        .get("session")
                        .and_then(value_as_string)
                        .or_else(|| get_remarks_lico_session(root).ok().flatten());
                    if let Some(session_name) = target_session {
                        match send_remark_to_lico_and_store_reply(root, &entry.id, &session_name, 600)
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
        return match reply_remark_with_about(root, &target, &reply_text, status, about_opt) {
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
    let project_opt = ProjectV4::load(root.join(PROJECT_V4_FILENAME)).ok();
    match list_remarks(root, since.as_deref(), open_only) {
        Ok(all_remarks) => {
            let (cur_cnt, prior_cnt, unk_cnt) = match project_opt.as_ref() {
                Some(p) => {
                    let c = count_remark_board_statuses_for_project(p, &all_remarks);
                    (c.all, c.prior, c.unknown)
                }
                None => (all_remarks.len(), 0, 0),
            };
            let filtered: Vec<(RemarkEntry, RemarkVersionState)> = all_remarks
                .into_iter()
                .map(|r| {
                    let vs = project_opt
                        .as_ref()
                        .map(|p| remark_version_state(p, &r))
                        .unwrap_or(RemarkVersionState::Current);
                    (r, vs)
                })
                .filter(|(_, vs)| {
                    if show_all {
                        true
                    } else if show_prior {
                        vs.is_prior()
                    } else {
                        vs.is_current()
                    }
                })
                .collect();
            let mut lines = vec![format!(
                "remarks: {} item(s) (current={cur_cnt}, prior={prior_cnt})",
                filtered.len()
            )];
            let mut remarks_json = Vec::with_capacity(filtered.len());
            for (r, vs) in &filtered {
                let mut ctx_parts = vec![
                    r.effective_about().as_str().to_string(),
                    r.context.tab.clone(),
                ];
                if let Some(ref s) = r.context.shot_id {
                    if let Some(f) = r.context.local_frame {
                        ctx_parts.push(format!("{s} #{f}"));
                    } else {
                        ctx_parts.push(s.clone());
                    }
                }
                let mut line = format!(
                    "  {} [{}|{}] ({}) {}",
                    r.id,
                    r.status.as_str(),
                    vs.as_str(),
                    ctx_parts.join(" | "),
                    r.text
                );
                if let Some(ref rep) = r.reply {
                    line.push_str(&format!(" -> Reply: {rep}"));
                }
                lines.push(line);
                let mut val = serde_json::to_value(r).unwrap_or_else(|_| json!({}));
                if let Some(obj) = val.as_object_mut() {
                    obj.insert("version_state".to_string(), json!(vs.as_str()));
                    obj.insert("about".to_string(), json!(r.effective_about().as_str()));
                }
                remarks_json.push(val);
            }
            CommandOutcome::ok(
                "remarks",
                false,
                json!({
                    "status": "ok",
                    "count": filtered.len(),
                    "current_count": cur_cnt,
                    "prior_count": prior_cnt,
                    "unknown_version_count": unk_cnt,
                    "lico_session": configured_session,
                    "remarks": remarks_json,
                }),
                lines.join("\n"),
            )
        }
        Err(e) => CommandOutcome::err("remarks", 1, false, e),
    }
}
