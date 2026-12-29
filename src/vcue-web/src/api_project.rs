//! Project lifecycle, `/api/state`, `/api/lang`, `/api/theme`, `/api/fs/list`,
//! `/api/fs/native-dialog`, `/api/project/*`, and `/api/undo`/`/api/redo` handlers.

use crate::http::{HttpRequest, HttpResponse};
use crate::state::{next_unique_project_dir, WebStudioState};
use serde_json::{json, Value};
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::{Arc, Mutex};
use std::time::{SystemTime, UNIX_EPOCH};
use vcue_core::{
    apply_redo_preserving_media, apply_undo_preserving_media, create_blank_v4_project,
    create_project_from_markdown_plan, import_director_to_v4, import_markdown_plan_into_project,
};
use vcue_model::PROJECT_V4_FILENAME;

pub fn try_route(
    method: &str,
    req: &HttpRequest,
    state: &Arc<Mutex<WebStudioState>>,
) -> Option<HttpResponse> {
    match (method, req.path.as_str()) {
        ("GET", "/api/state") => Some(handle_get_state(state)),
        ("GET", "/api/fs/list") => Some(handle_fs_list(req, state)),
        ("POST", "/api/fs/native-dialog") => Some(handle_fs_native_dialog(req, state)),
        ("POST", "/api/project/import-plan") => Some(handle_import_plan(req, state)),
        ("POST", "/api/project/reload-plan") => Some(handle_reload_plan(req, state)),
        ("POST", "/api/project/new") => Some(handle_new_project(req, state)),
        ("POST", "/api/project/open") => Some(handle_open_project(req, state)),
        ("POST", "/api/project/import-episode") => Some(handle_import_episode(req, state)),
        ("POST", "/api/project/demo") => Some(handle_demo_project(state)),
        ("POST", "/api/lang") => Some(handle_set_lang(req, state)),
        ("POST", "/api/theme") => Some(handle_set_theme(req, state)),
        ("POST", "/api/undo") => Some(handle_undo(state)),
        ("POST", "/api/redo") => Some(handle_redo(state)),
        _ => None,
    }
}

fn lock_state(state: &Arc<Mutex<WebStudioState>>) -> std::sync::MutexGuard<'_, WebStudioState> {
    state.lock().unwrap_or_else(|e| e.into_inner())
}

fn handle_get_state(state: &Arc<Mutex<WebStudioState>>) -> HttpResponse {
    let st = lock_state(state);
    HttpResponse::ok_json(&st.to_state_json())
}

fn user_home_dir() -> String {
    std::env::var_os("HOME")
        .or_else(|| std::env::var_os("USERPROFILE"))
        .filter(|v| !v.is_empty())
        .map(|v| PathBuf::from(v).to_string_lossy().into_owned())
        .unwrap_or_else(|| "/".to_string())
}

fn extensions_for_kind(kind: &str) -> Option<&'static [&'static str]> {
    match kind.trim().to_ascii_lowercase().as_str() {
        "plan" => Some(&["md", "txt"]),
        "wav" => Some(&["wav"]),
        "mp4" => Some(&["mp4"]),
        "png" => Some(&["png", "jpg", "jpeg", "webp"]),
        "project" | "episode" => Some(&[]),
        _ => None,
    }
}

fn handle_fs_list(req: &HttpRequest, state: &Arc<Mutex<WebStudioState>>) -> HttpResponse {
    let kind = req.query_param("kind").unwrap_or("").trim().to_string();
    let requested_dir = req
        .query_param("dir")
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToOwned::to_owned);

    let (workspace_dir_str, remembered_dir) = {
        let st = lock_state(state);
        let ws = st.workspace_dir.to_string_lossy().into_owned();
        let rem = st.remembered_dir_for_kind(&kind);
        (ws, rem)
    };

    let home_dir = user_home_dir();
    let valid_remembered = remembered_dir.clone().filter(|d| Path::new(d).is_dir());
    // Keep user-supplied or remembered paths verbatim (never canonicalize FUSE/symlink paths).
    let chosen_str = requested_dir
        .or(valid_remembered)
        .unwrap_or_else(|| {
            if Path::new(&workspace_dir_str).is_dir() {
                workspace_dir_str.clone()
            } else {
                home_dir.clone()
            }
        });
    let current = PathBuf::from(&chosen_str);
    if !current.is_dir() {
        return HttpResponse::bad_request(format!("directory not found: {chosen_str}"));
    }

    let rd = match fs::read_dir(&current) {
        Ok(rd) => rd,
        Err(e) => {
            return HttpResponse::bad_request(format!("failed to read directory {chosen_str}: {e}"))
        }
    };

    let ext_filter = extensions_for_kind(&kind);
    let mut dirs = Vec::new();
    let mut files = Vec::new();

    for entry in rd.flatten() {
        let name = entry.file_name().to_string_lossy().into_owned();
        if name.starts_with('.') {
            continue;
        }
        let path = entry.path();
        let path_str = path.to_string_lossy().into_owned();
        if path.is_dir() {
            let has_project = path.join(PROJECT_V4_FILENAME).is_file();
            dirs.push((name, path_str, has_project));
        } else if path.is_file() {
            let keep = match ext_filter {
                Some([]) => false,
                Some(exts) => path
                    .extension()
                    .and_then(|e| e.to_str())
                    .is_some_and(|e| exts.iter().any(|x| e.eq_ignore_ascii_case(x))),
                None => true,
            };
            if keep {
                let size_bytes = fs::metadata(&path).map(|m| m.len()).unwrap_or(0);
                files.push((name, path_str, size_bytes));
            }
        }
    }

    dirs.sort_by(|a, b| a.0.to_ascii_lowercase().cmp(&b.0.to_ascii_lowercase()));
    files.sort_by(|a, b| a.0.to_ascii_lowercase().cmp(&b.0.to_ascii_lowercase()));

    let parent_dir = current
        .parent()
        .map(|p| p.to_string_lossy().into_owned())
        .filter(|s| !s.is_empty());

    let dirs_json: Vec<Value> = dirs
        .into_iter()
        .map(|(name, path, has_project)| {
            json!({ "name": name, "path": path, "has_project": has_project })
        })
        .collect();
    let files_json: Vec<Value> = files
        .into_iter()
        .map(|(name, path, size_bytes)| {
            json!({ "name": name, "path": path, "size_bytes": size_bytes })
        })
        .collect();

    HttpResponse::ok_json(&json!({
        "ok": true,
        "current_dir": chosen_str,
        "parent_dir": parent_dir,
        "home_dir": home_dir,
        "workspace_dir": workspace_dir_str,
        "remembered_dir": remembered_dir,
        "dirs": dirs_json,
        "files": files_json,
    }))
}

fn handle_fs_native_dialog(req: &HttpRequest, state: &Arc<Mutex<WebStudioState>>) -> HttpResponse {
    let body = match req.json_body() {
        Ok(b) => b,
        Err(e) => return HttpResponse::bad_request(e),
    };
    let kind = body
        .get("kind")
        .and_then(Value::as_str)
        .unwrap_or("plan")
        .trim()
        .to_ascii_lowercase();
    let initial_dir = body
        .get("initial_dir")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToOwned::to_owned)
        .unwrap_or_else(|| {
            let st = lock_state(state);
            st.remembered_dir_for_kind(&kind)
                .unwrap_or_else(|| st.workspace_dir.to_string_lossy().into_owned())
        });

    let is_folder = matches!(kind.as_str(), "project" | "episode");
    let filter_glob = match kind.as_str() {
        "plan" => "*.md *.txt",
        "wav" => "*.wav",
        "mp4" => "*.mp4",
        "png" => "*.png *.jpg *.jpeg",
        _ => "*",
    };

    let mut start_with_slash = initial_dir.clone();
    if !start_with_slash.ends_with('/') {
        start_with_slash.push('/');
    }

    let output = if is_folder {
        let mut z = Command::new("zenity");
        z.args([
            "--file-selection",
            "--directory",
            "--title",
            "VCUE Select Folder",
        ]);
        if Path::new(&initial_dir).is_dir() {
            z.arg(format!("--filename={start_with_slash}"));
        }
        z.output().or_else(|_| {
            Command::new("kdialog")
                .args(["--getexistingdirectory", &initial_dir])
                .output()
        })
    } else {
        let mut z = Command::new("zenity");
        z.args([
            "--file-selection",
            "--title",
            "VCUE Select File",
            "--file-filter",
            filter_glob,
        ]);
        if Path::new(&initial_dir).is_dir() {
            z.arg(format!("--filename={start_with_slash}"));
        }
        z.output().or_else(|_| {
            Command::new("kdialog")
                .args(["--getopenfilename", &initial_dir, filter_glob])
                .output()
        })
    };

    match output {
        Ok(out) if out.status.success() => {
            let chosen = String::from_utf8_lossy(&out.stdout).trim().to_string();
            if chosen.is_empty() {
                return HttpResponse::bad_request("dialog cancelled");
            }
            HttpResponse::ok_json(&json!({ "ok": true, "path": chosen }))
        }
        Ok(_) => HttpResponse::bad_request("native file dialog cancelled"),
        Err(_) => HttpResponse::bad_request(
            "native dialog (zenity/kdialog) unavailable; use the built-in browser",
        ),
    }
}

fn handle_import_plan(req: &HttpRequest, state: &Arc<Mutex<WebStudioState>>) -> HttpResponse {
    let body = match req.json_body() {
        Ok(b) => b,
        Err(e) => return HttpResponse::bad_request(e),
    };
    let Some(plan_path_str) = body
        .get("plan_path")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
    else {
        return HttpResponse::bad_request("missing required field 'plan_path'");
    };
    let plan_path = PathBuf::from(plan_path_str);
    if !plan_path.is_file() {
        return HttpResponse::bad_request(format!("plan file not found: {plan_path_str}"));
    }
    let out_dir_opt = body
        .get("out_dir")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(PathBuf::from);

    let mut st = lock_state(state);
    // Record verbatim plan_path & parent dir (FUSE/symlink safe).
    st.record_recent_plan(plan_path_str);

    let create_fresh = out_dir_opt.is_some()
        || st.missing_project
        || !st.project_loaded
        || st.is_demo;

    if create_fresh {
        let target_dir = if let Some(explicit) = out_dir_opt {
            if explicit.join(PROJECT_V4_FILENAME).exists() {
                return HttpResponse::bad_request(format!(
                    "refusing to overwrite existing {PROJECT_V4_FILENAME} in {}",
                    explicit.display()
                ));
            }
            explicit
        } else {
            let stem = plan_path
                .file_stem()
                .and_then(|s| s.to_str())
                .unwrap_or("chapter");
            let base = if st.workspace_dir.is_dir() {
                st.workspace_dir.clone()
            } else {
                plan_path
                    .parent()
                    .map(Path::to_path_buf)
                    .unwrap_or_else(|| PathBuf::from("."))
            };
            next_unique_project_dir(&base, stem, "project")
        };

        match create_project_from_markdown_plan(&plan_path, &target_dir) {
            Ok((_proj, _hist, summary)) => {
                st.reload_workspace_dir(&target_dir);
                if st.source_plan_path() != Some(plan_path_str) {
                    st.set_source_plan_path(Some(plan_path_str.to_string()));
                    let _ = st.persist_workspace();
                }
                let s_shots = summary.shots_imported.to_string();
                let s_chars = summary.characters_imported.to_string();
                let s_lines = summary.lines_imported.to_string();
                let s_dir = target_dir.display().to_string();
                let msg = st.i18n.tf(
                    "status.plan_created",
                    &[
                        ("shots", &s_shots),
                        ("chars", &s_chars),
                        ("lines", &s_lines),
                        ("dir", &s_dir),
                    ],
                );
                st.status_message = msg.clone();
                HttpResponse::ok_json(&st.ok_response_json(msg))
            }
            Err(e) => HttpResponse::bad_request(e),
        }
    } else {
        let raw = match fs::read_to_string(&plan_path) {
            Ok(s) => s,
            Err(e) => {
                return HttpResponse::bad_request(format!(
                    "failed to read plan {plan_path_str}: {e}"
                ))
            }
        };
        let summary = {
            let WebStudioState {
                ref mut project,
                ref mut history,
                ..
            } = *st;
            match import_markdown_plan_into_project(project, history, &raw) {
                Ok(s) => s,
                Err(e) => return HttpResponse::bad_request(e),
            }
        };
        st.set_source_plan_path(Some(plan_path_str.to_string()));
        if let Err(e) = st.persist_workspace() {
            return HttpResponse::bad_request(e);
        }
        st.refresh_derived();
        let s_shots = summary.shots_imported.to_string();
        let s_lines = summary.lines_imported.to_string();
        let msg = st.i18n.tf(
            "status.plan_imported",
            &[("shots", &s_shots), ("lines", &s_lines)],
        );
        st.status_message = msg.clone();
        HttpResponse::ok_json(&st.ok_response_json(msg))
    }
}

fn handle_reload_plan(req: &HttpRequest, state: &Arc<Mutex<WebStudioState>>) -> HttpResponse {
    let body = match req.json_body() {
        Ok(b) => b,
        Err(e) => return HttpResponse::bad_request(e),
    };
    let mut st = lock_state(state);
    if !st.project_loaded {
        return HttpResponse::bad_request("no loaded project to reload plan into");
    }
    let plan_path_str = body
        .get("plan_path")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToOwned::to_owned)
        .or_else(|| st.source_plan_path().map(ToOwned::to_owned))
        .or_else(|| st.prefs.last_plan_path.clone());
    let Some(plan_path_str) = plan_path_str else {
        return HttpResponse::bad_request("no source_plan_path recorded for reload");
    };
    let plan_path = PathBuf::from(&plan_path_str);
    if !plan_path.is_file() {
        return HttpResponse::bad_request(format!("source plan file not found: {plan_path_str}"));
    }
    let raw = match fs::read_to_string(&plan_path) {
        Ok(s) => s,
        Err(e) => {
            return HttpResponse::bad_request(format!("failed to read {plan_path_str}: {e}"))
        }
    };
    let summary = {
        let WebStudioState {
            ref mut project,
            ref mut history,
            ..
        } = *st;
        match import_markdown_plan_into_project(project, history, &raw) {
            Ok(s) => s,
            Err(e) => return HttpResponse::bad_request(e),
        }
    };
    st.set_source_plan_path(Some(plan_path_str.clone()));
    st.record_recent_plan(&plan_path_str);
    if let Err(e) = st.persist_workspace() {
        return HttpResponse::bad_request(e);
    }
    st.refresh_derived();
    let s_shots = summary.shots_imported.to_string();
    let s_lines = summary.lines_imported.to_string();
    let msg = st.i18n.tf(
        "status.plan_imported",
        &[("shots", &s_shots), ("lines", &s_lines)],
    );
    st.status_message = msg.clone();
    HttpResponse::ok_json(&st.ok_response_json(msg))
}

fn handle_new_project(req: &HttpRequest, state: &Arc<Mutex<WebStudioState>>) -> HttpResponse {
    let body = match req.json_body() {
        Ok(b) => b,
        Err(e) => return HttpResponse::bad_request(e),
    };
    let title = body
        .get("title")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or("Untitled Chapter");

    let mut st = lock_state(state);
    let base_dir = body
        .get("parent_dir")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(PathBuf::from)
        .unwrap_or_else(|| st.workspace_dir.clone());

    let ts = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);
    let out_dir = next_unique_project_dir(&base_dir, title, &ts.to_string());
    if let Err(e) = create_blank_v4_project(&out_dir, title) {
        return HttpResponse::bad_request(e);
    }
    st.reload_workspace_dir(&out_dir);
    let dir_s = out_dir.display().to_string();
    let msg = st.i18n.tf("status.blank_created", &[("dir", &dir_s)]);
    st.status_message = msg.clone();
    HttpResponse::ok_json(&st.ok_response_json(msg))
}

fn handle_open_project(req: &HttpRequest, state: &Arc<Mutex<WebStudioState>>) -> HttpResponse {
    let body = match req.json_body() {
        Ok(b) => b,
        Err(e) => return HttpResponse::bad_request(e),
    };
    let Some(dir_str) = body
        .get("dir")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
    else {
        return HttpResponse::bad_request("missing required field 'dir'");
    };
    let dir = PathBuf::from(dir_str);
    if !dir.is_dir() {
        return HttpResponse::bad_request(format!("directory not found: {dir_str}"));
    }
    let mut st = lock_state(state);
    st.reload_workspace_dir(&dir);
    let msg = st.status_message.clone();
    HttpResponse::ok_json(&st.ok_response_json(msg))
}

fn handle_import_episode(req: &HttpRequest, state: &Arc<Mutex<WebStudioState>>) -> HttpResponse {
    let body = match req.json_body() {
        Ok(b) => b,
        Err(e) => return HttpResponse::bad_request(e),
    };
    let Some(src_str) = body
        .get("source_dir")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
    else {
        return HttpResponse::bad_request("missing required field 'source_dir'");
    };
    let src_dir = PathBuf::from(src_str);
    if !src_dir.is_dir() {
        return HttpResponse::bad_request(format!("episode folder not found: {src_str}"));
    }

    let mut st = lock_state(state);
    if src_dir.join(PROJECT_V4_FILENAME).is_file() {
        st.reload_workspace_dir(&src_dir);
        let msg = st.status_message.clone();
        return HttpResponse::ok_json(&st.ok_response_json(msg));
    }

    let name = src_dir
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("episode");
    let out_dir = body
        .get("out_dir")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(PathBuf::from)
        .unwrap_or_else(|| next_unique_project_dir(&st.workspace_dir, name, "vcue"));

    if out_dir.join(PROJECT_V4_FILENAME).exists() {
        return HttpResponse::bad_request(format!(
            "refusing to overwrite existing {PROJECT_V4_FILENAME} in {}",
            out_dir.display()
        ));
    }

    // Case 1: Director episode layout (<director_root>/episodes/<episode_id>)
    if let Some(parent) = src_dir.parent() {
        if parent.file_name().and_then(|n| n.to_str()) == Some("episodes") {
            if let Some(director_root) = parent.parent() {
                match import_director_to_v4(director_root, name, &out_dir) {
                    Ok(rep) => {
                        st.reload_workspace_dir(&out_dir);
                        let s_shots = rep.shots_count.to_string();
                        let s_lines = rep.lines_count.to_string();
                        let s_dir = out_dir.display().to_string();
                        let msg = st.i18n.tf(
                            "status.episode_imported",
                            &[("shots", &s_shots), ("lines", &s_lines), ("dir", &s_dir)],
                        );
                        st.status_message = msg.clone();
                        return HttpResponse::ok_json(&st.ok_response_json(msg));
                    }
                    Err(e) => return HttpResponse::bad_request(e),
                }
            }
        }
    }

    // Case 2: Folder containing a Markdown chapter plan (.md)
    let mut md_files: Vec<PathBuf> = fs::read_dir(&src_dir)
        .ok()
        .into_iter()
        .flatten()
        .flatten()
        .map(|e| e.path())
        .filter(|p| {
            p.is_file()
                && p.extension()
                    .and_then(|e| e.to_str())
                    .is_some_and(|e| e.eq_ignore_ascii_case("md"))
        })
        .collect();
    md_files.sort();

    if let Some(plan_md) = md_files.first() {
        let plan_verbatim = plan_md.to_string_lossy().into_owned();
        match create_project_from_markdown_plan(plan_md, &out_dir) {
            Ok((_p, _h, summary)) => {
                st.record_recent_plan(&plan_verbatim);
                st.reload_workspace_dir(&out_dir);
                if st.source_plan_path() != Some(plan_verbatim.as_str()) {
                    st.set_source_plan_path(Some(plan_verbatim));
                    let _ = st.persist_workspace();
                }
                let s_shots = summary.shots_imported.to_string();
                let s_lines = summary.lines_imported.to_string();
                let s_dir = out_dir.display().to_string();
                let msg = st.i18n.tf(
                    "status.episode_imported",
                    &[("shots", &s_shots), ("lines", &s_lines), ("dir", &s_dir)],
                );
                st.status_message = msg.clone();
                return HttpResponse::ok_json(&st.ok_response_json(msg));
            }
            Err(e) => return HttpResponse::bad_request(e),
        }
    }

    HttpResponse::bad_request(format!(
        "no {PROJECT_V4_FILENAME}, director episode, or .md plan found in {src_str}"
    ))
}

fn handle_demo_project(state: &Arc<Mutex<WebStudioState>>) -> HttpResponse {
    let mut st = lock_state(state);
    st.enter_demo_mode();
    let msg = st.status_message.clone();
    HttpResponse::ok_json(&st.ok_response_json(msg))
}

fn handle_set_lang(req: &HttpRequest, state: &Arc<Mutex<WebStudioState>>) -> HttpResponse {
    let body = match req.json_body() {
        Ok(b) => b,
        Err(e) => return HttpResponse::bad_request(e),
    };
    let Some(code) = body
        .get("code")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
    else {
        return HttpResponse::bad_request("missing required field 'code'");
    };
    let mut st = lock_state(state);
    if !st.i18n.set_language(code) {
        return HttpResponse::bad_request(format!("unsupported language code: {code}"));
    }
    st.prefs.lang = st.i18n.active_code().to_string();
    st.save_prefs_best_effort();
    st.refresh_derived();
    let lbl = st.i18n.active_label().to_string();
    let msg = st.i18n.tf("status.language_changed", &[("label", &lbl)]);
    st.status_message = msg.clone();
    HttpResponse::ok_json(&st.ok_response_json(msg))
}

fn handle_set_theme(req: &HttpRequest, state: &Arc<Mutex<WebStudioState>>) -> HttpResponse {
    let body = match req.json_body() {
        Ok(b) => b,
        Err(e) => return HttpResponse::bad_request(e),
    };
    let Some(theme_raw) = body
        .get("theme")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
    else {
        return HttpResponse::bad_request("missing required field 'theme'");
    };
    let norm = theme_raw.to_ascii_lowercase();
    if !matches!(norm.as_str(), "dark" | "light" | "system") {
        return HttpResponse::bad_request(format!(
            "unsupported theme '{theme_raw}' (expected dark, light, or system)"
        ));
    }
    let mut st = lock_state(state);
    st.prefs.theme = norm.clone();
    st.save_prefs_best_effort();
    let msg = st.i18n.tf("status.theme_changed", &[("theme", &norm)]);
    st.status_message = msg.clone();
    HttpResponse::ok_json(&st.ok_response_json(msg))
}

fn handle_undo(state: &Arc<Mutex<WebStudioState>>) -> HttpResponse {
    let mut st = lock_state(state);
    if !st.project_loaded {
        return HttpResponse::bad_request("no loaded project to undo");
    }
    let label = if st.is_demo {
        let cur = st.project.clone();
        let old_history = st.history.clone();
        match apply_undo_preserving_media(&cur, &mut st.history) {
            Some((lbl, _, restored)) => {
                st.project = restored;
                lbl
            }
            None => {
                st.history = old_history;
                return HttpResponse::bad_request(st.i18n.t("status.undo_empty").to_string());
            }
        }
    } else {
        if let Err(e) = st.try_reload_if_project_changed_on_disk() {
            return HttpResponse::bad_request(e);
        }
        let old_project = st.project.clone();
        let old_history = st.history.clone();
        let Some((lbl, _, restored)) = apply_undo_preserving_media(&old_project, &mut st.history)
        else {
            st.history = old_history;
            return HttpResponse::bad_request(st.i18n.t("status.undo_empty").to_string());
        };
        if let Err(e) = restored.validate() {
            st.history = old_history;
            return HttpResponse::bad_request(format!("undo snapshot failed validation: {e}"));
        }
        st.project = restored;
        if let Err(e) = st.persist_workspace() {
            st.project = old_project;
            st.history = old_history;
            return HttpResponse::bad_request(e);
        }
        lbl
    };
    st.refresh_derived();
    let cnt = st.history.undo_stack.len().to_string();
    let msg = st
        .i18n
        .tf("status.undo_done", &[("label", &label), ("count", &cnt)]);
    st.status_message = msg.clone();
    HttpResponse::ok_json(&st.ok_response_json(msg))
}

fn handle_redo(state: &Arc<Mutex<WebStudioState>>) -> HttpResponse {
    let mut st = lock_state(state);
    if !st.project_loaded {
        return HttpResponse::bad_request("no loaded project to redo");
    }
    let label = if st.is_demo {
        let cur = st.project.clone();
        let old_history = st.history.clone();
        match apply_redo_preserving_media(&cur, &mut st.history) {
            Some((lbl, _, restored)) => {
                st.project = restored;
                lbl
            }
            None => {
                st.history = old_history;
                return HttpResponse::bad_request(st.i18n.t("status.redo_empty").to_string());
            }
        }
    } else {
        if let Err(e) = st.try_reload_if_project_changed_on_disk() {
            return HttpResponse::bad_request(e);
        }
        let old_project = st.project.clone();
        let old_history = st.history.clone();
        let Some((lbl, _, restored)) = apply_redo_preserving_media(&old_project, &mut st.history)
        else {
            st.history = old_history;
            return HttpResponse::bad_request(st.i18n.t("status.redo_empty").to_string());
        };
        if let Err(e) = restored.validate() {
            st.history = old_history;
            return HttpResponse::bad_request(format!("redo snapshot failed validation: {e}"));
        }
        st.project = restored;
        if let Err(e) = st.persist_workspace() {
            st.project = old_project;
            st.history = old_history;
            return HttpResponse::bad_request(e);
        }
        lbl
    };
    st.refresh_derived();
    let cnt = st.history.undo_stack.len().to_string();
    let msg = st
        .i18n
        .tf("status.redo_done", &[("label", &label), ("count", &cnt)]);
    st.status_message = msg.clone();
    HttpResponse::ok_json(&st.ok_response_json(msg))
}
