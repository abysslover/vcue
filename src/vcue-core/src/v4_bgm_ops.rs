//! V-BGM1 & V-BGM2 core operations:
//! - Non-destructive Chapter BGM candidate import and selection (with Undo snapshots)
//! - Speaker-driven automatic God-speech BGM mute window calculation

use crate::v4_workflow::resolve_workspace_path;
use std::fs::{self, File};
use std::io::Read;
use std::path::{Path, PathBuf};
use vcue_audio::{read_wav_header, BgmMixSpan, BgmMuteWindow};
use vcue_model::{
    is_mock_asset_path, sha256_file, BgmCandidate, FileRef, ProjectHistoryV4, ProjectV4,
};

pub const GOD_BGM_FADE_OUT_MS: u32 = 350;
pub const GOD_BGM_FADE_IN_MS: u32 = 500;
pub const DEFAULT_CHAPTER_BGM_GAIN_DB: f32 = -6.0;
pub const DEFAULT_CHAPTER_BGM_DUCK_DB: f32 = -12.0;

fn validate_bgm_audio_file(path: &Path) -> Result<(&'static str, Option<u32>), String> {
    if !path.is_file() {
        return Err(format!("BGM audio file not found: {}", path.display()));
    }
    let meta = fs::metadata(path)
        .map_err(|e| format!("failed to stat BGM audio '{}': {e}", path.display()))?;
    if meta.len() == 0 {
        return Err(format!("BGM audio file is empty: {}", path.display()));
    }

    let ext_lower = path
        .extension()
        .and_then(|s| s.to_str())
        .map(|s| s.to_ascii_lowercase())
        .unwrap_or_default();

    let mut hdr = [0u8; 16];
    let n = {
        let mut f = File::open(path)
            .map_err(|e| format!("failed to open BGM audio '{}': {e}", path.display()))?;
        f.read(&mut hdr)
            .map_err(|e| format!("failed to read BGM audio header '{}': {e}", path.display()))?
    };

    let is_wav_magic = n >= 12 && &hdr[..4] == b"RIFF" && &hdr[8..12] == b"WAVE";
    if ext_lower == "wav" || is_wav_magic {
        let wav_hdr = read_wav_header(path)
            .map_err(|e| format!("invalid WAV BGM file '{}': {e}", path.display()))?;
        if wav_hdr.sample_rate == 0 || wav_hdr.channels == 0 || wav_hdr.total_frames == 0 {
            return Err(format!(
                "WAV BGM file '{}' has zero audio frames",
                path.display()
            ));
        }
        let dur_sec = wav_hdr.duration_sec().round().max(1.0) as u32;
        return Ok(("wav", Some(dur_sec)));
    }

    if n >= 4 && &hdr[..4] == b"fLaC" {
        return Ok(("flac", None));
    }
    if n >= 4 && &hdr[..4] == b"OggS" {
        return Ok(("ogg", None));
    }
    if (n >= 3 && &hdr[..3] == b"ID3")
        || (n >= 2 && hdr[0] == 0xFF && (hdr[1] & 0xE0) == 0xE0)
    {
        return Ok(("mp3", None));
    }
    if n >= 8 && &hdr[4..8] == b"ftyp" && matches!(ext_lower.as_str(), "m4a" | "aac" | "mp4") {
        return Ok(("m4a", None));
    }

    Err(format!(
        "unsupported or invalid BGM audio file '{}': expected valid WAV (or FLAC/OGG/MP3/M4A)",
        path.display()
    ))
}

/// Imports a Chapter BGM candidate non-destructively:
/// - Validates the source audio (uses `read_wav_header` for WAV; rejects empty/non-audio files).
/// - Allocates a unique non-overwriting path under `audio/bgm/bgm_cand_{seq:04}.wav` via
///   `history.allocate_asset_seq()`.
/// - Copies without ever deleting or overwriting existing files.
/// - Appends to `project.chapter.bgm_candidates` and pushes an Undo snapshot.
#[allow(clippy::too_many_arguments)]
pub fn import_chapter_bgm_candidate(
    workspace_dir: &Path,
    project: &mut ProjectV4,
    history: &mut ProjectHistoryV4,
    src_audio: &Path,
    label: &str,
    seed: u64,
    prompt: &str,
    structure: &str,
    duration_sec: u32,
) -> Result<BgmCandidate, String> {
    let (ext, probed_dur_sec) = validate_bgm_audio_file(src_audio)?;

    let (cand_id, rel_path, dest_abs) = loop {
        let seq = history.allocate_asset_seq();
        let cid = format!("bgm_cand_{seq:04}");
        let rel = format!("audio/bgm/{cid}.{ext}");
        let abs = workspace_dir.join(&rel);
        let id_taken = project
            .chapter
            .bgm_candidates
            .iter()
            .any(|c| c.id == cid);
        if !id_taken && !abs.exists() {
            break (cid, rel, abs);
        }
    };

    if let Some(parent) = dest_abs.parent() {
        fs::create_dir_all(parent)
            .map_err(|e| format!("create BGM candidate dir '{}': {e}", parent.display()))?;
    }
    fs::copy(src_audio, &dest_abs).map_err(|e| {
        format!(
            "copy BGM candidate '{}' -> '{}': {e}",
            src_audio.display(),
            dest_abs.display()
        )
    })?;

    let fref = FileRef::from_file(&dest_abs, rel_path)
        .map_err(|e| format!("hash BGM candidate '{}': {e}", dest_abs.display()))?;

    let clean_label = {
        let trimmed = label.trim().replace('\u{00B7}', " ");
        if trimmed.is_empty() {
            format!("BGM Draft #{}", project.chapter.bgm_candidates.len() + 1)
        } else {
            trimmed
        }
    };
    let clean_prompt = prompt.trim().replace('\u{00B7}', " ");
    let clean_structure = structure.trim().replace('\u{00B7}', " ");
    let resolved_dur = if duration_sec > 0 {
        duration_sec
    } else {
        probed_dur_sec.unwrap_or(0)
    };

    let candidate = BgmCandidate {
        id: cand_id,
        label: clean_label.clone(),
        audio: fref,
        seed,
        prompt: clean_prompt,
        structure: clean_structure,
        duration_sec: resolved_dur,
        recipe: None,
    };

    let pre_snapshot = project.clone();
    project.chapter.bgm_candidates.push(candidate.clone());
    history.push_undo(format!("BGM 후보 추가 ({clean_label})"), pre_snapshot);
    Ok(candidate)
}

/// Selects an existing Chapter BGM candidate by ID without deleting or modifying any
/// other candidates, and pushes an Undo snapshot.
pub fn select_chapter_bgm_candidate(
    project: &mut ProjectV4,
    history: &mut ProjectHistoryV4,
    candidate_id: &str,
) -> Result<(), String> {
    let cid = candidate_id.trim();
    if cid.is_empty() {
        return Err("candidate_id must not be empty".to_string());
    }
    if project.chapter.bgm_candidate(cid).is_none() {
        return Err(format!("unknown chapter BGM candidate '{cid}'"));
    }

    let pre_snapshot = project.clone();
    project.chapter.selected_bgm_candidate_id = Some(cid.to_string());
    history.push_undo(format!("BGM 후보 선택 ({cid})"), pre_snapshot);
    Ok(())
}

/// Returns `true` when `speaker` denotes God's voice (case-insensitive, trimmed,
/// supporting Korean & English names and suffixed variants like `"god_voice"` or
/// `"하나님(목소리)"`).
pub fn is_god_speaker(speaker: &str) -> bool {
    let norm = speaker.trim().to_ascii_lowercase();
    if norm.is_empty() {
        return false;
    }

    for ko in ["하나님", "여호와", "주님"] {
        if norm.starts_with(ko) {
            return true;
        }
    }

    for en in ["god", "yahweh", "jehovah", "lord", "the lord"] {
        if norm == en {
            return true;
        }
        if let Some(rest) = norm.strip_prefix(en) {
            if let Some(first) = rest.chars().next() {
                if !first.is_ascii_alphanumeric() {
                    return true;
                }
            }
        }
    }

    false
}

/// Computes deterministic BGM digital silence windows for God's speech across the chapter's
/// exported shot spans `(shot_id, shot_start_frame, shot_end_frame)`:
/// - If any line assigned to a shot has `is_god_speaker(&line.speaker)`:
///   - Mute begins at the earliest God line start frame in that shot (`shot_start_frame + min_offset`)
///     with `fade_out_ms = 350` ending right at mute start.
///   - Remains muted through the end of the shot and merges seamlessly across consecutive
///     God-speech shots.
///   - Ends precisely when the next shot with NO God speech begins, with `fade_in_ms = 500`
///     starting at that non-God shot boundary.
pub fn compute_god_bgm_mute_windows(
    project: &ProjectV4,
    exported_shot_spans: &[(String, u32, u32)],
    fps: u32,
) -> Vec<BgmMuteWindow> {
    let fps_f = fps.max(1) as f64;
    let mut windows = Vec::new();
    let mut active_range: Option<(u32, u32)> = None;

    let frames_to_ms = |f: u32| -> u64 { ((f as f64) * 1000.0 / fps_f).round() as u64 };

    for (shot_id, raw_start, raw_end) in exported_shot_spans {
        let start_f = *raw_start;
        let end_f = (*raw_end).max(start_f);
        let shot_dur = end_f.saturating_sub(start_f);

        let min_god_offset = project.shot(shot_id).and_then(|shot| {
            shot.lines
                .iter()
                .filter(|lr| {
                    project
                        .line(&lr.line_id)
                        .is_some_and(|l| is_god_speaker(&l.speaker))
                })
                .map(|lr| lr.offset_frames.min(shot_dur))
                .min()
        });

        if let Some(god_off) = min_god_offset {
            match active_range {
                Some((_, ref mut cur_end)) => {
                    *cur_end = (*cur_end).max(end_f);
                }
                None => {
                    let mute_start = start_f.saturating_add(god_off).min(end_f);
                    active_range = Some((mute_start, end_f));
                }
            }
        } else if let Some((ms_f, me_f)) = active_range.take() {
            let final_end_f = me_f.max(start_f);
            if final_end_f > ms_f {
                windows.push(BgmMuteWindow {
                    start_ms: frames_to_ms(ms_f),
                    end_ms: frames_to_ms(final_end_f),
                    fade_out_ms: GOD_BGM_FADE_OUT_MS,
                    fade_in_ms: GOD_BGM_FADE_IN_MS,
                });
            }
        }
    }

    if let Some((ms_f, me_f)) = active_range.take() {
        if me_f > ms_f {
            windows.push(BgmMuteWindow {
                start_ms: frames_to_ms(ms_f),
                end_ms: frames_to_ms(me_f),
                fade_out_ms: GOD_BGM_FADE_OUT_MS,
                fade_in_ms: GOD_BGM_FADE_IN_MS,
            });
        }
    }

    windows
}

/// Returns true when a `BgmCandidate` references a mock/synthetic asset or recipe.
pub fn is_bgm_candidate_mock(cand: &BgmCandidate) -> bool {
    if cand.id.to_ascii_lowercase().contains("_mock_") || is_mock_asset_path(&cand.audio.path) {
        return true;
    }
    cand.recipe
        .as_ref()
        .map(|r| {
            let e = r.engine.to_ascii_lowercase();
            let w = r.workflow_sha.to_ascii_lowercase();
            e.contains("mock")
                || e.contains("synthetic")
                || w.contains("mock")
                || w.contains("synthetic")
        })
        .unwrap_or(false)
}

/// Validates the chapter's `selected_bgm_candidate()` on disk (existence, SHA-256, and
/// mock-provenance detection) for chapter export.
pub(crate) fn validate_selected_bgm_candidate_for_export(
    root: &Path,
    project: &ProjectV4,
    block_mock: bool,
) -> Result<Option<(PathBuf, bool)>, String> {
    let Some(cand) = project.chapter.selected_bgm_candidate() else {
        return Ok(None);
    };
    let audio_abs = resolve_workspace_path(root, &cand.audio.path);
    if !audio_abs.is_file() {
        return Err(format!(
            "selected bgm_candidate '{}' audio missing: {}",
            cand.id,
            audio_abs.display()
        ));
    }
    let actual_sha = sha256_file(&audio_abs).map_err(|e| {
        format!(
            "failed to compute SHA-256 for BGM 후보 ({}): {e}",
            audio_abs.display()
        )
    })?;
    if actual_sha != cand.audio.sha256 {
        return Err(format!(
            "BGM 후보 파일 무결성(SHA-256) 불일치: '{}' (expected={}, actual={actual_sha})",
            cand.audio.path, cand.audio.sha256
        ));
    }
    let is_mock = is_bgm_candidate_mock(cand);
    if is_mock && block_mock {
        return Err(format!(
            "최종본 내보내기 차단: 목업(합성) 산출물(영상/음성/BGM 또는 파생 테이크)이 포함되어 있습니다 (초안 시사용 내보내기를 사용하세요): bgm_candidate='{}', audio='{}'",
            cand.id, cand.audio.path
        ));
    }
    Ok(Some((audio_abs, is_mock)))
}

/// Builds a full-chapter seamlessly looping `BgmMixSpan` for the selected BGM candidate
/// with automatic voice ducking and God-speech mute windows.
pub(crate) fn build_selected_bgm_mix_span(
    audio_abs: PathBuf,
    total_duration_sec: f64,
    mute_windows: Vec<BgmMuteWindow>,
) -> BgmMixSpan {
    BgmMixSpan {
        audio_path: audio_abs,
        start_sec: 0.0,
        end_sec: total_duration_sec,
        source_in_ms: 0,
        gain_db: DEFAULT_CHAPTER_BGM_GAIN_DB,
        duck_db: DEFAULT_CHAPTER_BGM_DUCK_DB,
        fade_in_ms: 250,
        fade_out_ms: 500,
        loop_audio: true,
        mute_windows,
    }
}
