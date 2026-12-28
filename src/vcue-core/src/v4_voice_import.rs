//! V11/R11 Concurrency-Safe CLI Voice Importer (`vcue import-voice`).
//!
//! Imports one line WAV or an entire directory of WAVs non-destructively:
//! - Validates WAV header and atomically reserves (`create_new`) & copies files OUTSIDE
//!   `WorkspaceLockGuard` so GUI/Web Studio never stalls during voice imports.
//! - Acquires `WorkspaceLockGuard`, reloads the latest on-disk `vcue_project.json` +
//!   `vcue_history.json`, attaches `line.audio` + `audio_text_sha256`, pushes ONE Undo snapshot,
//!   and saves via `save_v4_workspace_pair_unlocked`.

use crate::v4_pipeline_backends::slugify_id;
use crate::v4_workflow::{line_assigned_shot_id, load_v4_workspace, save_v4_workspace_pair_unlocked};
use crate::v4_workspace_merge::WorkspaceLockGuard;
use serde::{Deserialize, Serialize};
use std::collections::BTreeSet;
use std::fs::{self, File, OpenOptions};
use std::io::{self, ErrorKind};
use std::path::{Path, PathBuf};
use vcue_audio::read_wav_header;
use vcue_model::{sha256_bytes, sha256_file, FileRef, ProjectV4};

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

struct StagedVoiceFile {
    line_id: String,
    started_text_sha256: String,
    audio_ref: FileRef,
    duration_ms: u64,
    sample_rate: u32,
    channels: u16,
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

fn stage_voice_file_unlocked(
    root: &Path,
    line_id: &str,
    started_text_sha256: String,
    src_audio: &Path,
    seq_hint: &mut u64,
) -> Result<StagedVoiceFile, String> {
    let (duration_ms, sample_rate, channels) = validate_voice_wav(src_audio)?;
    let lines_dir = root.join("audio/lines");
    fs::create_dir_all(&lines_dir)
        .map_err(|e| format!("create voice directory {}: {e}", lines_dir.display()))?;

    let slug = slugify_id(line_id);
    let (rel_path, dest_abs, mut dest_file) = loop {
        let seq = *seq_hint;
        *seq_hint = seq.saturating_add(1);
        let cand_rel = format!("audio/lines/{slug}_imp_{seq:04}.wav");
        let cand_abs = root.join(&cand_rel);
        match OpenOptions::new().write(true).create_new(true).open(&cand_abs) {
            Ok(f) => break (cand_rel, cand_abs, f),
            Err(e) if e.kind() == ErrorKind::AlreadyExists => continue,
            Err(e) => {
                return Err(format!(
                    "reserve destination voice WAV {}: {e}",
                    cand_abs.display()
                ));
            }
        }
    };

    let copy_res = (|| -> io::Result<()> {
        let mut src_f = File::open(src_audio)?;
        io::copy(&mut src_f, &mut dest_file)?;
        dest_file.sync_data()?;
        Ok(())
    })();
    drop(dest_file);
    if let Err(e) = copy_res {
        let _ = fs::remove_file(&dest_abs);
        return Err(format!(
            "copy voice WAV {} -> {}: {e}",
            src_audio.display(),
            dest_abs.display()
        ));
    }

    let audio_ref = match FileRef::from_file(&dest_abs, &rel_path) {
        Ok(r) => r,
        Err(e) => {
            let _ = fs::remove_file(&dest_abs);
            return Err(format!("hash imported voice WAV {}: {e}", dest_abs.display()));
        }
    };

    Ok(StagedVoiceFile {
        line_id: line_id.to_string(),
        started_text_sha256,
        audio_ref,
        duration_ms,
        sample_rate,
        channels,
    })
}

fn commit_staged_voices_locked(
    root: &Path,
    staged: Vec<StagedVoiceFile>,
    undo_label: String,
    asset_seq_floor: u64,
) -> Result<Vec<VoiceImportItem>, String> {
    let _lock = WorkspaceLockGuard::acquire(root)?;
    let (mut project, mut history) = load_v4_workspace(root)?;
    history.next_asset_seq = history.next_asset_seq.max(asset_seq_floor);
    let pre_snapshot = project.clone();

    let mut items = Vec::with_capacity(staged.len());
    for st in staged {
        let line_snapshot = project
            .line(&st.line_id)
            .cloned()
            .ok_or_else(|| format!("line '{}' not found in project", st.line_id))?;
        if line_snapshot.subtitle_only {
            return Err(format!(
                "line '{}' is subtitle_only and does not accept voice audio",
                line_snapshot.id
            ));
        }
        // Record the text digest captured BEFORE file copy started so concurrent text edits
        // during import honestly mark the newly imported voice as stale for the edited text.
        let text_sha = st.started_text_sha256;
        let shot_id = line_assigned_shot_id(&project, &line_snapshot.id);
        let rel_path = st.audio_ref.path.clone();

        if let Some(line_mut) = project.line_mut(&line_snapshot.id) {
            line_mut.audio = Some(st.audio_ref);
            line_mut.audio_text_sha256 = Some(text_sha);
        }

        items.push(VoiceImportItem {
            line_id: line_snapshot.id,
            shot_id,
            audio_rel_path: rel_path,
            duration_ms: st.duration_ms,
            sample_rate: st.sample_rate,
            channels: st.channels,
        });
    }

    history.push_undo(undo_label, pre_snapshot);
    save_v4_workspace_pair_unlocked(root, &project, &history)?;
    Ok(items)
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

/// Match a `.wav` stem to `(line_id, subtitle_only)`.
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
    let (project, history) = load_v4_workspace(root)?;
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
    let line_canon = line.id.clone();
    let started_text_sha256 = sha256_bytes(line.text.as_bytes());
    if changed_only && is_voice_unchanged(&project, &line_canon, src_audio)? {
        return Ok(None);
    }

    let mut seq_hint = history.next_asset_seq.max(1);
    let staged = stage_voice_file_unlocked(
        root,
        &line_canon,
        started_text_sha256,
        src_audio,
        &mut seq_hint,
    )?;
    let mut items = commit_staged_voices_locked(
        root,
        vec![staged],
        format!("import-voice: {line_canon}"),
        seq_hint,
    )?;
    Ok(items.pop())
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

    let (project, history) = load_v4_workspace(root)?;
    let mut seq_hint = history.next_asset_seq.max(1);
    let (mut staged, mut unchanged_lines, mut skipped_files, mut warnings) =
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
        let started_text_sha256 = project
            .line(&line_id)
            .map(|l| sha256_bytes(l.text.as_bytes()))
            .unwrap_or_default();
        staged.push(stage_voice_file_unlocked(
            root,
            &line_id,
            started_text_sha256,
            path,
            &mut seq_hint,
        )?);
    }

    if staged.is_empty() && unchanged_lines.is_empty() {
        return Err(format!(
            "no matching voice .wav files found in {} ({} wav scanned)",
            audio_dir.display(),
            wav_files.len()
        ));
    }
    let imported = if !staged.is_empty() {
        let count = staged.len();
        commit_staged_voices_locked(
            root,
            staged,
            format!("import-voice batch ({count} lines)"),
            seq_hint,
        )?
    } else {
        Vec::new()
    };

    Ok(VoiceImportSummary { imported, unchanged_lines, skipped_files, warnings })
}
