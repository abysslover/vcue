//! Single-shot audio preview mixing (`shot_<id>_mix.wav`) with:
//! - Fast path slicing directly from a valid on-disk `chapter_bgm_preview_mix_<key12>.wav`
//!   (~2 ms, 0 dB parity across all shots including prior-shot ducking recovery tails & overlaps).
//! - Standalone padded-window fallback (4s pre-roll / 2s post-roll, extended up to 12s for
//!   overlapping BGM equal-power crossfades) so fresh workspaces without a chapter mix WAV
//!   also match export accurately.

use crate::async_media::write_chapter_mix_atomic;
use crate::async_media_ops::file_mtime_and_len;
use crate::v4_chapter_audio::{
    compute_audio_mix_input_key, is_process_alive, is_valid_cached_chapter_mix_wav,
};
use crate::workspace::resolve_workspace_path;
use std::collections::BTreeMap;
use std::fs::{self, File};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use vcue_audio::sync::{BgmMixSpan, BgmMuteWindow, VoiceMixSpan};
use vcue_audio::wav::{read_wav_frames_f32, read_wav_header, write_wav_file, WavAudio, WavFormat};
use vcue_core::{
    compute_bgm_duck_and_dip_windows, resolve_bgm_regions_to_mix_spans,
    DEFAULT_CHAPTER_BGM_DUCK_DB, DEFAULT_CHAPTER_BGM_GAIN_DB,
};
use vcue_model::ProjectV4;

static SLICE_TMP_SEQ: AtomicU64 = AtomicU64::new(1);
const SHOT_MIX_SIDECAR_VERSION: &str = "v1";

pub(crate) fn shot_mix_wav_path(workspace_dir: &Path, shot_id: &str) -> PathBuf {
    workspace_dir
        .join("work")
        .join("preview_audio")
        .join(format!("shot_{shot_id}_mix.wav"))
}

pub(crate) fn shot_mix_key_sidecar_path(mix_path: &Path) -> PathBuf {
    let fname = mix_path
        .file_name()
        .and_then(|s| s.to_str())
        .unwrap_or("shot_mix.wav");
    mix_path.with_file_name(format!(".{fname}.key"))
}

fn read_shot_mix_sidecar(mix_path: &Path) -> Option<(String, u64, u64)> {
    let raw = fs::read_to_string(shot_mix_key_sidecar_path(mix_path)).ok()?;
    let mut lines = raw.lines();
    if lines.next()? != SHOT_MIX_SIDECAR_VERSION {
        return None;
    }
    let key = lines.next()?.to_string();
    let mtime_nanos = lines.next()?.parse::<u64>().ok()?;
    let file_len = lines.next()?.parse::<u64>().ok()?;
    if key.is_empty() || lines.next().is_some() {
        return None;
    }
    Some((key, mtime_nanos, file_len))
}

fn write_shot_mix_key_sidecar_atomic(mix_path: &Path, key: &str) {
    let Some((mtime_nanos, file_len)) = file_mtime_and_len(mix_path) else {
        return;
    };
    let sidecar = shot_mix_key_sidecar_path(mix_path);
    let seq = SLICE_TMP_SEQ.fetch_add(1, Ordering::Relaxed);
    let sname = sidecar
        .file_name()
        .and_then(|s| s.to_str())
        .unwrap_or(".shot_mix.wav.key");
    let tmp = sidecar.with_file_name(format!("{sname}.tmp.{}.{seq}", std::process::id()));
    let body = format!("{SHOT_MIX_SIDECAR_VERSION}\n{key}\n{mtime_nanos}\n{file_len}\n");
    if fs::write(&tmp, body).is_ok() {
        if fs::rename(&tmp, &sidecar).is_err() {
            let _ = fs::remove_file(&tmp);
        }
    } else {
        let _ = fs::remove_file(&tmp);
    }
}

pub(crate) fn remove_shot_mix_and_sidecar(mix_path: &Path) {
    let _ = fs::remove_file(mix_path);
    let _ = fs::remove_file(shot_mix_key_sidecar_path(mix_path));
}

/// Validate that an on-disk `shot_<id>_mix.wav` matches `expected_key`, its sidecar `(mtime, len)`
/// stamp, and a valid 48 kHz WAV header with `expected_frames_48k` frames. Rejects any stale file
/// from an earlier session, prior `shots[].lines` layout, or external overwrite.
pub(crate) fn is_valid_cached_shot_mix_wav(
    mix_path: &Path,
    expected_key: &str,
    expected_frames_48k: usize,
) -> bool {
    if !mix_path.is_file() {
        return false;
    }
    let Some((stored_key, stored_mtime, stored_len)) = read_shot_mix_sidecar(mix_path) else {
        return false;
    };
    if stored_key != expected_key {
        return false;
    }
    let Some((actual_mtime, actual_len)) = file_mtime_and_len(mix_path) else {
        return false;
    };
    if actual_mtime != stored_mtime || actual_len != stored_len {
        return false;
    }
    let expected = (expected_frames_48k as u64).max(1);
    read_wav_header(mix_path)
        .is_ok_and(|h| h.sample_rate == 48_000 && h.total_frames.abs_diff(expected) <= 2)
}

/// Returns `true` when `shot_<id>_mix.wav` on disk is verified fresh for `live_key` (or when
/// the shot has no audible source and no stale file exists).
pub(crate) fn is_shot_audio_mix_on_disk_fresh(
    workspace_dir: &Path,
    project: &ProjectV4,
    shot_id: &str,
    live_key: Option<&str>,
) -> bool {
    let mix_path = shot_mix_wav_path(workspace_dir, shot_id);
    let Some(key) = live_key else {
        return !mix_path.exists();
    };
    let Some(span) = project
        .computed_shot_spans()
        .into_iter()
        .find(|s| s.shot_id == shot_id)
    else {
        return false;
    };
    let fps = project.chapter.fps.max(1) as f64;
    let frames_48k =
        (((span.duration_frames.max(1) as f64) / fps).max(0.2) * 48_000.0).round() as usize;
    is_valid_cached_shot_mix_wav(&mix_path, key, frames_48k.max(1))
}

fn parse_dead_pid_from_shot_tmp(name: &str) -> Option<u32> {
    if !name.starts_with(".shot_") {
        return None;
    }
    let suffix = if let Some((_, s)) = name.split_once(".wav.tmp.") {
        s
    } else if let Some((_, s)) = name.split_once(".key.tmp.") {
        s
    } else if let Some((_, s)) = name.split_once(".tmp.") {
        s.strip_suffix(".wav").unwrap_or(s)
    } else {
        return None;
    };
    let mut parts = suffix.split('.');
    let pid = parts.next()?.parse::<u32>().ok()?;
    let _seq = parts.next()?.parse::<u64>().ok()?;
    if parts.next().is_some() || pid == 0 {
        return None;
    }
    Some(pid)
}

/// Purge stale `shot_*_mix.wav` files (and orphaned sidecars / dead-PID shot temp files) from
/// `work/preview_audio/`. When `valid_chap_key` is `Some(k)`, keeps only shot mixes whose on-disk
/// sidecar is verified fresh for `chap:{k}:`; when `None`, purges all cached `shot_*_mix.wav`.
pub(crate) fn purge_stale_shot_mix_files(preview_dir: &Path, valid_chap_key: Option<&str>) {
    let Ok(entries) = fs::read_dir(preview_dir) else {
        return;
    };
    let my_pid = std::process::id();
    let keep_prefix = valid_chap_key.map(|k| format!("chap:{k}:"));
    for entry in entries.flatten() {
        let path = entry.path();
        let Some(name) = path.file_name().and_then(|s| s.to_str()) else {
            continue;
        };
        if name.starts_with("shot_") && name.ends_with("_mix.wav") {
            let keep = keep_prefix.as_deref().is_some_and(|prefix| {
                read_shot_mix_sidecar(&path).is_some_and(|(k, mt, len)| {
                    k.starts_with(prefix) && file_mtime_and_len(&path) == Some((mt, len))
                })
            });
            if !keep {
                remove_shot_mix_and_sidecar(&path);
            }
            continue;
        }
        if name.starts_with(".shot_") && name.ends_with("_mix.wav.key") {
            let wav_name = name.trim_start_matches('.').trim_end_matches(".key");
            if !preview_dir.join(wav_name).is_file() {
                let _ = fs::remove_file(&path);
            }
            continue;
        }
        if let Some(pid) = parse_dead_pid_from_shot_tmp(name) {
            if pid != my_pid && !is_process_alive(pid) {
                let _ = fs::remove_file(&path);
            }
        }
    }
}

/// Shift chapter-timeline God-speech / dip `BgmMuteWindow`s into window-local milliseconds
/// `[0, win_dur_ms]`, preserving fade-out/fade-in ramps cleanly across window boundaries.
pub(crate) fn shift_mute_windows_to_shot(
    windows: &[BgmMuteWindow],
    win_start_ms: u64,
    win_end_ms: u64,
) -> Vec<BgmMuteWindow> {
    let mut out = Vec::new();
    for w in windows {
        if w.end_ms.saturating_add(w.fade_in_ms as u64) <= win_start_ms
            || w.start_ms.saturating_sub(w.fade_out_ms as u64) >= win_end_ms
        {
            continue;
        }
        if w.end_ms <= win_start_ms {
            let rem_fade = (w.end_ms + w.fade_in_ms as u64).saturating_sub(win_start_ms) as u32;
            if rem_fade > 0 {
                out.push(BgmMuteWindow {
                    start_ms: 0,
                    end_ms: 1,
                    fade_out_ms: 0,
                    fade_in_ms: rem_fade,
                    target_gain_db: w.target_gain_db,
                    quiet_lift_max_db: w.quiet_lift_max_db,
                });
            }
            continue;
        }
        let (local_start_ms, fade_out_ms) = if w.start_ms < win_start_ms {
            (0, 0)
        } else {
            (w.start_ms - win_start_ms, w.fade_out_ms)
        };
        let local_end_ms = w.end_ms.saturating_sub(win_start_ms);
        if local_end_ms <= local_start_ms {
            continue;
        }
        out.push(BgmMuteWindow {
            start_ms: local_start_ms,
            end_ms: local_end_ms,
            fade_out_ms,
            fade_in_ms: w.fade_in_ms,
            target_gain_db: w.target_gain_db,
            quiet_lift_max_db: w.quiet_lift_max_db,
        });
    }
    out
}

/// Stream-slice `[start_frame .. start_frame + frame_count)` from `src_wav` and write atomically
/// to `dst_wav` via sibling temp + rename.
fn slice_wav_range_atomic(
    src_wav: &Path,
    start_frame: u64,
    frame_count: usize,
    dst_wav: &Path,
) -> Result<bool, String> {
    let header = read_wav_header(src_wav).map_err(|e| format!("read wav header: {e}"))?;
    let ch = header.channels as usize;
    if ch == 0 || header.sample_rate == 0 || frame_count == 0 {
        return Ok(false);
    }
    let path_label = src_wav.display().to_string();
    let mut file = File::open(src_wav).map_err(|e| format!("open {path_label}: {e}"))?;
    let mut samples = vec![0.0f32; frame_count * ch];
    let mut raw_buf = Vec::with_capacity(8192 * header.bytes_per_frame());
    let mut f32_buf = Vec::with_capacity(8192 * ch);
    let mut copied = 0usize;
    while copied < frame_count {
        let cur = start_frame.saturating_add(copied as u64);
        if cur >= header.total_frames {
            break;
        }
        let want = (frame_count - copied).min(8192);
        let n = read_wav_frames_f32(
            &mut file,
            &path_label,
            &header,
            cur,
            want,
            &mut raw_buf,
            &mut f32_buf,
        )
        .map_err(|e| format!("read wav frames: {e}"))?;
        if n == 0 {
            break;
        }
        samples[copied * ch..(copied + n) * ch].copy_from_slice(&f32_buf[..n * ch]);
        copied += n;
    }
    if let Some(parent) = dst_wav.parent() {
        fs::create_dir_all(parent).map_err(|e| format!("create preview dir: {e}"))?;
    }
    let seq = SLICE_TMP_SEQ.fetch_add(1, Ordering::Relaxed);
    let fname = dst_wav
        .file_name()
        .and_then(|s| s.to_str())
        .unwrap_or("shot_mix.wav");
    let tmp = dst_wav.with_file_name(format!(".{fname}.tmp.{}.{seq}", std::process::id()));
    let wav = WavAudio {
        sample_rate: header.sample_rate,
        channels: header.channels,
        samples,
    };
    if let Err(e) = write_wav_file(&tmp, &wav, WavFormat::Pcm16) {
        let _ = fs::remove_file(&tmp);
        return Err(format!("write sliced wav: {e}"));
    }
    if let Err(e) = fs::rename(&tmp, dst_wav) {
        let _ = fs::remove_file(&tmp);
        return Err(format!("rename sliced wav: {e}"));
    }
    Ok(true)
}

fn shot_has_any_audible_source(
    workspace_dir: &Path,
    project: &ProjectV4,
    shot_id: &str,
    span_start: u32,
    span_end: u32,
) -> bool {
    if let Some(shot) = project.shot(shot_id) {
        for lref in &shot.lines {
            if let Some(line) = project.line(&lref.line_id).filter(|l| !l.subtitle_only) {
                if let Some(ref audio) = line.audio {
                    if resolve_workspace_path(workspace_dir, &audio.path).is_file() {
                        return true;
                    }
                }
            }
        }
    }
    if !project.chapter.bgm_regions.is_empty() {
        for region in &project.chapter.bgm_regions {
            if let Some((rs, re)) = project.resolve_bgm_region_frames(region) {
                if re.min(span_end) > rs.max(span_start)
                    && resolve_workspace_path(workspace_dir, &region.audio.path).is_file()
                {
                    return true;
                }
            }
        }
    } else if let Some(cand) = project.chapter.selected_bgm_candidate() {
        if resolve_workspace_path(workspace_dir, &cand.audio.path).is_file() {
            return true;
        }
    }
    false
}

pub(crate) fn compute_project_chapter_mix_input_key(
    workspace_dir: &Path,
    project: &ProjectV4,
    voice_gain: f32,
    bgm_gain: f32,
) -> Option<(String, f64)> {
    let spans = project.computed_shot_spans();
    if spans.is_empty() {
        return None;
    }
    let fps = project.chapter.fps.max(1);
    let fps_f = fps as f64;
    let total_sec = (project.total_frames().max(1) as f64) / fps_f;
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
                        let abs = resolve_workspace_path(workspace_dir, &audio.path);
                        if abs.is_file() {
                            voice_spans.push(VoiceMixSpan {
                                audio_path: abs,
                                start_sec: (span.start_frame.saturating_add(lref.offset_frames)
                                    as f64)
                                    / fps_f,
                            });
                        }
                    }
                }
            }
        }
    }
    let god_mutes =
        compute_bgm_duck_and_dip_windows(Some(workspace_dir), project, &exported_spans, fps);
    let mut bgm_spans: Vec<BgmMixSpan> = if !project.chapter.bgm_regions.is_empty() {
        resolve_bgm_regions_to_mix_spans(workspace_dir, project, &exported_spans, fps, &god_mutes)
            .unwrap_or_default()
            .into_iter()
            .filter(|s| s.audio_path.is_file())
            .collect()
    } else {
        Vec::new()
    };
    if bgm_spans.is_empty() {
        if let Some(cand) = project.chapter.selected_bgm_candidate() {
            let abs = resolve_workspace_path(workspace_dir, &cand.audio.path);
            if abs.is_file() {
                let duck_db = project
                    .chapter
                    .bgm_mix
                    .as_ref()
                    .map(|c| c.under_talk_db)
                    .unwrap_or(DEFAULT_CHAPTER_BGM_DUCK_DB);
                bgm_spans.push(BgmMixSpan {
                    audio_path: abs,
                    start_sec: 0.0,
                    end_sec: total_sec,
                    source_in_ms: 0,
                    source_out_ms: None,
                    gain_db: DEFAULT_CHAPTER_BGM_GAIN_DB,
                    duck_db,
                    fade_in_ms: 250,
                    fade_out_ms: 500,
                    loop_audio: true,
                    mute_windows: god_mutes,
                });
            }
        }
    }
    if voice_spans.is_empty() && bgm_spans.is_empty() {
        return None;
    }
    let key = compute_audio_mix_input_key(total_sec, &voice_spans, &bgm_spans, voice_gain, bgm_gain);
    Some((key, total_sec))
}

fn find_valid_chapter_mix_on_disk(
    workspace_dir: &Path,
    project: &ProjectV4,
    voice_gain: f32,
    bgm_gain: f32,
) -> Option<(String, PathBuf)> {
    let (key, total_sec) =
        compute_project_chapter_mix_input_key(workspace_dir, project, voice_gain, bgm_gain)?;
    let path = workspace_dir
        .join("work")
        .join("preview_audio")
        .join(format!("chapter_bgm_preview_mix_{}.wav", &key[..key.len().min(12)]));
    is_valid_cached_chapter_mix_wav(&path, total_sec).then_some((key, path))
}

struct PaddedShotWindowInputs {
    win_dur_sec: f64,
    shot_offset_in_win_frames_48k: u64,
    shot_frames_48k: usize,
    needs_slice: bool,
    voice_spans: Vec<VoiceMixSpan>,
    bgm_spans: Vec<BgmMixSpan>,
    key: String,
}

fn collect_padded_shot_window_inputs(
    workspace_dir: &Path,
    project: &ProjectV4,
    shot_id: &str,
    voice_gain: f32,
    bgm_gain: f32,
) -> Option<PaddedShotWindowInputs> {
    let all_spans = project.computed_shot_spans();
    let span = all_spans.iter().find(|s| s.shot_id == shot_id)?;
    if !shot_has_any_audible_source(
        workspace_dir,
        project,
        shot_id,
        span.start_frame,
        span.end_frame,
    ) {
        return None;
    }

    let fps_u32 = project.chapter.fps.max(1);
    let fps = fps_u32 as f64;
    let total_frames = project.total_frames().max(span.end_frame);
    let shot_dur_sec = (span.duration_frames.max(1) as f64) / fps;

    // 4s pre-roll + 2s post-roll covers 2000ms prior-shot ducking recovery tails, 2s moving RMS
    // quiet lift, and overlapping BGM region equal-power crossfade boundaries.
    let max_pre_f = 12 * fps_u32;
    let max_post_f = 12 * fps_u32;
    let mut win_start_f = span.start_frame.saturating_sub(4 * fps_u32);
    let mut win_end_f = span.end_frame.saturating_add(2 * fps_u32).min(total_frames);

    if project.chapter.bgm_regions.len() >= 2 {
        let mut ov_regions: Vec<(u32, u32)> = project
            .chapter
            .bgm_regions
            .iter()
            .filter_map(|r| project.resolve_bgm_region_frames(r))
            .filter(|&(rs, re)| re > span.start_frame && rs < span.end_frame)
            .collect();
        ov_regions.sort_by_key(|&(rs, re)| (rs, re));
        for a in 0..ov_regions.len() {
            let (ra_s, ra_e) = ov_regions[a];
            for &(rb_s, rb_e) in &ov_regions[(a + 1)..] {
                if ra_s < rb_s && rb_s < ra_e && ra_e <= rb_e {
                    let min_start = span.start_frame.saturating_sub(max_pre_f);
                    let max_end = span.end_frame.saturating_add(max_post_f).min(total_frames);
                    win_start_f = win_start_f.min(rb_s.saturating_sub(1).max(min_start));
                    win_end_f = win_end_f.max(ra_e.min(max_end));
                }
            }
        }
    }

    let win_start_sec = (win_start_f as f64) / fps;
    let win_dur_sec = ((win_end_f.saturating_sub(win_start_f).max(1)) as f64) / fps;
    let win_start_ms = (win_start_sec * 1000.0).round() as u64;
    let win_end_ms = (((win_end_f as f64) / fps) * 1000.0).round() as u64;

    let mut voice_spans = Vec::new();
    for sp in &all_spans {
        if sp.end_frame <= win_start_f || sp.start_frame >= win_end_f {
            continue;
        }
        if let Some(sh) = project.shot(&sp.shot_id) {
            for lref in &sh.lines {
                if let Some(line) = project.line(&lref.line_id).filter(|l| !l.subtitle_only) {
                    if let Some(ref audio) = line.audio {
                        let abs_f = sp.start_frame.saturating_add(lref.offset_frames);
                        if abs_f >= win_start_f && abs_f < win_end_f {
                            let p = resolve_workspace_path(workspace_dir, &audio.path);
                            if p.is_file() {
                                voice_spans.push(VoiceMixSpan {
                                    audio_path: p,
                                    start_sec: ((abs_f - win_start_f) as f64) / fps,
                                });
                            }
                        }
                    }
                }
            }
        }
    }

    let exported_spans: Vec<(String, u32, u32)> = all_spans
        .iter()
        .map(|s| (s.shot_id.clone(), s.start_frame, s.end_frame))
        .collect();
    let chapter_mutes =
        compute_bgm_duck_and_dip_windows(Some(workspace_dir), project, &exported_spans, fps_u32);
    let win_mutes = shift_mute_windows_to_shot(&chapter_mutes, win_start_ms, win_end_ms);

    let mut bgm_spans = Vec::new();
    if !project.chapter.bgm_regions.is_empty() {
        for region in &project.chapter.bgm_regions {
            let Some((rs, re)) = project.resolve_bgm_region_frames(region) else {
                continue;
            };
            let ov_s = rs.max(win_start_f);
            let ov_e = re.min(win_end_f);
            if ov_e <= ov_s {
                continue;
            }
            let trimmed_head_ms =
                ((ov_s.saturating_sub(rs) as f64) * 1000.0 / fps).round() as u64;
            let source_in_ms = region.source_in_ms.saturating_add(trimmed_head_ms);
            if region
                .source_out_ms
                .is_some_and(|out_ms| out_ms <= source_in_ms)
            {
                continue;
            }
            let p = resolve_workspace_path(workspace_dir, &region.audio.path);
            if p.is_file() {
                bgm_spans.push(BgmMixSpan {
                    audio_path: p,
                    start_sec: ((ov_s - win_start_f) as f64) / fps,
                    end_sec: ((ov_e - win_start_f) as f64) / fps,
                    source_in_ms,
                    source_out_ms: region.source_out_ms,
                    gain_db: region.gain_db,
                    duck_db: region.duck_db,
                    fade_in_ms: if ov_s == rs { region.fade_in_ms } else { 0 },
                    fade_out_ms: if ov_e == re { region.fade_out_ms } else { 0 },
                    loop_audio: false,
                    mute_windows: win_mutes.clone(),
                });
            }
        }
    } else if let Some(cand) = project.chapter.selected_bgm_candidate() {
        let p = resolve_workspace_path(workspace_dir, &cand.audio.path);
        if p.is_file() {
            let selected_duck_db = project
                .chapter
                .bgm_mix
                .as_ref()
                .map(|c| c.under_talk_db)
                .unwrap_or(DEFAULT_CHAPTER_BGM_DUCK_DB);
            bgm_spans.push(BgmMixSpan {
                audio_path: p,
                start_sec: 0.0,
                end_sec: win_dur_sec,
                source_in_ms: win_start_ms,
                source_out_ms: None,
                gain_db: DEFAULT_CHAPTER_BGM_GAIN_DB,
                duck_db: selected_duck_db,
                fade_in_ms: if win_start_f == 0 { 250 } else { 0 },
                fade_out_ms: if win_end_f >= total_frames { 500 } else { 0 },
                loop_audio: true,
                mute_windows: win_mutes,
            });
        }
    }

    if voice_spans.is_empty() && bgm_spans.is_empty() {
        return None;
    }
    let shot_offset_f = span.start_frame.saturating_sub(win_start_f);
    let shot_offset_in_win_frames_48k = ((shot_offset_f as f64) * 48_000.0 / fps).round() as u64;
    let shot_frames_48k = ((shot_dur_sec.max(0.2) * 48_000.0).round() as usize).max(1);
    let needs_slice = win_start_f != span.start_frame || win_end_f != span.end_frame;
    let base_key =
        compute_audio_mix_input_key(win_dur_sec, &voice_spans, &bgm_spans, voice_gain, bgm_gain);
    let key = format!("pad:{base_key}:{shot_offset_in_win_frames_48k}:{shot_frames_48k}");
    Some(PaddedShotWindowInputs {
        win_dur_sec,
        shot_offset_in_win_frames_48k,
        shot_frames_48k,
        needs_slice,
        voice_spans,
        bgm_spans,
        key,
    })
}

pub(crate) fn current_shot_audio_mix_input_key(
    workspace_dir: &Path,
    project: &ProjectV4,
    shot_id: &str,
    voice_gain: f32,
    bgm_gain: f32,
) -> Option<String> {
    let all_spans = project.computed_shot_spans();
    let span = all_spans.iter().find(|s| s.shot_id == shot_id)?;
    if !shot_has_any_audible_source(
        workspace_dir,
        project,
        shot_id,
        span.start_frame,
        span.end_frame,
    ) {
        return None;
    }
    let fps = project.chapter.fps.max(1) as f64;
    if let Some((chap_key, _)) =
        find_valid_chapter_mix_on_disk(workspace_dir, project, voice_gain, bgm_gain)
    {
        let start_48k = ((span.start_frame as f64) * 48_000.0 / fps).round() as u64;
        let frames_48k =
            (((span.duration_frames.max(1) as f64) / fps).max(0.2) * 48_000.0).round() as usize;
        return Some(format!("chap:{chap_key}:{shot_id}:{start_48k}:{frames_48k}"));
    }
    collect_padded_shot_window_inputs(workspace_dir, project, shot_id, voice_gain, bgm_gain)
        .map(|w| w.key)
}

/// Build or reuse a content-keyed disk-streamable WAV for a single shot:
/// - Fast path: slices directly from an already-built valid `chapter_bgm_preview_mix_<key12>.wav`
///   on disk (~2 ms, 0 dB diff vs chapter export across all shots).
/// - Standalone path: mixes a 4s-preroll / 2s-postroll padded local window (extended for
///   overlapping BGM crossfades) and slices the exact shot interval so prior-shot God-speech
///   ducking recovery tails and crossfades match export accurately.
pub(crate) fn prepare_shot_audio_preview_wav_cached(
    workspace_dir: &Path,
    project: &ProjectV4,
    shot_id: &str,
    voice_gain: f32,
    bgm_gain: f32,
    cache_keys: &mut BTreeMap<String, String>,
) -> Option<PathBuf> {
    let all_spans = project.computed_shot_spans();
    let span = all_spans.iter().find(|s| s.shot_id == shot_id)?;
    let mix_path = shot_mix_wav_path(workspace_dir, shot_id);
    if !shot_has_any_audible_source(
        workspace_dir,
        project,
        shot_id,
        span.start_frame,
        span.end_frame,
    ) {
        cache_keys.remove(shot_id);
        remove_shot_mix_and_sidecar(&mix_path);
        return None;
    }
    let fps = project.chapter.fps.max(1) as f64;

    if let Some((chap_key, chap_wav)) =
        find_valid_chapter_mix_on_disk(workspace_dir, project, voice_gain, bgm_gain)
    {
        let start_48k = ((span.start_frame as f64) * 48_000.0 / fps).round() as u64;
        let frames_48k =
            (((span.duration_frames.max(1) as f64) / fps).max(0.2) * 48_000.0).round() as usize;
        let expected_frames = frames_48k.max(1);
        let key = format!("chap:{chap_key}:{shot_id}:{start_48k}:{frames_48k}");
        if is_valid_cached_shot_mix_wav(&mix_path, &key, expected_frames) {
            cache_keys.insert(shot_id.to_string(), key);
            return Some(mix_path);
        }
        if slice_wav_range_atomic(&chap_wav, start_48k, expected_frames, &mix_path)
            .unwrap_or(false)
        {
            write_shot_mix_key_sidecar_atomic(&mix_path, &key);
            cache_keys.insert(shot_id.to_string(), key);
            return Some(mix_path);
        }
    }

    let padded =
        collect_padded_shot_window_inputs(workspace_dir, project, shot_id, voice_gain, bgm_gain)?;
    if is_valid_cached_shot_mix_wav(&mix_path, &padded.key, padded.shot_frames_48k) {
        cache_keys.insert(shot_id.to_string(), padded.key);
        return Some(mix_path);
    }

    if !padded.needs_slice {
        let wrote = write_chapter_mix_atomic(
            padded.win_dur_sec.max(0.2),
            &padded.voice_spans,
            &padded.bgm_spans,
            voice_gain,
            bgm_gain,
            &mix_path,
            None,
        )
        .ok()?;
        if wrote {
            write_shot_mix_key_sidecar_atomic(&mix_path, &padded.key);
            cache_keys.insert(shot_id.to_string(), padded.key);
            return Some(mix_path);
        }
        return None;
    }

    let seq = SLICE_TMP_SEQ.fetch_add(1, Ordering::Relaxed);
    let pad_tmp = mix_path.with_file_name(format!(
        ".shot_pad_{shot_id}.tmp.{}.{seq}.wav",
        std::process::id()
    ));
    let built = write_chapter_mix_atomic(
        padded.win_dur_sec.max(0.2),
        &padded.voice_spans,
        &padded.bgm_spans,
        voice_gain,
        bgm_gain,
        &pad_tmp,
        None,
    )
    .unwrap_or(false);
    if !built {
        let _ = fs::remove_file(&pad_tmp);
        return None;
    }
    let sliced = slice_wav_range_atomic(
        &pad_tmp,
        padded.shot_offset_in_win_frames_48k,
        padded.shot_frames_48k,
        &mix_path,
    )
    .unwrap_or(false);
    let _ = fs::remove_file(&pad_tmp);
    if sliced {
        write_shot_mix_key_sidecar_atomic(&mix_path, &padded.key);
        cache_keys.insert(shot_id.to_string(), padded.key);
        Some(mix_path)
    } else {
        None
    }
}
