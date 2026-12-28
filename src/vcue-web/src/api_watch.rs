//! V10 Unified `0. Watch` API and zero-refresh disk-change version poller:
//! - `GET /api/version` (zero-allocation `fs::metadata` mtime check + auto-reload on disk change)
//! - `GET /api/v0/watch` (full-chapter waveform, Bible script, 4-tier shot watch list, audio URL)
//! - `GET /api/v0/waveform` (standalone lightweight chapter waveform summary)

use crate::http::{HttpRequest, HttpResponse};
use crate::state::{resolve_workspace_path, WebStudioState};
use serde_json::{json, Value};
use std::fs;
use std::path::Path;
use std::sync::{Arc, Mutex};
use vcue_audio::sync::{build_chapter_audio_mix_with_stems, BgmMixSpan, VoiceMixSpan};
use vcue_core::{
    clean_user_facing_direction, compute_bgm_duck_and_dip_windows,
    compute_chapter_waveform_summary, effective_chapter_script, resolve_bgm_regions_to_mix_spans,
    DEFAULT_CHAPTER_BGM_DUCK_DB, DEFAULT_CHAPTER_BGM_GAIN_DB,
};
use vcue_model::{
    effective_part_label, effective_shot_part_label, sheet_age_display, sheet_display_name,
    sheet_title_display, FileRef,
};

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
        "/api/v0/audio-stems" => Some(handle_v0_audio_stems(state)),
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

fn handle_v0_audio_stems(state: &Arc<Mutex<WebStudioState>>) -> HttpResponse {
    let (ws, is_demo, project_loaded, rev, project) = {
        let mut st = lock_state(state);
        let _ = st.check_and_reload_external_changes();
        (
            st.workspace_dir.clone(),
            st.is_demo,
            st.project_loaded,
            st.project_rev,
            st.project.clone(),
        )
    };

    if is_demo || !project_loaded {
        return HttpResponse::ok_json(&json!({
            "ok": true,
            "voice_url": null,
            "bgm_url": null,
            "has_voice": false,
            "has_bgm": false,
            "total_sec": 0.0,
            "rev": rev,
        }));
    }

    let spans = project.computed_shot_spans();
    if spans.is_empty() {
        return HttpResponse::ok_json(&json!({
            "ok": true,
            "voice_url": null,
            "bgm_url": null,
            "has_voice": false,
            "has_bgm": false,
            "total_sec": 0.0,
            "rev": rev,
        }));
    }

    let fps = project.chapter.fps.max(1);
    let fps_f = fps as f64;
    let total_frames = project.total_frames().max(1);
    let total_sec = (total_frames as f64) / fps_f;

    let exported_spans: Vec<(String, u32, u32)> = spans
        .iter()
        .map(|s| (s.shot_id.clone(), s.start_frame, s.end_frame))
        .collect();

    let mut voice_spans = Vec::new();
    for span in &spans {
        if let Some(shot) = project.shot(&span.shot_id) {
            for lref in &shot.lines {
                if let Some(line) = project.line(&lref.line_id).filter(|l| !l.subtitle_only) {
                    if let Some(ref audio) = line.audio {
                        let abs = resolve_workspace_path(&ws, &audio.path);
                        if abs.is_file() {
                            let abs_frame = span.start_frame.saturating_add(lref.offset_frames);
                            voice_spans.push(VoiceMixSpan {
                                audio_path: abs,
                                start_sec: (abs_frame as f64) / fps_f,
                            });
                        }
                    }
                }
            }
        }
    }

    let duck_windows =
        compute_bgm_duck_and_dip_windows(Some(&ws), &project, &exported_spans, fps);
    let mut bgm_spans: Vec<BgmMixSpan> = if !project.chapter.bgm_regions.is_empty() {
        resolve_bgm_regions_to_mix_spans(&ws, &project, &exported_spans, fps, &duck_windows)
            .unwrap_or_default()
            .into_iter()
            .filter(|s| s.audio_path.is_file())
            .collect()
    } else {
        Vec::new()
    };

    if bgm_spans.is_empty() {
        if let Some(cand) = project.chapter.selected_bgm_candidate() {
            let abs = resolve_workspace_path(&ws, &cand.audio.path);
            if abs.is_file() {
                bgm_spans.push(BgmMixSpan {
                    audio_path: abs,
                    start_sec: 0.0,
                    end_sec: total_sec,
                    source_in_ms: 0,
                    source_out_ms: None,
                    gain_db: DEFAULT_CHAPTER_BGM_GAIN_DB,
                    duck_db: DEFAULT_CHAPTER_BGM_DUCK_DB,
                    fade_in_ms: 250,
                    fade_out_ms: 500,
                    loop_audio: true,
                    mute_windows: duck_windows,
                });
            }
        }
    }

    let has_voice = !voice_spans.is_empty();
    let has_bgm = !bgm_spans.is_empty();

    let rel_voice = format!("work/watch_stems/voice_r{rev}.wav");
    let rel_bgm = format!("work/watch_stems/bgm_r{rev}.wav");
    let abs_voice = ws.join(&rel_voice);
    let abs_bgm = ws.join(&rel_bgm);

    if has_voice || has_bgm {
        let already_cached =
            (!has_voice || abs_voice.is_file()) && (!has_bgm || abs_bgm.is_file());
        if !already_cached {
            let stems_dir = ws.join("work").join("watch_stems");
            if let Err(e) = fs::create_dir_all(&stems_dir) {
                return HttpResponse::err_json(
                    500,
                    "Internal Server Error",
                    format!("failed to create watch_stems directory: {e}"),
                );
            }
            let nonce = std::process::id();
            let tmp_master = stems_dir.join(format!(".master_r{rev}_{nonce}.tmp.wav"));
            let tmp_voice = stems_dir.join(format!(".voice_r{rev}_{nonce}.tmp.wav"));
            let tmp_bgm = stems_dir.join(format!(".bgm_r{rev}_{nonce}.tmp.wav"));

            if let Err(e) = build_chapter_audio_mix_with_stems(
                total_sec.max(0.2),
                48_000,
                &voice_spans,
                &bgm_spans,
                &tmp_master,
                has_voice.then_some(tmp_voice.as_path()),
                has_bgm.then_some(tmp_bgm.as_path()),
            ) {
                let _ = fs::remove_file(&tmp_master);
                let _ = fs::remove_file(&tmp_voice);
                let _ = fs::remove_file(&tmp_bgm);
                return HttpResponse::err_json(
                    500,
                    "Internal Server Error",
                    format!("failed to build watch audio stems: {e}"),
                );
            }

            let _ = fs::remove_file(&tmp_master);
            if has_voice {
                let _ = fs::rename(&tmp_voice, &abs_voice);
            }
            if has_bgm {
                let _ = fs::rename(&tmp_bgm, &abs_bgm);
            }
        }
    }

    let rev_tag = format!("r{rev}");
    let voice_url = if has_voice {
        media_url_if_exists(&ws, false, &rel_voice, Some(&rev_tag))
    } else {
        None
    };
    let bgm_url = if has_bgm {
        media_url_if_exists(&ws, false, &rel_bgm, Some(&rev_tag))
    } else {
        None
    };

    HttpResponse::ok_json(&json!({
        "ok": true,
        "voice_url": voice_url,
        "bgm_url": bgm_url,
        "has_voice": has_voice && voice_url.is_some(),
        "has_bgm": has_bgm && bgm_url.is_some(),
        "total_sec": total_sec,
        "rev": rev,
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
    let lang_code = st.i18n.active_code();
    let script: Vec<Value> = effective_chapter_script(&st.project)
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
            let raw_spk = e.speaker.trim();
            let spk_disp = if vcue_core::is_god_speaker(raw_spk) {
                st.i18n.t("v0.speaker.god").to_string()
            } else if matches!(
                raw_spk.to_ascii_lowercase().as_str(),
                "narrator" | "내레이터" | "낭독" | "자막만" | "subtitle" | "subtitle_only" | ""
            ) {
                if e.say == "subtitle_only" {
                    st.i18n.t("v0.speaker.subtitle_only").to_string()
                } else {
                    st.i18n.t("v0.speaker.narrator").to_string()
                }
            } else if let Some(sh) = st.project.sheets.iter().find(|s| {
                let raw_low = raw_spk.to_ascii_lowercase();
                let cid_low = s.character_id.to_ascii_lowercase();
                cid_low == raw_low
                    || s.id.eq_ignore_ascii_case(raw_spk)
                    || cid_low.ends_with(&format!("_{raw_low}"))
            }) {
                sheet_display_name(&st.project, sh, lang_code)
            } else if lang_code.eq_ignore_ascii_case("ko") {
                match raw_spk.to_ascii_lowercase().as_str() {
                    "chr_era1_noah" | "noah" => "노아".to_string(),
                    "chr_era1_shem" | "shem" => "셈".to_string(),
                    "chr_era1_ham" | "ham" => "함".to_string(),
                    "chr_era1_japheth" | "japheth" => "야벳".to_string(),
                    _ => raw_spk.to_string(),
                }
            } else {
                raw_spk.to_string()
            };
            let mut val = serde_json::to_value(&e).unwrap_or_else(|_| json!({}));
            if let Some(obj) = val.as_object_mut() {
                obj.insert("speaker_display".to_string(), json!(spk_disp));
            }
            val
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

        let lang_code = st.i18n.active_code();
        let characters: Vec<Value> = shot
            .sheet_ids
            .iter()
            .filter_map(|sid| st.project.sheets.iter().find(|s| &s.id == sid))
            .map(|sh| {
                let face_url = sh
                    .views
                    .face
                    .as_ref()
                    .and_then(|f| file_ref_media_url(&ws, is_demo, f, rev));
                let front_url = sh
                    .views
                    .front
                    .as_ref()
                    .and_then(|f| file_ref_media_url(&ws, is_demo, f, rev));
                json!({
                    "sheet_id": sh.id,
                    "character_id": sh.character_id,
                    "display_name": sheet_display_name(&st.project, sh, lang_code),
                    "age": sh.age,
                    "age_label": sheet_age_display(sh, lang_code),
                    "title": sheet_title_display(&st.project, sh, lang_code),
                    "outfit": sh.outfit,
                    "face_url": face_url,
                    "front_url": front_url,
                })
            })
            .collect();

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
            "characters": characters,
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
