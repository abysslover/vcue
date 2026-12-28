//! V11 Fast CLI Voice Importer (`vcue import-voice`).
//!
//! Imports one line WAV or an entire directory of WAVs non-destructively:
//! - Validates WAV header via `vcue_audio::read_wav_header`
//! - Copies into `audio/lines/<slug>_imp_{seq:04}.wav` using `allocate_asset_seq()`
//! - Updates `line.audio` and `line.audio_text_sha256`
//! - Skips `subtitle_only` lines and optional `--changed-only` unchanged SHA-256 WAVs
//! - Pushes ONE Undo snapshot and atomically saves ONCE via `save_v4_workspace_pair`

use crate::v4_pipeline_backends::slugify_id;
use crate::v4_workflow::{line_assigned_shot_id, load_v4_workspace, save_v4_workspace_pair};
use serde::{Deserialize, Serialize};
use std::collections::BTreeSet;
use std::fs;
use std::path::{Path, PathBuf};
use vcue_audio::read_wav_header;
use vcue_model::{sha256_bytes, sha256_file, FileRef, ProjectHistoryV4, ProjectV4};

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct VoiceImportItem {
    pub line_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub shot_id: Option<String>,
    pub audio_rel_path: String,
    pub duration_ms: u64,
    pub sample_rate: u32,
    pub channels: u16,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct VoiceImportSummary {
    pub imported: Vec<VoiceImportItem>,
    #[serde(default)]
    pub unchanged_lines: Vec<String>,
    pub skipped_files: Vec<String>,
    pub warnings: Vec<String>,
}

fn validate_voice_wav(src_audio: &Path) -> Result<(u64, u32, u16), String> {
    if !src_audio.is_file() {
        return Err(format!("source voice WAV not found: {}", src_audio.display()));
    }
    let hdr = read_wav_header(src_audio)
        .map_err(|e| format!("invalid voice WAV '{}': {e}", src_audio.display()))?;
    if hdr.sample_rate == 0 || hdr.channels == 0 || hdr.total_frames == 0 {
        return Err(format!("voice WAV '{}' has zero audio frames", src_audio.display()));
    }
    let dur_ms = (hdr.duration_sec() * 1000.0).round().max(1.0) as u64;
    Ok((dur_ms, hdr.sample_rate, hdr.channels))
}

fn allocate_unique_voice_rel(root: &Path, history: &mut ProjectHistoryV4, line_id: &str) -> String {
    let slug = slugify_id(line_id);
    loop {
        let seq = history.allocate_asset_seq();
        let cand = format!("audio/lines/{slug}_imp_{seq:04}.wav");
        if !root.join(&cand).exists() {
            return cand;
        }
    }
}

fn is_voice_unchanged(project: &ProjectV4, line_id: &str, src_audio: &Path) -> Result<bool, String> {
    let line = project
        .line(line_id)
        .ok_or_else(|| format!("line '{line_id}' not found in project"))?;
    let Some(existing) = line.audio.as_ref() else {
        return Ok(false);
    };
    let src_sha = sha256_file(src_audio)
        .map_err(|e| format!("hash source voice WAV '{}': {e}", src_audio.display()))?;
    Ok(existing.sha256 == src_sha)
}

fn import_one_voice_into_loaded(
    root: &Path,
    project: &mut ProjectV4,
    history: &mut ProjectHistoryV4,
    line_id: &str,
    src_audio: &Path,
) -> Result<VoiceImportItem, String> {
    let (duration_ms, sample_rate, channels) = validate_voice_wav(src_audio)?;
    let line_snapshot = project
        .line(line_id)
        .cloned()
        .ok_or_else(|| format!("line '{line_id}' not found in project"))?;
    if line_snapshot.subtitle_only {
        return Err(format!(
            "line '{}' is subtitle_only and does not accept voice audio",
            line_snapshot.id
        ));
    }

    let rel_path = allocate_unique_voice_rel(root, history, &line_snapshot.id);
    let dest_abs = root.join(&rel_path);
    if let Some(parent) = dest_abs.parent() {
        fs::create_dir_all(parent)
            .map_err(|e| format!("create voice directory {}: {e}", parent.display()))?;
    }
    fs::copy(src_audio, &dest_abs).map_err(|e| {
        format!("copy voice WAV {} -> {}: {e}", src_audio.display(), dest_abs.display())
    })?;

    let audio_ref = FileRef::from_file(&dest_abs, &rel_path)
        .map_err(|e| format!("hash imported voice WAV {}: {e}", dest_abs.display()))?;
    let text_sha = sha256_bytes(line_snapshot.text.as_bytes());
    let shot_id = line_assigned_shot_id(project, &line_snapshot.id);

    if let Some(line_mut) = project.line_mut(&line_snapshot.id) {
        line_mut.audio = Some(audio_ref);
        line_mut.audio_text_sha256 = Some(text_sha);
    }

    Ok(VoiceImportItem {
        line_id: line_snapshot.id,
        shot_id,
        audio_rel_path: rel_path,
        duration_ms,
        sample_rate,
        channels,
    })
}

fn voiced_line_ids_for_shot(project: &ProjectV4, shot_id: &str) -> Vec<String> {
    let Some(shot) = project.shot(shot_id) else {
        return Vec::new();
    };
    shot.lines
        .iter()
        .filter_map(|lr| {
            let line = project.line(&lr.line_id)?;
            (!line.subtitle_only).then(|| line.id.clone())
        })
        .collect()
}

fn find_shot_by_stem<'a>(project: &'a ProjectV4, stem: &str) -> Option<&'a vcue_model::Shot> {
    let stem_slug = slugify_id(stem);
    project.shot(stem).or_else(|| {
        project
            .shots
            .iter()
            .find(|s| s.id.eq_ignore_ascii_case(stem) || slugify_id(&s.id) == stem_slug)
    })
}

/// Match a `.wav` stem to `(line_id, subtitle_only)`:
/// 1. Exact stem match to `line.id` (case-insensitive fallback)
/// 2. Exact stem match to `<shot_id>` when that shot has exactly 1 non-`subtitle_only` line
/// 3. Stem match `<shot_id>_01` / `<shot_id>_02` (or slugified) for multi-line shots
fn match_line_id_for_stem(project: &ProjectV4, stem: &str) -> Option<(String, bool)> {
    if let Some(line) = project.line(stem).or_else(|| {
        project.lines.iter().find(|l| l.id.eq_ignore_ascii_case(stem))
    }) {
        return Some((line.id.clone(), line.subtitle_only));
    }

    if let Some(shot) = find_shot_by_stem(project, stem) {
        let voiced = voiced_line_ids_for_shot(project, &shot.id);
        return (voiced.len() == 1).then(|| (voiced[0].clone(), false));
    }

    if let Some((prefix, idx_str)) = stem.rsplit_once('_') {
        if !idx_str.is_empty() && idx_str.bytes().all(|b| b.is_ascii_digit()) {
            if let Ok(one_based) = idx_str.parse::<usize>() {
                if one_based >= 1 {
                    if let Some(shot) = find_shot_by_stem(project, prefix) {
                        let voiced = voiced_line_ids_for_shot(project, &shot.id);
                        if let Some(lid) = voiced.get(one_based - 1) {
                            return Some((lid.clone(), false));
                        }
                    }
                }
            }
        }
    }

    None
}

/// Import a single WAV voice file for `line_id` with optional `--changed-only` skip.
pub fn import_voice_for_line(
    root: &Path,
    line_id: &str,
    src_audio: &Path,
    changed_only: bool,
) -> Result<Option<VoiceImportItem>, String> {
    let (mut project, mut history) = load_v4_workspace(root)?;
    let _ = validate_voice_wav(src_audio)?;
    let line = project
        .line(line_id)
        .ok_or_else(|| format!("line '{line_id}' not found in project"))?;
    if line.subtitle_only {
        return Err(format!(
            "line '{}' is subtitle_only and does not accept voice audio",
            line.id
        ));
    }
    if changed_only && is_voice_unchanged(&project, line_id, src_audio)? {
        return Ok(None);
    }

    let pre_snapshot = project.clone();
    let item = import_one_voice_into_loaded(root, &mut project, &mut history, line_id, src_audio)?;
    history.push_undo(format!("import-voice: {}", item.line_id), pre_snapshot);
    save_v4_workspace_pair(root, &project, &history)?;
    Ok(Some(item))
}

/// Bulk-import WAV voice files from `audio_dir`, matching `<line_id>.wav`, `<shot_id>.wav`,
/// or `<shot_id>_01.wav` / `<shot_id>_02.wav`, skipping `subtitle_only` lines and unchanged WAVs.
pub fn import_voices_from_dir(
    root: &Path,
    audio_dir: &Path,
    changed_only: bool,
) -> Result<VoiceImportSummary, String> {
    if !audio_dir.is_dir() {
        return Err(format!("voice import directory not found: {}", audio_dir.display()));
    }
    let mut wav_files: Vec<PathBuf> = fs::read_dir(audio_dir)
        .map_err(|e| format!("read directory {}: {e}", audio_dir.display()))?
        .flatten()
        .map(|e| e.path())
        .filter(|p| {
            p.is_file()
                && p.extension()
                    .and_then(|e| e.to_str())
                    .is_some_and(|e| e.eq_ignore_ascii_case("wav"))
        })
        .collect();
    wav_files.sort();

    let (mut project, mut history) = load_v4_workspace(root)?;
    let pre_snapshot = project.clone();
    let (mut imported, mut unchanged_lines, mut skipped_files, mut warnings) =
        (Vec::new(), Vec::new(), Vec::new(), Vec::new());
    let mut matched_lines = BTreeSet::new();

    for path in &wav_files {
        let file_name = path.file_name().and_then(|n| n.to_str()).unwrap_or_default().to_string();
        let Some((line_id, is_sub_only)) = path
            .file_stem()
            .and_then(|s| s.to_str())
            .and_then(|stem| match_line_id_for_stem(&project, stem))
        else {
            skipped_files.push(file_name);
            continue;
        };
        if is_sub_only {
            skipped_files.push(file_name);
            warnings.push(format!("skipped subtitle_only line '{line_id}'"));
            continue;
        }
        if !matched_lines.insert(line_id.clone()) {
            skipped_files.push(file_name);
            warnings.push(format!("duplicate WAV match for line '{line_id}' skipped"));
            continue;
        }
        let _ = validate_voice_wav(path)?;
        if changed_only && is_voice_unchanged(&project, &line_id, path)? {
            unchanged_lines.push(line_id);
            continue;
        }
        imported.push(import_one_voice_into_loaded(root, &mut project, &mut history, &line_id, path)?);
    }

    if imported.is_empty() && unchanged_lines.is_empty() {
        return Err(format!(
            "no matching voice .wav files found in {} ({} wav scanned)",
            audio_dir.display(),
            wav_files.len()
        ));
    }
    if !imported.is_empty() {
        history.push_undo(format!("import-voice batch ({} lines)", imported.len()), pre_snapshot);
        save_v4_workspace_pair(root, &project, &history)?;
    }

    Ok(VoiceImportSummary { imported, unchanged_lines, skipped_files, warnings })
}
