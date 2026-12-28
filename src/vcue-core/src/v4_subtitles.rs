//! Deterministic UTF-8 `.srt` subtitle builder and atomic exporter for `ProjectV4`.
//! Includes both voiced dialogue lines and `subtitle_only` captions with exact `line.text`
//! preserved letter-by-letter at `offset_frames` (`at_frame`) timestamps.

use crate::v4_export_part::select_spans_for_part;
use crate::v4_workflow::line_audio_duration_frames;
use std::fs::{self, File};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};
use vcue_model::{Line, ProjectV4};

fn frames_to_ms(frames: u32, fps: f64) -> u64 {
    ((frames as f64) * 1000.0 / fps).round().max(0.0) as u64
}

fn format_srt_timestamp(ms: u64) -> String {
    let hours = ms / 3_600_000;
    let rem = ms % 3_600_000;
    let minutes = rem / 60_000;
    let rem = rem % 60_000;
    let seconds = rem / 1_000;
    let millis = rem % 1_000;
    format!("{hours:02}:{minutes:02}:{seconds:02},{millis:03}")
}

fn build_chapter_srt_with_count(
    root: &Path,
    project: &ProjectV4,
    spans: &[(String, u32, u32)],
) -> (String, usize) {
    let fps_u32 = project.chapter.fps.max(1);
    let fps = fps_u32 as f64;
    let mut out = String::new();
    let mut cue_index = 0usize;

    for (shot_id, export_start_frame, out_shot_frames) in spans {
        if *out_shot_frames == 0 {
            continue;
        }
        let Some(shot) = project.shot(shot_id) else {
            continue;
        };
        let mut items: Vec<(u32, usize, &Line)> = shot
            .lines
            .iter()
            .enumerate()
            .filter_map(|(orig_idx, lr)| {
                let line = project.line(&lr.line_id)?;
                (!line.text.trim().is_empty()).then_some((lr.offset_frames, orig_idx, line))
            })
            .collect();
        if items.is_empty() {
            continue;
        }
        items.sort_by_key(|&(off, orig_idx, _)| (off, orig_idx));

        let shot_end = export_start_frame.saturating_add(*out_shot_frames);

        for (i, &(offset_frames, _, line)) in items.iter().enumerate() {
            let clamped_off = offset_frames.min(out_shot_frames.saturating_sub(1));
            let start_f = export_start_frame.saturating_add(clamped_off);
            let next_offset = items[i + 1..]
                .iter()
                .find(|&&(no, _, _)| no > offset_frames)
                .map(|&(no, _, _)| no);
            let cap = match next_offset {
                Some(no) => export_start_frame
                    .saturating_add(no.min(*out_shot_frames))
                    .max(start_f),
                None => shot_end,
            };
            let end_f = if !line.subtitle_only {
                match line_audio_duration_frames(root, line, fps_u32) {
                    Some(wav_dur) => start_f.saturating_add(wav_dur).min(cap),
                    None => cap,
                }
            } else {
                cap
            };

            let start_ms = frames_to_ms(start_f, fps);
            let end_ms = frames_to_ms(end_f, fps).max(start_ms.saturating_add(1));

            cue_index += 1;
            out.push_str(&format!(
                "{cue_index}\n{} --> {}\n{}\n\n",
                format_srt_timestamp(start_ms),
                format_srt_timestamp(end_ms),
                line.text
            ));
        }
    }

    (out, cue_index)
}

/// Build a deterministic UTF-8 `.srt` subtitle document for `spans`
/// (`(shot_id, export_start_frame, out_shot_frames)`), including both voiced lines and
/// `subtitle_only` captions with exact `line.text` preserved letter-by-letter.
pub fn build_chapter_srt_string(
    root: &Path,
    project: &ProjectV4,
    spans: &[(String, u32, u32)],
) -> String {
    build_chapter_srt_with_count(root, project, spans).0
}

fn build_unique_temp_srt_path(out_srt: &Path) -> PathBuf {
    let fname = out_srt
        .file_name()
        .and_then(|s| s.to_str())
        .filter(|s| !s.is_empty())
        .unwrap_or("subtitles.srt");
    let pid = std::process::id();
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    let mut seq = 0u32;
    loop {
        let name = if seq == 0 {
            format!(".{fname}.vcue_tmp.{pid}.{nanos}.tmp")
        } else {
            format!(".{fname}.vcue_tmp.{pid}.{nanos}.{seq}.tmp")
        };
        let candidate = out_srt.with_file_name(name);
        if !candidate.exists() {
            return candidate;
        }
        seq = seq.saturating_add(1);
    }
}

/// Atomically write UTF-8 SRT bytes via a sibling temp file + `sync_all` + `fs::rename`.
pub(crate) fn write_srt_atomic(out_srt: &Path, srt_content: &str) -> Result<(), String> {
    if let Some(parent) = out_srt.parent() {
        if !parent.as_os_str().is_empty() {
            fs::create_dir_all(parent)
                .map_err(|e| format!("create subtitle dir {}: {e}", parent.display()))?;
        }
    }
    let tmp = build_unique_temp_srt_path(out_srt);
    let mut f = File::create(&tmp)
        .map_err(|e| format!("create temp srt {}: {e}", tmp.display()))?;
    if let Err(e) = f
        .write_all(srt_content.as_bytes())
        .and_then(|()| f.sync_all())
    {
        let _ = fs::remove_file(&tmp);
        return Err(format!("write temp srt {}: {e}", tmp.display()));
    }
    drop(f);
    if let Err(e) = fs::rename(&tmp, out_srt) {
        let _ = fs::remove_file(&tmp);
        return Err(format!(
            "atomic rename {} -> {} failed: {e}",
            tmp.display(),
            out_srt.display()
        ));
    }
    Ok(())
}

/// Export all chapter voiced + `subtitle_only` lines to a deterministic UTF-8 `.srt` file
/// via atomic sibling temp write + rename, returning the number of cues written.
pub fn export_v4_subtitles_srt(
    root: &Path,
    project: &ProjectV4,
    out_srt: &Path,
) -> Result<usize, String> {
    export_v4_subtitles_srt_for_part(root, project, out_srt, None)
}

/// Export voiced + `subtitle_only` lines for the whole chapter (`part_filter = None`) or a
/// single Part (`part_filter = Some(...)`), shifting `.srt` timestamps to start at `00:00:00,000`.
pub fn export_v4_subtitles_srt_for_part(
    root: &Path,
    project: &ProjectV4,
    out_srt: &Path,
    part_filter: Option<&str>,
) -> Result<usize, String> {
    project
        .validate()
        .map_err(|e| format!("cannot export subtitles for invalid project: {e}"))?;
    let selected = select_spans_for_part(project, part_filter)?;
    let mut cursor = 0u32;
    let mut spans = Vec::with_capacity(selected.len());
    for s in selected {
        spans.push((s.shot_id, cursor, s.duration_frames));
        cursor = cursor.saturating_add(s.duration_frames);
    }
    let (srt, count) = build_chapter_srt_with_count(root, project, &spans);
    write_srt_atomic(out_srt, &srt)?;
    Ok(count)
}
