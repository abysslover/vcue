//! V10 Unified `0. Watch` API and zero-refresh disk-change version poller:
//! - `GET /api/version` (zero-allocation `fs::metadata` mtime check + auto-reload on disk change)
//! - `GET /api/v0/watch` (full-chapter waveform, Bible script, 4-tier shot watch list, audio URL)
//! - `GET /api/v0/waveform` (standalone lightweight chapter waveform summary)

use crate::http::{HttpRequest, HttpResponse};
use crate::state::{resolve_workspace_path, WebStudioState};
use serde_json::{json, Value};
use std::path::Path;
use std::sync::{Arc, Mutex};
use vcue_core::{
    clean_user_facing_direction, compute_chapter_waveform_summary, effective_chapter_script,
};
use vcue_model::{effective_part_label, effective_shot_part_label, FileRef};

const WATCH_WAVEFORM_BUCKETS: usize = 640;

pub fn try_route(
    method: &str,
    req: &HttpRequest,
    state: &Arc<Mutex<WebStudioState>>,
) -> Option<HttpResponse> {
    if method != "GET" {
        return None;
    }
    match req.path.as_str() {
        "/api/version" => Some(handle_version(state)),
        "/api/v0/watch" => Some(handle_v0_watch(state)),
        "/api/v0/waveform" => Some(handle_v0_waveform(state)),
        _ => None,
    }
}

fn lock_state(state: &Arc<Mutex<WebStudioState>>) -> std::sync::MutexGuard<'_, WebStudioState> {
    state.lock().unwrap_or_else(|e| e.into_inner())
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

fn media_url_if_exists(
    ws: &Path,
    is_demo: bool,
    rel_path: &str,
    cache_tag: Option<&str>,
) -> Option<String> {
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
    let url = match cache_tag.filter(|s| !s.is_empty()) {
        Some(tag) => format!("/api/media/{encoded}?v={}", percent_encode_segment(tag)),
        None => format!("/api/media/{encoded}"),
    };
    Some(url)
}

fn file_ref_media_url(
    ws: &Path,
    is_demo: bool,
    fref: &FileRef,
    rev: u64,
) -> Option<String> {
    let sha_short: String = fref.sha256.chars().take(10).collect();
    let tag = if sha_short.is_empty() {
        format!("r{rev}")
    } else {
        format!("{sha_short}_r{rev}")
    };
    media_url_if_exists(ws, is_demo, &fref.path, Some(&tag))
}

fn resolve_chapter_audio_url(st: &WebStudioState) -> Option<String> {
    if st.is_demo || !st.project_loaded {
        return None;
    }
    let rev_tag = format!("r{}", st.project_rev);
    for cand in [
        "exports/chapter_master.wav",
        "exports/master.wav",
        "export/chapter_master.wav",
        "export/master.wav",
        "cache/chapter_preview_mix.wav",
    ] {
        if let Some(url) = media_url_if_exists(&st.workspace_dir, false, cand, Some(&rev_tag)) {
            return Some(url);
        }
    }
    if let Some(sel_bgm) = st.project.chapter.selected_bgm_candidate() {
        if let Some(url) = file_ref_media_url(&st.workspace_dir, false, &sel_bgm.audio, st.project_rev) {
            return Some(url);
        }
    }
    if let Some(first_region) = st.project.chapter.bgm_regions.first() {
        if let Some(url) =
            file_ref_media_url(&st.workspace_dir, false, &first_region.audio, st.project_rev)
        {
            return Some(url);
        }
    }
    None
}

fn handle_version(state: &Arc<Mutex<WebStudioState>>) -> HttpResponse {
    let mut st = lock_state(state);
    let (project_changed, remarks_changed) = st.check_and_reload_external_changes();
    HttpResponse::ok_json(&json!({
        "ok": true,
        "project_loaded": st.project_loaded,
        "project_mtime_ms": st.project_mtime_ms,
        "remarks_mtime_ms": st.remarks_mtime_ms,
        "project_rev": st.project_rev,
        "remarks_rev": st.remarks_rev,
        "project_changed": project_changed,
        "remarks_changed": remarks_changed,
    }))
}

fn handle_v0_waveform(state: &Arc<Mutex<WebStudioState>>) -> HttpResponse {
    let mut st = lock_state(state);
    let _ = st.check_and_reload_external_changes();
    let waveform = compute_chapter_waveform_summary(
        &st.workspace_dir,
        &st.project,
        WATCH_WAVEFORM_BUCKETS,
    );
    HttpResponse::ok_json(&json!({
        "ok": true,
        "project_rev": st.project_rev,
        "waveform": waveform,
    }))
}

fn handle_v0_watch(state: &Arc<Mutex<WebStudioState>>) -> HttpResponse {
    let mut st = lock_state(state);
    let _ = st.check_and_reload_external_changes();
    let ws = st.workspace_dir.clone();
    let is_demo = st.is_demo;
    let rev = st.project_rev;

    let waveform = compute_chapter_waveform_summary(&ws, &st.project, WATCH_WAVEFORM_BUCKETS);
    let parts = st.project.chapter_part_labels();
    let script: Vec<_> = effective_chapter_script(&st.project)
        .into_iter()
        .map(|mut e| {
            if e.part_label.is_none() {
                let shot_part = e
                    .shot_id
                    .as_deref()
                    .and_then(|sid| st.project.shot(sid))
                    .and_then(effective_shot_part_label);
                e.part_label = shot_part
                    .or_else(|| effective_part_label(None, e.act_label.as_deref()));
            }
            e
        })
        .collect();
    let spans = st.project.computed_shot_spans();

    let mut shots_watch: Vec<Value> = Vec::with_capacity(spans.len());
    for span in &spans {
        let Some(shot) = st.project.shot(&span.shot_id) else {
            continue;
        };
        let selected_take = shot
            .selected_take_id
            .as_deref()
            .and_then(|tid| st.project.take(tid));
        let video_path = selected_take.map(|t| t.video.path.clone());
        let video_url =
            selected_take.and_then(|t| file_ref_media_url(&ws, is_demo, &t.video, rev));

        let first_frame_url = shot
            .approved_first_frame()
            .or_else(|| shot.selected_first_frame())
            .or_else(|| shot.first_frames.first())
            .and_then(|kf| file_ref_media_url(&ws, is_demo, &kf.image, rev));

        let blocking_url = shot
            .blocking
            .as_ref()
            .and_then(|b| {
                b.passes
                    .viewport_png
                    .as_ref()
                    .or(b.passes.end_viewport_png.as_ref())
            })
            .and_then(|img| file_ref_media_url(&ws, is_demo, img, rev));

        let mut line_rows: Vec<(u32, usize, Value)> = shot
            .lines
            .iter()
            .enumerate()
            .filter_map(|(idx, lref)| {
                let line = st.project.line(&lref.line_id)?;
                let audio_url = if line.subtitle_only {
                    None
                } else {
                    line.audio
                        .as_ref()
                        .and_then(|a| file_ref_media_url(&ws, is_demo, a, rev))
                };
                Some((
                    lref.offset_frames,
                    idx,
                    json!({
                        "id": line.id,
                        "offset_frames": lref.offset_frames,
                        "speaker": line.speaker,
                        "text": line.text,
                        "subtitle_only": line.subtitle_only,
                        "audio_url": audio_url,
                    }),
                ))
            })
            .collect();
        line_rows.sort_by_key(|(off, idx, _)| (*off, *idx));
        let lines: Vec<Value> = line_rows.into_iter().map(|(_, _, v)| v).collect();

        let clean_direction = clean_user_facing_direction(&shot.direction);
        let part_label = effective_shot_part_label(shot);
        shots_watch.push(json!({
            "id": shot.id,
            "title": shot.title,
            "direction": clean_direction,
            "part_label": part_label,
            "act_label": shot.act_label,
            "duration_frames": span.duration_frames,
            "start_frame": span.start_frame,
            "end_frame": span.end_frame,
            "selected_take_id": shot.selected_take_id,
            "approved_take_id": shot.approved_take_id,
            "video_path": video_path,
            "video_url": video_url,
            "first_frame_url": first_frame_url,
            "blocking_url": blocking_url,
            "lines": lines,
        }));
    }

    let chapter_audio_url = resolve_chapter_audio_url(&st);

    HttpResponse::ok_json(&json!({
        "ok": true,
        "project_loaded": st.project_loaded,
        "project_rev": st.project_rev,
        "remarks_rev": st.remarks_rev,
        "project_mtime_ms": st.project_mtime_ms,
        "remarks_mtime_ms": st.remarks_mtime_ms,
        "fps": st.project.chapter.fps.max(1),
        "total_frames": waveform.total_frames,
        "total_sec": waveform.total_sec,
        "parts": parts,
        "waveform": waveform,
        "script": script,
        "shots_watch": shots_watch,
        "chapter_audio_url": chapter_audio_url,
    }))
}
