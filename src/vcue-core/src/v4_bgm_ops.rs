//! V-BGM1 & V-BGM2 core operations:
//! - Non-destructive Chapter BGM candidate import and selection (with Undo snapshots)
//! - Speaker-driven automatic God-speech BGM mute window calculation

use crate::v4_bgm_duck::{resolve_bgm_plan_mix_and_dips, BgmDipInput};
use crate::v4_bgm_validate::validate_bgm_audio_file;
use crate::v4_workflow::{line_audio_duration_frames, resolve_workspace_path};
use serde::{Deserialize, Serialize};
use std::collections::BTreeSet;
use std::fs;
use std::path::{Path, PathBuf};
use vcue_audio::{read_wav_header, BgmMixSpan, BgmMuteWindow};
use vcue_model::{
    is_mock_asset_path, sha256_file, BgmCandidate, BgmRegion, ComputedShotSpan, FileRef,
    ProjectHistoryV4, ProjectV4, ShotAnchor,
};

pub const GOD_BGM_FADE_OUT_MS: u32 = 350;
pub const GOD_BGM_FADE_IN_MS: u32 = 500;
pub const DEFAULT_CHAPTER_BGM_GAIN_DB: f32 = -6.0;
pub const DEFAULT_CHAPTER_BGM_DUCK_DB: f32 = -12.0;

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

/// Renames an existing Chapter BGM candidate label, validating non-empty after trim,
/// stripping forbidden `U+00B7` middle dots, and pushing an Undo snapshot.
pub fn rename_chapter_bgm_candidate(
    project: &mut ProjectV4,
    history: &mut ProjectHistoryV4,
    candidate_id: &str,
    new_label: &str,
) -> Result<String, String> {
    let cid = candidate_id.trim();
    if cid.is_empty() {
        return Err("candidate_id must not be empty".to_string());
    }
    let clean_label = new_label.replace('\u{00B7}', " ").trim().to_string();
    if clean_label.is_empty() {
        return Err("new BGM candidate label must not be empty".to_string());
    }
    let Some(idx) = project
        .chapter
        .bgm_candidates
        .iter()
        .position(|c| c.id == cid)
    else {
        return Err(format!("unknown chapter BGM candidate '{cid}'"));
    };

    let pre_snapshot = project.clone();
    project.chapter.bgm_candidates[idx].label = clean_label.clone();
    history.push_undo(
        format!("BGM 후보 이름 변경 ({cid} -> {clean_label})"),
        pre_snapshot,
    );
    Ok(clean_label)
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
/// - Without explicit `bgm_regions` (single chapter BGM): mute begins at the earliest God line
///   start frame (`fade_out_ms = 350`), holds across consecutive God shots, and ends when the
///   next non-God shot begins (`fade_in_ms = 500`).
/// - With explicit `bgm_regions`: if a piece explicitly starts inside a God-speech shot AFTER
///   God's spoken words, the piece wins over extending mute to the next shot boundary; only
///   God's words (with `350 ms` fade-out before) stay at exact digital `0.0`.
pub fn compute_god_bgm_mute_windows(
    project: &ProjectV4,
    exported_shot_spans: &[(String, u32, u32)],
    fps: u32,
) -> Vec<BgmMuteWindow> {
    compute_god_bgm_mute_windows_with_root(None, project, exported_shot_spans, fps)
}

/// Workspace-aware variant of [`compute_god_bgm_mute_windows`] that reads God line WAV durations
/// when `root` is provided so explicit pieces starting inside a God-speech shot never overlap
/// God's actual spoken words.
pub fn compute_god_bgm_mute_windows_with_root(
    root: Option<&Path>,
    project: &ProjectV4,
    exported_shot_spans: &[(String, u32, u32)],
    fps: u32,
) -> Vec<BgmMuteWindow> {
    let fps_f = fps.max(1) as f64;
    let mut windows = Vec::new();
    let mut active_range: Option<(u32, u32)> = None;
    let frames_to_ms = |f: u32| -> u64 { ((f as f64) * 1000.0 / fps_f).round() as u64 };

    let piece_starts: Vec<u32> = project
        .chapter
        .bgm_regions
        .iter()
        .filter_map(|r| {
            let (_, s_base, s_end) = exported_shot_spans
                .iter()
                .find(|(sid, _, _)| sid == &r.start.shot_id)?;
            let dur = s_end.saturating_sub(*s_base);
            Some(s_base.saturating_add(r.start.offset_frames.min(dur)))
        })
        .collect();

    for (shot_id, raw_start, raw_end) in exported_shot_spans {
        let start_f = *raw_start;
        let end_f = (*raw_end).max(start_f);
        let shot_dur = end_f.saturating_sub(start_f);

        let god_lines: Vec<(&vcue_model::ShotLineRef, &vcue_model::Line)> = project
            .shot(shot_id)
            .map(|shot| {
                shot.lines
                    .iter()
                    .filter_map(|lr| {
                        let line = project.line(&lr.line_id)?;
                        (!line.subtitle_only && is_god_speaker(&line.speaker)).then_some((lr, line))
                    })
                    .collect()
            })
            .unwrap_or_default();

        if let Some(god_off) = god_lines.iter().map(|(lr, _)| lr.offset_frames.min(shot_dur)).min() {
            let god_start_f = start_f.saturating_add(god_off).min(end_f);
            let piece_resume_f = piece_starts
                .iter()
                .copied()
                .filter(|&ps| ps > god_start_f && ps < end_f)
                .min();

            if let Some(piece_s) = piece_resume_f {
                let mut all_have_wav = root.is_some();
                let mut max_word_end = god_start_f;
                if let Some(r) = root {
                    for (lr, line) in &god_lines {
                        if let Some(dur_f) = line_audio_duration_frames(r, line, fps) {
                            let le = start_f
                                .saturating_add(lr.offset_frames.min(shot_dur))
                                .saturating_add(dur_f)
                                .min(end_f);
                            max_word_end = max_word_end.max(le);
                        } else {
                            all_have_wav = false;
                        }
                    }
                }
                let mute_end_f = if all_have_wav {
                    max_word_end.min(end_f)
                } else {
                    piece_s
                };
                let (ms_f, me_f) = match active_range.take() {
                    Some((prev_s, prev_e)) => (prev_s, prev_e.max(mute_end_f)),
                    None => (god_start_f, mute_end_f),
                };
                if me_f > ms_f {
                    windows.push(BgmMuteWindow::hard_mute(
                        frames_to_ms(ms_f),
                        frames_to_ms(me_f),
                        GOD_BGM_FADE_OUT_MS,
                        if me_f <= piece_s { 0 } else { GOD_BGM_FADE_IN_MS },
                    ));
                }
            } else {
                match active_range {
                    Some((_, ref mut cur_end)) => *cur_end = (*cur_end).max(end_f),
                    None => active_range = Some((god_start_f, end_f)),
                }
            }
        } else if let Some((ms_f, me_f)) = active_range.take() {
            let final_end_f = me_f.max(start_f);
            if final_end_f > ms_f {
                windows.push(BgmMuteWindow::hard_mute(
                    frames_to_ms(ms_f),
                    frames_to_ms(final_end_f),
                    GOD_BGM_FADE_OUT_MS,
                    GOD_BGM_FADE_IN_MS,
                ));
            }
        }
    }

    if let Some((ms_f, me_f)) = active_range.take() {
        if me_f > ms_f {
            windows.push(BgmMuteWindow::hard_mute(
                frames_to_ms(ms_f),
                frames_to_ms(me_f),
                GOD_BGM_FADE_OUT_MS,
                GOD_BGM_FADE_IN_MS,
            ));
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
/// with automatic voice ducking and God-speech mute/duck windows.
pub(crate) fn build_selected_bgm_mix_span(
    audio_abs: PathBuf,
    total_duration_sec: f64,
    duck_db: f32,
    mute_windows: Vec<BgmMuteWindow>,
) -> BgmMixSpan {
    BgmMixSpan {
        audio_path: audio_abs,
        start_sec: 0.0,
        end_sec: total_duration_sec,
        source_in_ms: 0,
        source_out_ms: None,
        gain_db: DEFAULT_CHAPTER_BGM_GAIN_DB,
        duck_db,
        fade_in_ms: 250,
        fade_out_ms: 500,
        loop_audio: true,
        mute_windows,
    }
}

fn default_piece_fade_ms() -> u32 {
    1000
}

fn default_piece_duck_db() -> f32 {
    DEFAULT_CHAPTER_BGM_DUCK_DB
}

/// Input descriptor for a single shot-anchored BGM piece in a multi-piece BGM plan JSON.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct BgmPieceInput {
    pub id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub candidate_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub audio_path: Option<String>,
    pub start: ShotAnchor,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub end: Option<ShotAnchor>,
    #[serde(default)]
    pub source_in_ms: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source_out_ms: Option<u64>,
    #[serde(default = "default_piece_fade_ms")]
    pub fade_in_ms: u32,
    #[serde(default = "default_piece_fade_ms")]
    pub fade_out_ms: u32,
    #[serde(default)]
    pub gain_db: f32,
    #[serde(default = "default_piece_duck_db")]
    pub duck_db: f32,
}

/// Multi-piece BGM plan JSON accepting either:
/// - `{ "main_candidate_id"?: "...", "regions": [BgmPieceInput, ...] }`
/// - `[BgmPieceInput, ...]`
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum BgmPlanFile {
    PlanObject {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        main_candidate_id: Option<String>,
        #[serde(default)]
        regions: Vec<BgmPieceInput>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        under_god_db: Option<f32>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        under_talk_db: Option<f32>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        god_fade_down_ms: Option<u32>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        god_fade_up_ms: Option<u32>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        min_gap_to_raise_ms: Option<u32>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        quiet_lift_max_db: Option<f32>,
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        dips: Vec<BgmDipInput>,
    },
    RegionsArray(Vec<BgmPieceInput>),
}

impl BgmPlanFile {
    pub fn main_candidate_id(&self) -> Option<&str> {
        match self {
            Self::PlanObject {
                main_candidate_id, ..
            } => main_candidate_id
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty()),
            Self::RegionsArray(_) => None,
        }
    }

    pub fn regions(&self) -> &[BgmPieceInput] {
        match self {
            Self::PlanObject { regions, .. } => regions,
            Self::RegionsArray(regions) => regions,
        }
    }
}

fn probe_audio_duration_ms(path: &Path, fallback_sec: Option<u32>) -> Option<u64> {
    if let Ok(hdr) = read_wav_header(path) {
        if hdr.sample_rate > 0 && hdr.total_frames > 0 {
            return Some((hdr.duration_sec() * 1000.0).round().max(1.0) as u64);
        }
    }
    fallback_sec
        .filter(|&s| s > 0)
        .map(|s| (s as u64) * 1000)
}

fn compute_end_anchor_from_duration(
    spans: &[ComputedShotSpan],
    fps: u32,
    start: &ShotAnchor,
    dur_ms: u64,
) -> Result<ShotAnchor, String> {
    let start_span = spans
        .iter()
        .find(|s| s.shot_id == start.shot_id)
        .ok_or_else(|| format!("start shot '{}' not found in chapter.shot_ids", start.shot_id))?;
    let total_frames = spans.last().map(|s| s.end_frame).unwrap_or(0);
    let start_abs = start_span
        .start_frame
        .saturating_add(start.offset_frames)
        .min(total_frames);
    let fps_f = fps.max(1) as f64;
    let dur_frames = if dur_ms > 0 {
        ((dur_ms as f64) * fps_f / 1000.0).round().max(1.0) as u32
    } else {
        total_frames.saturating_sub(start_abs)
    };
    let target_end = start_abs.saturating_add(dur_frames).min(total_frames);

    for span in spans {
        if target_end >= span.start_frame && target_end <= span.end_frame {
            return Ok(ShotAnchor {
                shot_id: span.shot_id.clone(),
                offset_frames: target_end - span.start_frame,
            });
        }
    }
    let last = spans
        .last()
        .ok_or_else(|| "chapter has no shots to anchor BGM end".to_string())?;
    Ok(ShotAnchor {
        shot_id: last.shot_id.clone(),
        offset_frames: last.duration_frames,
    })
}

/// Applies a multi-piece `BgmPlanFile` to `project.chapter.bgm_regions` (and updates
/// `selected_bgm_candidate_id` if `main_candidate_id` is specified) without ever deleting
/// any existing `bgm_candidates`, pushing an Undo snapshot.
pub fn apply_bgm_plan_to_project(
    workspace_dir: &Path,
    project: &mut ProjectV4,
    history: &mut ProjectHistoryV4,
    plan: &BgmPlanFile,
) -> Result<usize, String> {
    let main_cand_id = plan.main_candidate_id().map(str::to_string);
    if let Some(ref cid) = main_cand_id {
        if project.chapter.bgm_candidate(cid).is_none() {
            return Err(format!("unknown main_candidate_id '{cid}'"));
        }
    }

    let spans = project.computed_shot_spans();
    let fps = project.chapter.fps.max(1);
    let pieces = plan.regions();
    let (resolved_mix, resolved_dips) = resolve_bgm_plan_mix_and_dips(project, &spans, plan)?;

    // Pass 1: validate IDs, shot references, source_out_ms, and candidate/audio inputs
    // before writing any files or mutating project state.
    let mut seen_ids = BTreeSet::new();
    for piece in pieces {
        let pid = piece.id.trim();
        if pid.is_empty() {
            return Err("bgm piece id must not be empty".to_string());
        }
        if !seen_ids.insert(pid.to_string()) {
            return Err(format!("duplicate bgm piece id '{pid}'"));
        }
        if project.shot(&piece.start.shot_id).is_none()
            || !spans.iter().any(|s| s.shot_id == piece.start.shot_id)
        {
            return Err(format!(
                "bgm piece '{pid}' start references unknown shot '{}'",
                piece.start.shot_id
            ));
        }
        if let Some(ref end_anchor) = piece.end {
            if project.shot(&end_anchor.shot_id).is_none()
                || !spans.iter().any(|s| s.shot_id == end_anchor.shot_id)
            {
                return Err(format!(
                    "bgm piece '{pid}' end references unknown shot '{}'",
                    end_anchor.shot_id
                ));
            }
            let s_span = spans.iter().find(|s| s.shot_id == piece.start.shot_id).unwrap();
            let e_span = spans.iter().find(|s| s.shot_id == end_anchor.shot_id).unwrap();
            let sf = s_span.start_frame.saturating_add(piece.start.offset_frames);
            let ef = e_span.start_frame.saturating_add(end_anchor.offset_frames);
            if ef < sf {
                return Err(format!(
                    "bgm piece '{pid}' end frame ({ef}) is before start frame ({sf})"
                ));
            }
        }
        if let Some(out_ms) = piece.source_out_ms {
            if out_ms <= piece.source_in_ms {
                return Err(format!(
                    "bgm piece '{pid}' source_out_ms ({out_ms}) must be > source_in_ms ({})",
                    piece.source_in_ms
                ));
            }
        }
        let cand_opt = piece
            .candidate_id
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty());
        let path_opt = piece
            .audio_path
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty());
        if let Some(cid) = cand_opt {
            if project.chapter.bgm_candidate(cid).is_none() {
                return Err(format!(
                    "bgm piece '{pid}' references unknown candidate_id '{cid}'"
                ));
            }
        } else if let Some(raw_path) = path_opt {
            let src_abs = resolve_workspace_path(workspace_dir, raw_path);
            validate_bgm_audio_file(&src_abs)?;
        } else {
            return Err(format!(
                "bgm piece '{pid}' must specify either candidate_id or audio_path"
            ));
        }
    }

    // Pass 2: resolve audio FileRefs (copying external files non-destructively into audio/bgm/)
    // and compute omitted end anchors.
    let ws_canon = fs::canonicalize(workspace_dir).unwrap_or_else(|_| workspace_dir.to_path_buf());
    let mut regions = Vec::with_capacity(pieces.len());
    for piece in pieces {
        let pid = piece.id.trim().to_string();
        let cand_opt = piece
            .candidate_id
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty());

        let (audio_ref, resolved_cand_id, source_total_ms) = if let Some(cid) = cand_opt {
            let cand = project
                .chapter
                .bgm_candidate(cid)
                .ok_or_else(|| format!("unknown candidate_id '{cid}'"))?;
            let abs = resolve_workspace_path(workspace_dir, &cand.audio.path);
            let dur_ms = probe_audio_duration_ms(&abs, Some(cand.duration_sec));
            (cand.audio.clone(), Some(cid.to_string()), dur_ms)
        } else {
            let raw_path = piece
                .audio_path
                .as_deref()
                .map(str::trim)
                .unwrap_or_default();
            let src_abs = resolve_workspace_path(workspace_dir, raw_path);
            let (ext, probed_dur_sec) = validate_bgm_audio_file(&src_abs)?;
            let dur_ms = probe_audio_duration_ms(&src_abs, probed_dur_sec);
            let src_canon = fs::canonicalize(&src_abs).unwrap_or_else(|_| src_abs.clone());
            let fref = if let Ok(rel_path) = src_canon.strip_prefix(&ws_canon) {
                let rel_str = rel_path.to_string_lossy().replace('\\', "/");
                FileRef::from_file(&src_canon, rel_str)
                    .map_err(|e| format!("hash BGM piece '{}': {e}", src_canon.display()))?
            } else {
                let (rel, dest_abs) = loop {
                    let seq = history.allocate_asset_seq();
                    let rel = format!("audio/bgm/bgm_piece_{seq:04}.{ext}");
                    let abs = workspace_dir.join(&rel);
                    if !abs.exists() {
                        break (rel, abs);
                    }
                };
                if let Some(parent) = dest_abs.parent() {
                    fs::create_dir_all(parent)
                        .map_err(|e| format!("create BGM piece dir '{}': {e}", parent.display()))?;
                }
                fs::copy(&src_abs, &dest_abs).map_err(|e| {
                    format!(
                        "copy BGM piece '{}' -> '{}': {e}",
                        src_abs.display(),
                        dest_abs.display()
                    )
                })?;
                FileRef::from_file(&dest_abs, rel)
                    .map_err(|e| format!("hash BGM piece '{}': {e}", dest_abs.display()))?
            };
            (fref, None, dur_ms)
        };

        let resolved_end = match &piece.end {
            Some(anchor) => anchor.clone(),
            None => {
                let dur_ms = match piece.source_out_ms {
                    Some(out_ms) => out_ms.saturating_sub(piece.source_in_ms),
                    None => source_total_ms
                        .map(|total| total.saturating_sub(piece.source_in_ms))
                        .unwrap_or(0),
                };
                compute_end_anchor_from_duration(&spans, fps, &piece.start, dur_ms)?
            }
        };

        regions.push(BgmRegion {
            id: pid,
            audio: audio_ref,
            start: piece.start.clone(),
            end: resolved_end,
            source_in_ms: piece.source_in_ms,
            source_out_ms: piece.source_out_ms,
            candidate_id: resolved_cand_id,
            gain_db: piece.gain_db,
            duck_db: piece.duck_db,
            fade_in_ms: piece.fade_in_ms,
            fade_out_ms: piece.fade_out_ms,
        });
    }

    let count = regions.len();
    let pre_snapshot = project.clone();
    let has_mix_or_dips = resolved_mix.is_some() || resolved_dips.is_some();
    if !regions.is_empty() || (!has_mix_or_dips && main_cand_id.is_none()) || main_cand_id.is_some()
    {
        project.chapter.bgm_regions = regions;
    }
    if let Some(cid) = main_cand_id {
        project.chapter.selected_bgm_candidate_id = Some(cid);
    }
    if let Some(mix_cfg) = resolved_mix {
        project.chapter.bgm_mix = Some(mix_cfg);
    }
    if let Some(dips) = resolved_dips {
        project.chapter.bgm_dips = dips;
    }
    if let Err(e) = project.validate() {
        *project = pre_snapshot;
        return Err(format!("invalid BGM plan after apply: {e}"));
    }
    history.push_undo(format!("BGM 멀티 피스 플랜 적용 ({count}구간)"), pre_snapshot);
    Ok(count)
}

/// Dynamically resolves every `chapter.bgm_regions` entry against the exported shot spans
/// `(shot_id, start_frame, end_frame)` into `BgmMixSpan`s with `source_in_ms`,
/// `source_out_ms`, fades, gain/duck, and God-speech mute windows.
pub fn resolve_bgm_regions_to_mix_spans(
    root: &Path,
    project: &ProjectV4,
    exported_shot_spans: &[(String, u32, u32)],
    fps: u32,
    god_mute_windows: &[BgmMuteWindow],
) -> Result<Vec<BgmMixSpan>, String> {
    let fps_f = fps.max(1) as f64;
    let mut out = Vec::with_capacity(project.chapter.bgm_regions.len());
    for region in &project.chapter.bgm_regions {
        let (_, start_base, start_end) = exported_shot_spans
            .iter()
            .find(|(sid, _, _)| sid == &region.start.shot_id)
            .ok_or_else(|| format!("bgm_region '{}' unknown start shot", region.id))?;
        let (_, end_base, end_end) = exported_shot_spans
            .iter()
            .find(|(sid, _, _)| sid == &region.end.shot_id)
            .ok_or_else(|| format!("bgm_region '{}' unknown end shot", region.id))?;
        let start_dur = start_end.saturating_sub(*start_base);
        let end_dur = end_end.saturating_sub(*end_base);
        let start_f = start_base.saturating_add(region.start.offset_frames.min(start_dur));
        let end_f = end_base
            .saturating_add(region.end.offset_frames.min(end_dur))
            .max(start_f);
        let audio_abs = resolve_workspace_path(root, &region.audio.path);
        out.push(BgmMixSpan {
            audio_path: audio_abs,
            start_sec: (start_f as f64) / fps_f,
            end_sec: (end_f as f64) / fps_f,
            source_in_ms: region.source_in_ms,
            source_out_ms: region.source_out_ms,
            gain_db: region.gain_db,
            duck_db: region.duck_db,
            fade_in_ms: region.fade_in_ms,
            fade_out_ms: region.fade_out_ms,
            loop_audio: false,
            mute_windows: god_mute_windows.to_vec(),
        });
    }
    Ok(out)
}
