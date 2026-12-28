//! REST API endpoints for V8/V10 Director Remarks (`vcue_remarks.json`):
//! - `GET  /api/remarks` (optional `?since=<seq|id|ts>&open_only=1`, includes `lico_session`)
//! - `POST /api/remarks/lico-session`
//! - `POST /api/remarks/add` (auto-fills `video_path` & dispatches background Lico send)
//! - `POST /api/remarks/reply`

use crate::http::{HttpRequest, HttpResponse};
use crate::state::WebStudioState;
use serde_json::{json, Value};
use std::sync::{Arc, Mutex};
use vcue_core::{
    add_remark, get_remarks_lico_session, list_remarks, reply_remark, set_remarks_lico_session,
    spawn_lico_remark_send, update_remark_lico_state,
};
use vcue_model::{RemarkContext, RemarkStatus};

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

fn handle_list_remarks(
    req: &HttpRequest,
    state: &Arc<Mutex<WebStudioState>>,
) -> HttpResponse {
    let ws = {
        let st = lock_state(state);
        st.workspace_dir.clone()
    };
    let since = req.query_param("since").map(str::trim).filter(|s| !s.is_empty());
    let open_only = parse_bool_query(req.query_param("open_only"));

    let lico_session = get_remarks_lico_session(&ws).ok().flatten();
    match list_remarks(&ws, since, open_only) {
        Ok(remarks) => {
            let open_count = remarks
                .iter()
                .filter(|r| r.status == RemarkStatus::Open)
                .count();
            let replied_count = remarks.iter().filter(|r| r.reply.is_some()).count();
            HttpResponse::ok_json(&json!({
                "ok": true,
                "count": remarks.len(),
                "open_count": open_count,
                "replied_count": replied_count,
                "lico_session": lico_session,
                "remarks": remarks,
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

    let (ws, is_demo) = {
        let st = lock_state(state);
        (st.workspace_dir.clone(), st.is_demo)
    };
    if is_demo {
        return HttpResponse::bad_request("cannot configure Lico session in demo mode");
    }

    match set_remarks_lico_session(&ws, raw_session) {
        Ok(saved) => HttpResponse::ok_json(&json!({
            "ok": true,
            "lico_session": saved,
        })),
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
        video_path: opt_str(ctx_src, &["video_path"])
            .or_else(|| opt_str(&body, &["video_path"])),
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

    let (ws, is_demo, selected_video_path) = {
        let st = lock_state(state);
        let auto_vid = if context.video_path.is_none() {
            context.shot_id.as_deref().and_then(|sid| {
                let shot = st.project.shot(sid)?;
                let take_id = shot.selected_take_id.as_deref()?;
                st.project.take(take_id).map(|t| t.video.path.clone())
            })
        } else {
            None
        };
        (st.workspace_dir.clone(), st.is_demo, auto_vid)
    };
    if is_demo {
        return HttpResponse::bad_request("cannot persist remarks in demo mode");
    }
    if context.video_path.is_none() {
        context.video_path = selected_video_path;
    }

    match add_remark(&ws, &text, context) {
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

    let (ws, is_demo) = {
        let st = lock_state(state);
        (st.workspace_dir.clone(), st.is_demo)
    };
    if is_demo {
        return HttpResponse::bad_request("cannot reply to remarks in demo mode");
    }

    match reply_remark(&ws, &id, &reply_text, status) {
        Ok(remark) => HttpResponse::ok_json(&json!({
            "ok": true,
            "remark": remark,
        })),
        Err(e) => HttpResponse::bad_request(e),
    }
}
