//! REST API endpoints for V8/V10/V16 Director Remarks (`vcue_remarks.json`):
//! - `GET  /api/remarks` (optional `?since=<seq|id|ts>&open_only=1&version=all|current|prior`)
//! - `POST /api/remarks/lico-session`
//! - `POST /api/remarks/add` (supports `about`, stamps `take_id`/`video_path`/`audio_paths`)
//! - `POST /api/remarks/reply` (optional `about` reclassification)
//! - `POST /api/remarks/resolve` (V16 "Resolved" / "해결됨")
//! - `POST /api/remarks/carry-forward` (V16 "Still Here" / "아직 그대로")

use crate::http::{HttpRequest, HttpResponse};
use crate::state::{resolve_workspace_path, WebStudioState};
use serde_json::{json, Value};
use std::path::Path;
use std::sync::{Arc, Mutex};
use vcue_core::{
    add_remark_with_about, carry_forward_remark, get_remarks_lico_session, list_remarks,
    load_remarks, normalize_lico_session_name, poll_lico_waiting_replies,
    populate_remark_context_version, reply_remark_with_about, resolve_remark,
    set_remarks_lico_session, spawn_lico_remark_send, update_remark_lico_state,
    verify_lico_session, LicoSessionCheck,
};
use vcue_model::{
    count_remark_board_statuses_for_project, remark_version_state, ProjectV4, RemarkAbout,
    RemarkContext, RemarkStatus, PROJECT_V4_FILENAME,
};

pub fn try_route(
    method: &str,
    req: &HttpRequest,
    state: &Arc<Mutex<WebStudioState>>,
) -> Option<HttpResponse> {
    match (method, req.path.as_str()) {
        ("GET", "/api/remarks") => Some(handle_list_remarks(req, state)),
        ("POST", "/api/remarks/lico-session") => Some(handle_set_lico_session(req, state)),
        ("POST", "/api/remarks/add") => Some(handle_add_remark(req, state)),
        ("POST", "/api/remarks/reply") => Some(handle_reply_remark(req, state)),
        ("POST", "/api/remarks/resolve") => Some(handle_resolve_remark(req, state)),
        ("POST", "/api/remarks/carry-forward") => Some(handle_carry_forward_remark(req, state)),
        ("POST", "/api/remarks/retry") => Some(handle_retry_remark(req, state)),
        _ => None,
    }
}

fn lock_state(state: &Arc<Mutex<WebStudioState>>) -> std::sync::MutexGuard<'_, WebStudioState> {
    state.lock().unwrap_or_else(|e| e.into_inner())
}

fn parse_bool_query(v: Option<&str>) -> bool {
    v.map(|s| matches!(s.trim().to_ascii_lowercase().as_str(), "1" | "true" | "yes" | "on"))
        .unwrap_or(false)
}

fn opt_str(body: &Value, keys: &[&str]) -> Option<String> {
    for k in keys {
        if let Some(s) = body
            .get(*k)
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            return Some(s.to_string());
        }
        if let Some(n) = body.get(*k).and_then(Value::as_u64) {
            return Some(n.to_string());
        }
    }
    None
}

fn percent_encode_segment(seg: &str) -> String {
    let mut out = String::with_capacity(seg.len());
    for b in seg.bytes() {
        if b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.' | b'~') {
            out.push(b as char);
        } else {
            out.push_str(&format!("%{b:02X}"));
        }
    }
    out
}

fn safe_media_url_if_exists(ws: &Path, is_demo: bool, rel_path: &str) -> Option<String> {
    if is_demo {
        return None;
    }
    let clean = rel_path.trim().replace('\\', "/");
    if clean.is_empty() || clean.starts_with('/') || clean.contains("..") {
        return None;
    }
    let abs = resolve_workspace_path(ws, &clean);
    if !abs.is_file() {
        return None;
    }
    let encoded = clean
        .split('/')
        .filter(|s| !s.is_empty())
        .map(percent_encode_segment)
        .collect::<Vec<_>>()
        .join("/");
    Some(format!("/api/media/{encoded}"))
}

fn load_latest_project(state: &Arc<Mutex<WebStudioState>>) -> (std::path::PathBuf, bool, ProjectV4) {
    let (ws, is_demo, fallback) = {
        let st = lock_state(state);
        (st.workspace_dir.clone(), st.is_demo, st.project.clone())
    };
    let proj = if !is_demo {
        let p = ws.join(PROJECT_V4_FILENAME);
        if p.is_file() {
            ProjectV4::load(&p).unwrap_or(fallback)
        } else {
            fallback
        }
    } else {
        fallback
    };
    (ws, is_demo, proj)
}

fn handle_list_remarks(
    req: &HttpRequest,
    state: &Arc<Mutex<WebStudioState>>,
) -> HttpResponse {
    let (ws, is_demo, project) = load_latest_project(state);
    if !is_demo && parse_bool_query(req.query_param("poll_waiting")) {
        let _ = poll_lico_waiting_replies(&ws);
    }
    let since = req.query_param("since").map(str::trim).filter(|s| !s.is_empty());
    let open_only = parse_bool_query(req.query_param("open_only"));
    let version_filter = req
        .query_param("version")
        .map(|s| s.trim().to_ascii_lowercase())
        .unwrap_or_else(|| "all".to_string());

    let lico_session = get_remarks_lico_session(&ws).ok().flatten();
    match list_remarks(&ws, since, open_only) {
        Ok(remarks) => {
            let counts = count_remark_board_statuses_for_project(&project, &remarks);
            let mut open_count = 0usize;
            let mut replied_count = 0usize;
            let mut out_json = Vec::with_capacity(remarks.len());
            for r in &remarks {
                let vs = remark_version_state(&project, r);
                if vs.is_current() {
                    if r.status == RemarkStatus::Open {
                        open_count += 1;
                    }
                    if r.reply.is_some() {
                        replied_count += 1;
                    }
                }
                let keep = match version_filter.as_str() {
                    "current" => vs.is_current(),
                    "prior" => vs.is_prior(),
                    _ => true,
                };
                if !keep {
                    continue;
                }
                let mut val = serde_json::to_value(r).unwrap_or_else(|_| json!({}));
                if let Some(obj) = val.as_object_mut() {
                    obj.insert("version_state".to_string(), json!(vs.as_str()));
                    obj.insert("about".to_string(), json!(r.effective_about().as_str()));
                    let old_url = r
                        .context
                        .video_path
                        .as_deref()
                        .and_then(|vp| safe_media_url_if_exists(&ws, is_demo, vp));
                    if let Some(u) = old_url {
                        obj.insert("old_video_url".to_string(), json!(u));
                    }
                }
                out_json.push(val);
            }
            HttpResponse::ok_json(&json!({
                "ok": true,
                "count": out_json.len(),
                "current_count": counts.all,
                "prior_count": counts.prior,
                "unknown_version_count": counts.unknown,
                "open_count": open_count,
                "replied_count": replied_count,
                "lico_session": lico_session,
                "remarks": out_json,
            }))
        }
        Err(e) => HttpResponse::bad_request(e),
    }
}

fn handle_set_lico_session(
    req: &HttpRequest,
    state: &Arc<Mutex<WebStudioState>>,
) -> HttpResponse {
    let body = match req.json_body() {
        Ok(b) => b,
        Err(e) => return HttpResponse::bad_request(e),
    };
    let raw_session = body
        .get("session")
        .or_else(|| body.get("lico_session"))
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty());

    let norm_session = raw_session.and_then(normalize_lico_session_name);

    let (ws, is_demo) = {
        let st = lock_state(state);
        (st.workspace_dir.clone(), st.is_demo)
    };
    if is_demo {
        return HttpResponse::bad_request("cannot configure Lico session in demo mode");
    }

    let Some(session) = norm_session else {
        return match set_remarks_lico_session(&ws, None) {
            Ok(_) => HttpResponse::ok_json(&json!({
                "ok": true,
                "lico_session": Value::Null,
                "verification": "cleared",
            })),
            Err(e) => HttpResponse::bad_request(e),
        };
    };

    let check = verify_lico_session(&session);
    match &check {
        LicoSessionCheck::NotFound(reason) => {
            return HttpResponse::bad_request(format!(
                "Lico session '{session}' not found: {reason}"
            ));
        }
        LicoSessionCheck::Ambiguous {
            count, sessions, ..
        } => {
            let id_list = sessions
                .iter()
                .map(|(id, st)| match st.as_deref() {
                    Some(s) => format!("{}({s})", &id[..id.len().min(7)]),
                    None => id[..id.len().min(7)].to_string(),
                })
                .collect::<Vec<_>>()
                .join(", ");
            return HttpResponse::bad_request(format!(
                "Multiple Lico sessions named '{session}' ({count}: {id_list}); enter one of these IDs"
            ));
        }
        LicoSessionCheck::Found { .. } | LicoSessionCheck::Unverified(_) => {}
    }

    match set_remarks_lico_session(&ws, Some(&session)) {
        Ok(saved) => match check {
            LicoSessionCheck::Found { session_id, state } => HttpResponse::ok_json(&json!({
                "ok": true,
                "lico_session": saved,
                "session_id": session_id,
                "session_state": state,
                "verification": "found",
            })),
            LicoSessionCheck::Unverified(reason) => HttpResponse::ok_json(&json!({
                "ok": true,
                "lico_session": saved,
                "verification": "unverified",
                "verification_reason": reason,
            })),
            LicoSessionCheck::NotFound(_) | LicoSessionCheck::Ambiguous { .. } => unreachable!(),
        },
        Err(e) => HttpResponse::bad_request(e),
    }
}

fn handle_add_remark(
    req: &HttpRequest,
    state: &Arc<Mutex<WebStudioState>>,
) -> HttpResponse {
    let body = match req.json_body() {
        Ok(b) => b,
        Err(e) => return HttpResponse::bad_request(e),
    };
    let Some(text) = opt_str(&body, &["text", "remark"]) else {
        return HttpResponse::bad_request("missing required string field 'text'");
    };
    let about_opt = match opt_str(&body, &["about"]) {
        Some(raw) => match RemarkAbout::parse_str(&raw) {
            Ok(a) => Some(a),
            Err(e) => return HttpResponse::bad_request(e),
        },
        None => None,
    };

    let ctx_src = body.get("context").unwrap_or(&body);
    let mut context = RemarkContext {
        tab: opt_str(ctx_src, &["tab"])
            .or_else(|| opt_str(&body, &["tab"]))
            .unwrap_or_else(|| "general".to_string()),
        shot_id: opt_str(ctx_src, &["shot_id", "shot"])
            .or_else(|| opt_str(&body, &["shot_id", "shot"])),
        local_frame: ctx_src
            .get("local_frame")
            .or_else(|| ctx_src.get("frame"))
            .or_else(|| body.get("local_frame"))
            .or_else(|| body.get("frame"))
            .and_then(Value::as_u64)
            .and_then(|v| u32::try_from(v).ok()),
        global_frame: ctx_src
            .get("global_frame")
            .or_else(|| body.get("global_frame"))
            .and_then(Value::as_u64)
            .and_then(|v| u32::try_from(v).ok()),
        range_start_frame: ctx_src
            .get("range_start_frame")
            .or_else(|| body.get("range_start_frame"))
            .and_then(Value::as_u64)
            .and_then(|v| u32::try_from(v).ok()),
        range_end_frame: ctx_src
            .get("range_end_frame")
            .or_else(|| body.get("range_end_frame"))
            .and_then(Value::as_u64)
            .and_then(|v| u32::try_from(v).ok()),
        range_start_global: ctx_src
            .get("range_start_global")
            .or_else(|| body.get("range_start_global"))
            .and_then(Value::as_u64)
            .and_then(|v| u32::try_from(v).ok()),
        range_end_global: ctx_src
            .get("range_end_global")
            .or_else(|| body.get("range_end_global"))
            .and_then(Value::as_u64)
            .and_then(|v| u32::try_from(v).ok()),
        chapter_time_sec: ctx_src
            .get("chapter_time_sec")
            .or_else(|| body.get("chapter_time_sec"))
            .and_then(Value::as_f64),
        take_id: opt_str(ctx_src, &["take_id"]).or_else(|| opt_str(&body, &["take_id"])),
        video_path: opt_str(ctx_src, &["video_path"])
            .or_else(|| opt_str(&body, &["video_path"])),
        audio_paths: None,
        bgm_candidate_id: opt_str(ctx_src, &["bgm_candidate_id", "bgm_id"])
            .or_else(|| opt_str(&body, &["bgm_candidate_id", "bgm_id"])),
        bgm_label: opt_str(ctx_src, &["bgm_label"])
            .or_else(|| opt_str(&body, &["bgm_label"])),
        bgm_pos_sec: ctx_src
            .get("bgm_pos_sec")
            .or_else(|| ctx_src.get("bgm_sec"))
            .or_else(|| body.get("bgm_pos_sec"))
            .or_else(|| body.get("bgm_sec"))
            .and_then(Value::as_f64),
    };

    let (ws, is_demo, project) = load_latest_project(state);
    if is_demo {
        return HttpResponse::bad_request("cannot persist remarks in demo mode");
    }
    let eff_about = about_opt.unwrap_or(RemarkAbout::Video);
    populate_remark_context_version(&project, &mut context, eff_about);

    match add_remark_with_about(&ws, &text, context, about_opt, None) {
        Ok(mut remark) => {
            let mut lico_dispatched = false;
            if let Ok(Some(session)) = get_remarks_lico_session(&ws) {
                if let Ok(updated) =
                    update_remark_lico_state(&ws, &remark.id, Some(&session), "sending", None)
                {
                    remark = updated;
                }
                spawn_lico_remark_send(ws.clone(), remark.id.clone(), session);
                lico_dispatched = true;
            }
            HttpResponse::ok_json(&json!({
                "ok": true,
                "lico_dispatched": lico_dispatched,
                "remark": remark,
            }))
        }
        Err(e) => HttpResponse::bad_request(e),
    }
}

fn handle_reply_remark(
    req: &HttpRequest,
    state: &Arc<Mutex<WebStudioState>>,
) -> HttpResponse {
    let body = match req.json_body() {
        Ok(b) => b,
        Err(e) => return HttpResponse::bad_request(e),
    };
    let Some(id) = opt_str(&body, &["id", "remark_id", "seq"]) else {
        return HttpResponse::bad_request("missing required field 'id'");
    };
    let Some(reply_text) = opt_str(&body, &["reply", "text"]) else {
        return HttpResponse::bad_request("missing required string field 'reply' or 'text'");
    };
    let status = match opt_str(&body, &["status"]) {
        Some(raw) => match RemarkStatus::parse_str(&raw) {
            Ok(s) => s,
            Err(e) => return HttpResponse::bad_request(e),
        },
        None => RemarkStatus::Done,
    };
    let about_opt = match opt_str(&body, &["about"]) {
        Some(raw) => match RemarkAbout::parse_str(&raw) {
            Ok(a) => Some(a),
            Err(e) => return HttpResponse::bad_request(e),
        },
        None => None,
    };

    let (ws, is_demo) = {
        let st = lock_state(state);
        (st.workspace_dir.clone(), st.is_demo)
    };
    if is_demo {
        return HttpResponse::bad_request("cannot reply to remarks in demo mode");
    }

    match reply_remark_with_about(&ws, &id, &reply_text, status, about_opt) {
        Ok(remark) => HttpResponse::ok_json(&json!({
            "ok": true,
            "remark": remark,
        })),
        Err(e) => HttpResponse::bad_request(e),
    }
}

fn handle_resolve_remark(
    req: &HttpRequest,
    state: &Arc<Mutex<WebStudioState>>,
) -> HttpResponse {
    let body = match req.json_body() {
        Ok(b) => b,
        Err(e) => return HttpResponse::bad_request(e),
    };
    let Some(id) = opt_str(&body, &["id", "remark_id", "seq"]) else {
        return HttpResponse::bad_request("missing required field 'id'");
    };
    let (ws, is_demo) = {
        let st = lock_state(state);
        (st.workspace_dir.clone(), st.is_demo)
    };
    if is_demo {
        return HttpResponse::bad_request("cannot resolve remarks in demo mode");
    }
    match resolve_remark(&ws, &id) {
        Ok(remark) => HttpResponse::ok_json(&json!({ "ok": true, "remark": remark })),
        Err(e) => HttpResponse::bad_request(e),
    }
}

fn handle_carry_forward_remark(
    req: &HttpRequest,
    state: &Arc<Mutex<WebStudioState>>,
) -> HttpResponse {
    let body = match req.json_body() {
        Ok(b) => b,
        Err(e) => return HttpResponse::bad_request(e),
    };
    let Some(id) = opt_str(&body, &["id", "remark_id", "seq"]) else {
        return HttpResponse::bad_request("missing required field 'id'");
    };
    let (ws, is_demo) = {
        let st = lock_state(state);
        (st.workspace_dir.clone(), st.is_demo)
    };
    if is_demo {
        return HttpResponse::bad_request("cannot carry forward remarks in demo mode");
    }
    match carry_forward_remark(&ws, &id) {
        Ok(mut remark) => {
            let mut lico_dispatched = false;
            if let Ok(Some(session)) = get_remarks_lico_session(&ws) {
                if let Ok(updated) =
                    update_remark_lico_state(&ws, &remark.id, Some(&session), "sending", None)
                {
                    remark = updated;
                }
                spawn_lico_remark_send(ws.clone(), remark.id.clone(), session);
                lico_dispatched = true;
            }
            HttpResponse::ok_json(&json!({
                "ok": true,
                "lico_dispatched": lico_dispatched,
                "remark": remark,
            }))
        }
        Err(e) => HttpResponse::bad_request(e),
    }
}

fn handle_retry_remark(
    req: &HttpRequest,
    state: &Arc<Mutex<WebStudioState>>,
) -> HttpResponse {
    let body = match req.json_body() {
        Ok(b) => b,
        Err(e) => return HttpResponse::bad_request(e),
    };
    let Some(id) = opt_str(&body, &["id", "remark_id", "seq"]) else {
        return HttpResponse::bad_request("missing required field 'id'");
    };
    let (ws, is_demo) = {
        let st = lock_state(state);
        (st.workspace_dir.clone(), st.is_demo)
    };
    if is_demo {
        return HttpResponse::bad_request("cannot retry remarks in demo mode");
    }
    let store = match load_remarks(&ws) {
        Ok(s) => s,
        Err(e) => return HttpResponse::bad_request(e),
    };
    let Some(entry) = store.remarks.into_iter().find(|r| r.id.eq_ignore_ascii_case(&id)) else {
        return HttpResponse::bad_request(format!("remark '{id}' not found"));
    };
    if entry.lico_status.as_deref() == Some("sending") {
        return HttpResponse::ok_json(&json!({
            "ok": true,
            "lico_dispatched": false,
            "remark": entry,
        }));
    }
    let target_sess = get_remarks_lico_session(&ws)
        .ok()
        .flatten()
        .or_else(|| {
            entry
                .lico_session
                .as_deref()
                .and_then(normalize_lico_session_name)
        });
    let Some(session) = target_sess else {
        return HttpResponse::bad_request("configure a Lico session before retrying");
    };
    let updated = match update_remark_lico_state(&ws, &entry.id, Some(&session), "sending", None) {
        Ok(r) => r,
        Err(e) => return HttpResponse::bad_request(e),
    };
    spawn_lico_remark_send(ws.clone(), updated.id.clone(), session);
    HttpResponse::ok_json(&json!({
        "ok": true,
        "lico_dispatched": true,
        "remark": updated,
    }))
}
