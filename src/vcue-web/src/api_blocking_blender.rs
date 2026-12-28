//! Headless/GUI Blender 4.x/5.x pass rendering and reimport handlers (`/api/blocking/blender/*`).

use crate::api_blocking::reload_workspace_for_merge;
use crate::api_edit::{lock_state, resolve_shot_from_body};
use crate::http::{HttpRequest, HttpResponse};
use crate::state::{resolve_workspace_path, WebStudioState};
use serde_json::json;
use std::sync::{Arc, Mutex};
use vcue_block::launch_blender_gui;
use vcue_core::{
    discover_blender, merge_blender_reimport_result, merge_blender_render_result,
    prepare_blender_reimport_plan, prepare_blender_render_plan, require_blender_bin,
    run_blender_reimport_detached, run_blender_render_detached,
};

pub(crate) fn handle_blender_render(
    req: &HttpRequest,
    state: &Arc<Mutex<WebStudioState>>,
) -> HttpResponse {
    let body = match req.json_body() {
        Ok(b) => b,
        Err(e) => return HttpResponse::bad_request(e),
    };

    let (ws, cfg_bin, plan) = {
        let mut st = lock_state(state);
        if !st.project_loaded {
            return HttpResponse::bad_request("no loaded project");
        }
        if st.is_demo {
            return HttpResponse::bad_request("cannot run Blender headless render in demo mode");
        }
        let (shot_idx, _) = match resolve_shot_from_body(&st, &body) {
            Ok(v) => v,
            Err(e) => return HttpResponse::bad_request(e),
        };
        let ws = st.workspace_dir.clone();
        let cfg_bin = st.prefs.blender_bin.clone();
        let WebStudioState {
            ref project,
            ref mut history,
            ..
        } = *st;
        match prepare_blender_render_plan(&ws, project, history, shot_idx) {
            Ok(p) => (ws, cfg_bin, p),
            Err(e) => return HttpResponse::bad_request(e),
        }
    };

    let detached = match run_blender_render_detached(&ws, &plan, cfg_bin.as_deref()) {
        Ok(r) => r,
        Err(e) => return HttpResponse::bad_request(e),
    };
    let blender_info = discover_blender(cfg_bin.as_deref(), Some(&ws));

    let mut st = lock_state(state);
    if let Err(e) = reload_workspace_for_merge(&mut st, &ws, plan.min_asset_seq) {
        return HttpResponse::bad_request(e);
    }
    {
        let WebStudioState {
            ref mut project,
            ref mut history,
            ..
        } = *st;
        if let Err(e) = merge_blender_render_result(project, history, &detached) {
            return HttpResponse::bad_request(e);
        }
    }
    if let Err(e) = st.persist_workspace() {
        return HttpResponse::bad_request(e);
    }
    st.blender_info = blender_info;
    st.refresh_derived();
    let msg = format!(
        "Rendered Blender v{} viewport/depth/pose passes",
        detached.artifacts.blender_version
    );
    st.status_message = msg.clone();
    HttpResponse::ok_json(&json!({
        "ok": true,
        "message": msg,
        "artifacts": detached.artifacts,
        "state": st.to_state_json(),
    }))
}

pub(crate) fn handle_blender_open(
    req: &HttpRequest,
    state: &Arc<Mutex<WebStudioState>>,
) -> HttpResponse {
    let body = match req.json_body() {
        Ok(b) => b,
        Err(e) => return HttpResponse::bad_request(e),
    };

    let (ws, cfg_bin, existing_blend, build_plan) = {
        let mut st = lock_state(state);
        if !st.project_loaded {
            return HttpResponse::bad_request("no loaded project");
        }
        if st.is_demo {
            return HttpResponse::bad_request("cannot launch Blender GUI in demo mode");
        }
        let ws = st.workspace_dir.clone();
        let cfg_bin = st.prefs.blender_bin.clone();
        let (shot_idx, shot_id) = match resolve_shot_from_body(&st, &body) {
            Ok(v) => v,
            Err(e) => return HttpResponse::bad_request(e),
        };
        let existing = st
            .project
            .shot(&shot_id)
            .and_then(|s| s.blocking.as_ref())
            .and_then(|b| b.passes.blend_file.as_ref())
            .map(|f| f.path.clone())
            .filter(|rel| resolve_workspace_path(&ws, rel).is_file());
        let plan = if existing.is_none() {
            let WebStudioState {
                ref project,
                ref mut history,
                ..
            } = *st;
            match prepare_blender_render_plan(&ws, project, history, shot_idx) {
                Ok(p) => Some(p),
                Err(e) => return HttpResponse::bad_request(e),
            }
        } else {
            None
        };
        (ws, cfg_bin, existing, plan)
    };

    let blender = match require_blender_bin(cfg_bin.as_deref(), &ws) {
        Ok(b) => b,
        Err(e) => return HttpResponse::bad_request(e),
    };
    let (built_res, min_seq, blend_rel) = if let Some(rel) = existing_blend {
        (None, 0u64, rel)
    } else if let Some(plan) = build_plan {
        let res = match run_blender_render_detached(&ws, &plan, cfg_bin.as_deref()) {
            Ok(r) => r,
            Err(e) => return HttpResponse::bad_request(e),
        };
        let rel = res.blend_ref.path.clone();
        (Some(res), plan.min_asset_seq, rel)
    } else {
        return HttpResponse::bad_request("failed to prepare .blend build plan");
    };

    let blend_abs = resolve_workspace_path(&ws, &blend_rel);
    let pid = match launch_blender_gui(&blender, &blend_abs) {
        Ok(p) => p,
        Err(e) => return HttpResponse::bad_request(e),
    };

    let mut st = lock_state(state);
    if let Some(res) = built_res {
        if let Err(e) = reload_workspace_for_merge(&mut st, &ws, min_seq) {
            return HttpResponse::bad_request(e);
        }
        {
            let WebStudioState {
                ref mut project,
                ref mut history,
                ..
            } = *st;
            if let Err(e) = merge_blender_render_result(project, history, &res) {
                return HttpResponse::bad_request(e);
            }
        }
        if let Err(e) = st.persist_workspace() {
            return HttpResponse::bad_request(e);
        }
        st.refresh_derived();
    }
    let msg = format!("Launched Blender GUI (PID {pid}) on {blend_rel}");
    st.status_message = msg.clone();
    HttpResponse::ok_json(&json!({
        "ok": true,
        "message": msg,
        "pid": pid,
        "blend_file": blend_rel,
        "state": st.to_state_json(),
    }))
}

pub(crate) fn handle_blender_reimport(
    req: &HttpRequest,
    state: &Arc<Mutex<WebStudioState>>,
) -> HttpResponse {
    let body = match req.json_body() {
        Ok(b) => b,
        Err(e) => return HttpResponse::bad_request(e),
    };

    let (ws, cfg_bin, plan) = {
        let mut st = lock_state(state);
        if !st.project_loaded {
            return HttpResponse::bad_request("no loaded project");
        }
        if st.is_demo {
            return HttpResponse::bad_request("cannot reimport Blender passes in demo mode");
        }
        let (shot_idx, _) = match resolve_shot_from_body(&st, &body) {
            Ok(v) => v,
            Err(e) => return HttpResponse::bad_request(e),
        };
        let ws = st.workspace_dir.clone();
        let cfg_bin = st.prefs.blender_bin.clone();
        let WebStudioState {
            ref project,
            ref mut history,
            ..
        } = *st;
        match prepare_blender_reimport_plan(&ws, project, history, shot_idx) {
            Ok(p) => (ws, cfg_bin, p),
            Err(e) => return HttpResponse::bad_request(e),
        }
    };

    let detached = match run_blender_reimport_detached(&ws, &plan, cfg_bin.as_deref()) {
        Ok(r) => r,
        Err(e) => return HttpResponse::bad_request(e),
    };

    let mut st = lock_state(state);
    if let Err(e) = reload_workspace_for_merge(&mut st, &ws, plan.min_asset_seq) {
        return HttpResponse::bad_request(e);
    }
    {
        let WebStudioState {
            ref mut project,
            ref mut history,
            ..
        } = *st;
        if let Err(e) = merge_blender_reimport_result(project, history, &detached) {
            return HttpResponse::bad_request(e);
        }
    }
    if let Err(e) = st.persist_workspace() {
        return HttpResponse::bad_request(e);
    }
    st.refresh_derived();
    let msg = format!(
        "Reimported Blender v{} passes from existing .blend",
        detached.artifacts.blender_version
    );
    st.status_message = msg.clone();
    HttpResponse::ok_json(&json!({
        "ok": true,
        "message": msg,
        "artifacts": detached.artifacts,
        "state": st.to_state_json(),
    }))
}
