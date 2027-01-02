//! REST API endpoints for canonical `ObjectAsset` records (`3. Objects` tab):
//! - `GET  /api/v0/objects`
//! - `POST /api/v0/objects` (`op`: `add` | `request` | `update` | `lock` | `link_shot` | `add_ref`)
//! - `POST /api/v0/objects/{request,update,lock,link-shot,add-ref}`

use crate::http::{HttpRequest, HttpResponse};
use crate::state::{resolve_workspace_path, WebStudioState};
use serde_json::{json, Value};
use std::sync::{Arc, Mutex};
use vcue_core::{
    add_object, add_object_in_project, add_object_ref_image, create_object_gen_request,
    default_object_profile, default_object_resolution, link_object_shot, toggle_object_lock,
    update_object_fields, AddObjectInput, ObjectGenRequestInput, ObjectRefInput,
    OBJECT_GEN_PROVIDERS,
};
use vcue_model::ObjectCategory;

pub fn try_route(
    method: &str,
    req: &HttpRequest,
    state: &Arc<Mutex<WebStudioState>>,
) -> Option<HttpResponse> {
    match (method, req.path.as_str()) {
        ("GET", "/api/v0/objects") => Some(handle_get_objects(req, state)),
        ("POST", "/api/v0/objects") => Some(handle_post_objects(req, state, None)),
        ("POST", "/api/v0/objects/request") => {
            Some(handle_post_objects(req, state, Some("request")))
        }
        ("POST", "/api/v0/objects/update") => {
            Some(handle_post_objects(req, state, Some("update")))
        }
        ("POST", "/api/v0/objects/lock") => Some(handle_post_objects(req, state, Some("lock"))),
        ("POST", "/api/v0/objects/link-shot") => {
            Some(handle_post_objects(req, state, Some("link_shot")))
        }
        ("POST", "/api/v0/objects/add-ref") => {
            Some(handle_post_objects(req, state, Some("add_ref")))
        }
        _ => None,
    }
}

fn lock_state(state: &Arc<Mutex<WebStudioState>>) -> std::sync::MutexGuard<'_, WebStudioState> {
    state.lock().unwrap_or_else(|e| e.into_inner())
}

fn opt_str<'a>(body: &'a Value, keys: &[&str]) -> Option<&'a str> {
    for key in keys {
        if let Some(s) = body.get(*key).and_then(Value::as_str) {
            return Some(s);
        }
    }
    None
}

fn req_nonempty_str<'a>(body: &'a Value, keys: &[&str]) -> Result<&'a str, String> {
    opt_str(body, keys)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| format!("missing required string field '{}'", keys[0]))
}

fn str_vec(body: &Value, key: &str) -> Vec<String> {
    body.get(key)
        .and_then(Value::as_array)
        .map(|arr| {
            arr.iter()
                .filter_map(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_string)
                .collect()
        })
        .unwrap_or_default()
}

fn parse_category(raw: Option<&str>) -> ObjectCategory {
    raw.map(ObjectCategory::from_str_lossy)
        .unwrap_or(ObjectCategory::Prop)
}

fn providers_json() -> Value {
    Value::Array(
        OBJECT_GEN_PROVIDERS
            .iter()
            .map(|p| {
                json!({
                    "id": p,
                    "default_profile": default_object_profile(p),
                    "default_resolution": default_object_resolution(p),
                })
            })
            .collect(),
    )
}

fn handle_get_objects(req: &HttpRequest, state: &Arc<Mutex<WebStudioState>>) -> HttpResponse {
    let mut st = lock_state(state);
    let _ = st.try_reload_if_project_changed_on_disk();
    if !st.project_loaded {
        return HttpResponse::ok_json(&json!({
            "ok": true,
            "count": 0,
            "objects": [],
            "providers": providers_json(),
        }));
    }
    let cat_filter = req
        .query_param("category")
        .map(str::trim)
        .filter(|s| !s.is_empty() && !s.eq_ignore_ascii_case("all"));
    let objects: Vec<&vcue_model::ObjectAsset> = st
        .project
        .objects
        .iter()
        .filter(|o| match cat_filter {
            Some(c) => o.category.as_str().eq_ignore_ascii_case(c),
            None => true,
        })
        .collect();
    HttpResponse::ok_json(&json!({
        "ok": true,
        "count": objects.len(),
        "total_count": st.project.objects.len(),
        "objects": objects,
        "providers": providers_json(),
    }))
}

fn handle_post_objects(
    req: &HttpRequest,
    state: &Arc<Mutex<WebStudioState>>,
    forced_op: Option<&str>,
) -> HttpResponse {
    let body = match req.json_body() {
        Ok(b) => b,
        Err(e) => return HttpResponse::bad_request(e),
    };
    let op = forced_op
        .or_else(|| opt_str(&body, &["op", "action"]))
        .map(|s| s.trim().to_ascii_lowercase().replace('-', "_"))
        .unwrap_or_else(|| {
            if body.get("object_id").is_some()
                && (body.get("provider").is_some() || body.get("request").is_some())
            {
                "request".to_string()
            } else {
                "add".to_string()
            }
        });

    match op.as_str() {
        "add" => handle_add_object(&body, state),
        "request" | "request_gen" => handle_request_gen(&body, state),
        "update" => handle_update_object(&body, state),
        "lock" | "toggle_lock" => handle_toggle_lock(&body, state),
        "link_shot" | "unlink_shot" => {
            handle_link_shot(&body, state, op == "unlink_shot")
        }
        "add_ref" | "import_ref" => handle_add_ref(&body, state),
        other => HttpResponse::bad_request(format!(
            "unsupported objects op '{other}' (expected add|request|update|lock|link_shot|add_ref)"
        )),
    }
}

fn handle_add_object(body: &Value, state: &Arc<Mutex<WebStudioState>>) -> HttpResponse {
    let name = match req_nonempty_str(body, &["name"]) {
        Ok(s) => s.to_string(),
        Err(e) => return HttpResponse::bad_request(e),
    };
    let input = AddObjectInput {
        id: opt_str(body, &["id", "object_id"])
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string),
        name,
        category: parse_category(opt_str(body, &["category"])),
        description: opt_str(body, &["description", "notes"])
            .unwrap_or("")
            .to_string(),
        prompt: opt_str(body, &["prompt"]).unwrap_or("").to_string(),
        state_variants: str_vec(body, "state_variants"),
        linked_set_id: opt_str(body, &["linked_set_id"])
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string),
        shot_ids: str_vec(body, "shot_ids"),
    };

    let mut st = lock_state(state);
    if !st.project_loaded {
        return HttpResponse::bad_request("no loaded project");
    }
    if st.is_demo {
        let prev = st.project.clone();
        let asset = match add_object_in_project(&mut st.project, &input) {
            Ok(a) => a,
            Err(e) => return HttpResponse::bad_request(e),
        };
        st.history
            .push_undo(format!("Add object: {} ({})", asset.name, asset.id), prev);
        let msg = format!("Added canonical object '{}' ({})", asset.name, asset.id);
        st.status_message = msg.clone();
        st.refresh_derived();
        return HttpResponse::ok_json(&json!({
            "ok": true,
            "message": msg,
            "object": asset,
            "undo_count": st.history.undo_stack.len(),
            "state": st.to_state_json(),
        }));
    }

    let ws = st.workspace_dir.clone();
    let (asset, undo_count) = match add_object(&ws, &input) {
        Ok(res) => res,
        Err(e) => return HttpResponse::bad_request(e),
    };
    if let Err(e) = st.reload_project_and_history_from_disk() {
        return HttpResponse::bad_request(e);
    }
    let msg = format!("Added canonical object '{}' ({})", asset.name, asset.id);
    st.status_message = msg.clone();
    HttpResponse::ok_json(&json!({
        "ok": true,
        "message": msg,
        "object": asset,
        "undo_count": undo_count,
        "state": st.to_state_json(),
    }))
}

fn handle_update_object(body: &Value, state: &Arc<Mutex<WebStudioState>>) -> HttpResponse {
    let object_id = match req_nonempty_str(body, &["object_id", "id"]) {
        Ok(s) => s.to_string(),
        Err(e) => return HttpResponse::bad_request(e),
    };
    let name = opt_str(body, &["name"]);
    let category = opt_str(body, &["category"]).map(ObjectCategory::from_str_lossy);
    let description = opt_str(body, &["description", "notes"]);
    let prompt = opt_str(body, &["prompt"]);
    let linked_set_id = if body.get("linked_set_id").is_some() {
        Some(
            opt_str(body, &["linked_set_id"])
                .map(str::trim)
                .filter(|s| !s.is_empty()),
        )
    } else {
        None
    };

    let mut st = lock_state(state);
    if !st.project_loaded {
        return HttpResponse::bad_request("no loaded project");
    }
    if st.is_demo {
        let prev = st.project.clone();
        let Some(obj) = st.project.object_mut(&object_id) else {
            return HttpResponse::bad_request(format!("unknown object '{object_id}'"));
        };
        if let Some(n) = name {
            let trimmed = n.trim();
            if trimmed.is_empty() {
                return HttpResponse::bad_request("object name must not be empty");
            }
            obj.name = trimmed.to_string();
        }
        if let Some(c) = category {
            obj.category = c;
        }
        if let Some(d) = description {
            obj.description = d.trim().to_string();
        }
        if let Some(p) = prompt {
            obj.prompt = p.trim().to_string();
        }
        if let Some(ls) = linked_set_id {
            obj.linked_set_id = ls.map(str::to_string);
        }
        if let Err(e) = obj.validate() {
            let msg = e.to_string();
            st.project = prev;
            return HttpResponse::bad_request(msg);
        }
        let updated = obj.clone();
        st.history.push_undo(format!("Edit object: {}", updated.id), prev);
        let msg = format!("Updated object '{}' ({})", updated.name, updated.id);
        st.status_message = msg.clone();
        st.refresh_derived();
        return HttpResponse::ok_json(&json!({
            "ok": true,
            "message": msg,
            "object": updated,
            "undo_count": st.history.undo_stack.len(),
            "state": st.to_state_json(),
        }));
    }

    let ws = st.workspace_dir.clone();
    let (updated, undo_count) = match update_object_fields(
        &ws,
        &object_id,
        name,
        category,
        description,
        prompt,
        linked_set_id,
    ) {
        Ok(res) => res,
        Err(e) => return HttpResponse::bad_request(e),
    };
    if let Err(e) = st.reload_project_and_history_from_disk() {
        return HttpResponse::bad_request(e);
    }
    let msg = format!("Updated object '{}' ({})", updated.name, updated.id);
    st.status_message = msg.clone();
    HttpResponse::ok_json(&json!({
        "ok": true,
        "message": msg,
        "object": updated,
        "undo_count": undo_count,
        "state": st.to_state_json(),
    }))
}

fn handle_toggle_lock(body: &Value, state: &Arc<Mutex<WebStudioState>>) -> HttpResponse {
    let object_id = match req_nonempty_str(body, &["object_id", "id"]) {
        Ok(s) => s.to_string(),
        Err(e) => return HttpResponse::bad_request(e),
    };
    let explicit_locked = body.get("locked").and_then(Value::as_bool);

    let mut st = lock_state(state);
    if !st.project_loaded {
        return HttpResponse::bad_request("no loaded project");
    }
    if st.is_demo {
        let prev = st.project.clone();
        let Some(obj) = st.project.object_mut(&object_id) else {
            return HttpResponse::bad_request(format!("unknown object '{object_id}'"));
        };
        let next = explicit_locked.unwrap_or(!obj.locked);
        obj.locked = next;
        let obj_name = obj.name.clone();
        st.history.push_undo(
            if next {
                format!("Lock object: {object_id}")
            } else {
                format!("Unlock object: {object_id}")
            },
            prev,
        );
        let msg = if next {
            format!("Locked object '{obj_name}'")
        } else {
            format!("Unlocked object '{obj_name}'")
        };
        st.status_message = msg.clone();
        st.refresh_derived();
        return HttpResponse::ok_json(&json!({
            "ok": true,
            "message": msg,
            "object_id": object_id,
            "locked": next,
            "undo_count": st.history.undo_stack.len(),
            "state": st.to_state_json(),
        }));
    }

    let ws = st.workspace_dir.clone();
    let (next, undo_count) = match toggle_object_lock(&ws, &object_id, explicit_locked) {
        Ok(res) => res,
        Err(e) => return HttpResponse::bad_request(e),
    };
    if let Err(e) = st.reload_project_and_history_from_disk() {
        return HttpResponse::bad_request(e);
    }
    let msg = if next {
        format!("Locked object '{object_id}'")
    } else {
        format!("Unlocked object '{object_id}'")
    };
    st.status_message = msg.clone();
    HttpResponse::ok_json(&json!({
        "ok": true,
        "message": msg,
        "object_id": object_id,
        "locked": next,
        "undo_count": undo_count,
        "state": st.to_state_json(),
    }))
}

fn handle_link_shot(
    body: &Value,
    state: &Arc<Mutex<WebStudioState>>,
    default_unlink: bool,
) -> HttpResponse {
    let object_id = match req_nonempty_str(body, &["object_id", "id"]) {
        Ok(s) => s.to_string(),
        Err(e) => return HttpResponse::bad_request(e),
    };
    let shot_id = match req_nonempty_str(body, &["shot_id"]) {
        Ok(s) => s.to_string(),
        Err(e) => return HttpResponse::bad_request(e),
    };
    let unlink = body
        .get("unlink")
        .and_then(Value::as_bool)
        .unwrap_or(default_unlink);

    let mut st = lock_state(state);
    if !st.project_loaded {
        return HttpResponse::bad_request("no loaded project");
    }
    if st.is_demo {
        if !unlink && st.project.shot(&shot_id).is_none() {
            return HttpResponse::bad_request(format!("unknown shot '{shot_id}'"));
        }
        let prev = st.project.clone();
        let Some(obj) = st.project.object_mut(&object_id) else {
            return HttpResponse::bad_request(format!("unknown object '{object_id}'"));
        };
        let linked = if unlink {
            obj.shot_ids.retain(|s| s != &shot_id);
            false
        } else {
            if !obj.shot_ids.iter().any(|s| s == &shot_id) {
                obj.shot_ids.push(shot_id.clone());
            }
            true
        };
        let shot_ids = obj.shot_ids.clone();
        st.history.push_undo(
            if linked {
                format!("Link object {object_id} -> {shot_id}")
            } else {
                format!("Unlink object {object_id} <- {shot_id}")
            },
            prev,
        );
        let msg = if linked {
            format!("Linked '{object_id}' to '{shot_id}'")
        } else {
            format!("Unlinked '{object_id}' from '{shot_id}'")
        };
        st.status_message = msg.clone();
        st.refresh_derived();
        return HttpResponse::ok_json(&json!({
            "ok": true,
            "message": msg,
            "object_id": object_id,
            "shot_id": shot_id,
            "linked": linked,
            "shot_ids": shot_ids,
            "undo_count": st.history.undo_stack.len(),
            "state": st.to_state_json(),
        }));
    }

    let ws = st.workspace_dir.clone();
    let (linked, shot_ids, undo_count) = match link_object_shot(&ws, &object_id, &shot_id, unlink) {
        Ok(res) => res,
        Err(e) => return HttpResponse::bad_request(e),
    };
    if let Err(e) = st.reload_project_and_history_from_disk() {
        return HttpResponse::bad_request(e);
    }
    let msg = if linked {
        format!("Linked '{object_id}' to '{shot_id}'")
    } else {
        format!("Unlinked '{object_id}' from '{shot_id}'")
    };
    st.status_message = msg.clone();
    HttpResponse::ok_json(&json!({
        "ok": true,
        "message": msg,
        "object_id": object_id,
        "shot_id": shot_id,
        "linked": linked,
        "shot_ids": shot_ids,
        "undo_count": undo_count,
        "state": st.to_state_json(),
    }))
}

fn handle_add_ref(body: &Value, state: &Arc<Mutex<WebStudioState>>) -> HttpResponse {
    let object_id = match req_nonempty_str(body, &["object_id", "id"]) {
        Ok(s) => s.to_string(),
        Err(e) => return HttpResponse::bad_request(e),
    };
    let src_path = match req_nonempty_str(body, &["src_path", "image", "path"]) {
        Ok(s) => s.to_string(),
        Err(e) => return HttpResponse::bad_request(e),
    };
    let label = opt_str(body, &["label"])
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or("Master Ref")
        .to_string();
    let ref_id = opt_str(body, &["ref_id"])
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string);
    let notes = opt_str(body, &["notes"]).unwrap_or("").to_string();
    let replace = body
        .get("replace")
        .and_then(Value::as_bool)
        .unwrap_or(false);

    let mut st = lock_state(state);
    if !st.project_loaded {
        return HttpResponse::bad_request("no loaded project");
    }
    if st.is_demo {
        return HttpResponse::bad_request("cannot import object reference files in demo mode");
    }

    st.record_media_file_dir(&src_path);
    let ws = st.workspace_dir.clone();
    let img_abs = resolve_workspace_path(&ws, &src_path);
    let input = ObjectRefInput {
        object_id: object_id.clone(),
        id: ref_id,
        label,
        image: img_abs,
        notes,
        replace,
    };
    let (entry, undo_count) = match add_object_ref_image(&ws, &input) {
        Ok(res) => res,
        Err(e) => return HttpResponse::bad_request(e),
    };
    if let Err(e) = st.reload_project_and_history_from_disk() {
        return HttpResponse::bad_request(e);
    }
    let msg = format!("Imported reference '{}' for object '{object_id}'", entry.label);
    st.status_message = msg.clone();
    HttpResponse::ok_json(&json!({
        "ok": true,
        "message": msg,
        "reference": entry,
        "undo_count": undo_count,
        "state": st.to_state_json(),
    }))
}

fn handle_request_gen(body: &Value, state: &Arc<Mutex<WebStudioState>>) -> HttpResponse {
    let object_id = match req_nonempty_str(body, &["object_id", "id"]) {
        Ok(s) => s.to_string(),
        Err(e) => return HttpResponse::bad_request(e),
    };
    let input = ObjectGenRequestInput {
        object_id: object_id.clone(),
        provider: opt_str(body, &["provider"])
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string),
        profile: opt_str(body, &["profile"])
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string),
        prompt: opt_str(body, &["prompt"])
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string),
        resolution: opt_str(body, &["resolution"])
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string),
        lico_session: opt_str(body, &["lico_session"])
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string),
        notes: opt_str(body, &["notes"]).unwrap_or("").to_string(),
    };

    let mut st = lock_state(state);
    if !st.project_loaded {
        return HttpResponse::bad_request("no loaded project");
    }
    if st.is_demo {
        return HttpResponse::bad_request("cannot emit object generation request jobs in demo mode");
    }

    let ws = st.workspace_dir.clone();
    let (gen_req, job_abs, undo_count) = match create_object_gen_request(&ws, &input) {
        Ok(res) => res,
        Err(e) => return HttpResponse::bad_request(e),
    };
    if let Err(e) = st.reload_project_and_history_from_disk() {
        return HttpResponse::bad_request(e);
    }
    let job_rel = gen_req
        .job_path
        .clone()
        .unwrap_or_else(|| job_abs.display().to_string());
    let msg = format!(
        "Saved generation request '{}' for object '{object_id}' ({job_rel})",
        gen_req.id
    );
    st.status_message = msg.clone();
    HttpResponse::ok_json(&json!({
        "ok": true,
        "message": msg,
        "request": gen_req,
        "job_path": job_rel,
        "undo_count": undo_count,
        "state": st.to_state_json(),
    }))
}
