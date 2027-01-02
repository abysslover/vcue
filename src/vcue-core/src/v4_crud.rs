//! Project, shot, dialogue line, and character sheet CRUD helpers for `ProjectV4`.

use crate::v4_plan_text::{infer_voice_id, sanitize_plan_text};
use crate::v4_workflow::save_v4_workspace_pair;
use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;
use vcue_grid::DEFAULT_FPS;
use vcue_job::{ModelCatalog, MODELS_V1_FILENAME};
use vcue_model::{
    Chapter, FourViews, Line, ProjectHistoryV4, ProjectV4, QualityTier, Sheet, Shot, ShotLineRef,
    PROJECT_V4_FILENAME, SCHEMA_PROJECT_V4,
};

const MIN_SHOT_FRAMES: u32 = 24;
const MAX_SHOT_FRAMES: u32 = 24 * 600;

fn slug_for_id(raw: &str, fallback: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    for ch in raw.chars() {
        if ch.is_ascii_alphanumeric() {
            out.push(ch.to_ascii_lowercase());
        } else if matches!(ch, '_' | '-' | ' ' | '.') && !out.ends_with('_') {
            out.push('_');
        }
    }
    let trimmed = out.trim_matches('_');
    if trimmed.is_empty() {
        fallback.to_string()
    } else {
        trimmed.to_string()
    }
}

fn next_numbered_id(prefix: &str, existing: &BTreeSet<String>) -> String {
    let mut n = 1usize;
    loop {
        let candidate = format!("{prefix}_{n:02}");
        if !existing.contains(&candidate) {
            return candidate;
        }
        n += 1;
    }
}

/// Create a brand-new blank v4 project with 1 starter shot (`Shot 1`) and 1 starter line
/// assigned to it so the GUI is immediately usable. Refuses overwrite if `vcue_project.json`
/// already exists in `out_dir`.
pub fn create_blank_v4_project(
    out_dir: &Path,
    title: &str,
) -> Result<(ProjectV4, ProjectHistoryV4), String> {
    if out_dir.join(PROJECT_V4_FILENAME).exists() {
        return Err(format!(
            "refusing to overwrite existing {}: target directory '{}' already contains a VCUE v4 project",
            PROJECT_V4_FILENAME,
            out_dir.display()
        ));
    }
    let clean_title = sanitize_plan_text(title).trim().to_string();
    let final_title = if clean_title.is_empty() {
        "Untitled Chapter".to_string()
    } else {
        clean_title
    };
    let chapter_id = format!("ch_{}", slug_for_id(&final_title, "untitled"));
    let fps = DEFAULT_FPS;
    let starter_frames = fps * 15;

    let project = ProjectV4 {
        schema: SCHEMA_PROJECT_V4.to_string(),
        chapter: Chapter {
            schema: "vcue.chapter/v4".to_string(),
            id: chapter_id,
            title: final_title,
            fps,
            width: 1280,
            height: 720,
            shot_ids: vec!["shot_01".to_string()],
            bgm_regions: Vec::new(),
            bgm_candidates: Vec::new(),
            selected_bgm_candidate_id: None,
            script: Vec::new(),
            bgm_mix: None,
            bgm_dips: Vec::new(),
        },
        lines: vec![Line {
            id: "line_01".to_string(),
            speaker: "Narrator".to_string(),
            text: "Opening narration.".to_string(),
            tts_text: None,
            voice_id: "voice_narrator".to_string(),
            audio: None,
            audio_text_sha256: None,
            subtitle_only: false,
        }],
        shots: vec![Shot {
            id: "shot_01".to_string(),
            title: "Shot 1".to_string(),
            direction: String::new(),
            duration_frames: starter_frames,
            lines: vec![ShotLineRef {
                line_id: "line_01".to_string(),
                offset_frames: 12,
            }],
            sheet_ids: Vec::new(),
            selected_take_id: None,
            approved_take_id: None,
            quality_tier: QualityTier::Standard,
            blocking: None,
            first_frames: Vec::new(),
            selected_first_frame_id: None,
            approved_first_frame_id: None,
            no_first_frame: false,
            part_label: None, act_label: None,
        }],
        takes: Vec::new(),
        repairs: Vec::new(),
        sheets: Vec::new(),
        sets: Vec::new(),
        objects: Vec::new(),
    };
    project
        .validate()
        .map_err(|e| format!("blank project validation failed: {e}"))?;

    let mut history = ProjectHistoryV4::new();
    history.selected_shot_id = Some("shot_01".to_string());
    history.playhead_frame = 0;

    save_v4_workspace_pair(out_dir, &project, &history)?;
    let models_path = out_dir.join(MODELS_V1_FILENAME);
    if !models_path.exists() {
        let catalog = ModelCatalog::default_pre_gpu();
        catalog
            .save_atomic(&models_path)
            .map_err(|e| format!("save {}: {e}", models_path.display()))?;
    }
    Ok((project, history))
}

/// Append a new shot to `project` (pushing an undo snapshot) and return its index in
/// `project.chapter.shot_ids`.
pub fn add_shot_to_project(
    project: &mut ProjectV4,
    history: &mut ProjectHistoryV4,
    title: &str,
    duration_frames: u32,
    tier: QualityTier,
    notes: &str,
) -> usize {
    let existing: BTreeSet<String> = project
        .shots
        .iter()
        .map(|s| s.id.clone())
        .chain(project.chapter.shot_ids.iter().cloned())
        .collect();
    let shot_id = next_numbered_id("shot", &existing);
    let clean_title = sanitize_plan_text(title).trim().to_string();
    let final_title = if clean_title.is_empty() {
        format!("Shot {}", project.chapter.shot_ids.len() + 1)
    } else {
        clean_title
    };
    let clean_notes = sanitize_plan_text(notes).trim().to_string();
    let clamped_frames = if duration_frames == 0 {
        project.chapter.fps.max(1).saturating_mul(15)
    } else {
        duration_frames
    }
    .clamp(MIN_SHOT_FRAMES, MAX_SHOT_FRAMES);

    history.push_undo(format!("Add shot: {final_title}"), project.clone());
    project.shots.push(Shot {
        id: shot_id.clone(),
        title: final_title,
        direction: clean_notes,
        duration_frames: clamped_frames,
        lines: Vec::new(),
        sheet_ids: Vec::new(),
        selected_take_id: None,
        approved_take_id: None,
        quality_tier: tier,
        blocking: None,
        first_frames: Vec::new(),
        selected_first_frame_id: None,
        approved_first_frame_id: None,
        no_first_frame: false,
        part_label: None, act_label: None,
    });
    project.chapter.shot_ids.push(shot_id.clone());
    history.selected_shot_id = Some(shot_id);
    project.chapter.shot_ids.len() - 1
}

/// Delete the shot at `shot_idx` (in `chapter.shot_ids` order), cleaning up any takes, repairs,
/// or BGM regions anchored to that shot so `project.validate()` remains valid.
pub fn delete_shot_from_project(
    project: &mut ProjectV4,
    shot_idx: usize,
) -> Result<String, String> {
    if shot_idx >= project.chapter.shot_ids.len() {
        return Err(format!(
            "shot index {shot_idx} out of bounds (len={})",
            project.chapter.shot_ids.len()
        ));
    }
    let shot_id = project.chapter.shot_ids.remove(shot_idx);
    project.shots.retain(|s| s.id != shot_id);
    project
        .chapter
        .bgm_regions
        .retain(|r| r.start.shot_id != shot_id && r.end.shot_id != shot_id);

    let removed_take_ids: BTreeSet<String> = project
        .takes
        .iter()
        .filter(|t| t.shot_id == shot_id)
        .map(|t| t.id.clone())
        .collect();
    if !removed_take_ids.is_empty() {
        project.takes.retain(|t| t.shot_id != shot_id);
        project
            .repairs
            .retain(|r| !removed_take_ids.contains(&r.base_take_id));
    }
    Ok(shot_id)
}

/// Move a shot from `from_idx` to `to_idx` in `chapter.shot_ids` and keep `project.shots`
/// synchronized in the same order.
pub fn move_shot_in_project(
    project: &mut ProjectV4,
    from_idx: usize,
    to_idx: usize,
) -> Result<usize, String> {
    let len = project.chapter.shot_ids.len();
    if from_idx >= len {
        return Err(format!("from_idx {from_idx} out of bounds (len={len})"));
    }
    if to_idx >= len {
        return Err(format!("to_idx {to_idx} out of bounds (len={len})"));
    }
    if from_idx == to_idx {
        return Ok(to_idx);
    }
    let shot_id = project.chapter.shot_ids.remove(from_idx);
    project.chapter.shot_ids.insert(to_idx, shot_id);

    let mut by_id: BTreeMap<String, Shot> = project
        .shots
        .drain(..)
        .map(|s| (s.id.clone(), s))
        .collect();
    for sid in &project.chapter.shot_ids {
        if let Some(s) = by_id.remove(sid) {
            project.shots.push(s);
        }
    }
    project.shots.extend(by_id.into_values());
    Ok(to_idx)
}

/// Adjust a shot's `duration_frames` by `delta_frames`, clamped to `[24, 24*600]`,
/// re-clamping assigned line offsets (and BGM anchors) so everything stays inside bounds.
pub fn adjust_shot_duration(
    project: &mut ProjectV4,
    shot_idx: usize,
    delta_frames: i32,
) -> Result<u32, String> {
    let shot_id = project
        .chapter
        .shot_ids
        .get(shot_idx)
        .cloned()
        .ok_or_else(|| {
            format!(
                "shot index {shot_idx} out of bounds (len={})",
                project.chapter.shot_ids.len()
            )
        })?;
    let shot = project
        .shot_mut(&shot_id)
        .ok_or_else(|| format!("unknown shot_id '{shot_id}'"))?;
    let new_dur = (shot.duration_frames as i64 + delta_frames as i64)
        .clamp(MIN_SHOT_FRAMES as i64, MAX_SHOT_FRAMES as i64) as u32;
    shot.duration_frames = new_dur;
    let max_offset = new_dur.saturating_sub(1);
    for lr in &mut shot.lines {
        if lr.offset_frames > max_offset {
            lr.offset_frames = max_offset;
        }
    }
    for region in &mut project.chapter.bgm_regions {
        if region.start.shot_id == shot_id && region.start.offset_frames > new_dur {
            region.start.offset_frames = new_dur;
        }
        if region.end.shot_id == shot_id && region.end.offset_frames > new_dur {
            region.end.offset_frames = new_dur;
        }
    }
    Ok(new_dur)
}

/// Add a dialogue line to `project` (pushing an undo snapshot) and optionally assign it to
/// `assign_shot_idx` at a non-overlapping offset inside that shot. Returns the new line index.
pub fn add_line_to_project(
    project: &mut ProjectV4,
    history: &mut ProjectHistoryV4,
    speaker: &str,
    text: &str,
    assign_shot_idx: Option<usize>,
) -> usize {
    let existing: BTreeSet<String> = project.lines.iter().map(|l| l.id.clone()).collect();
    let line_id = next_numbered_id("line", &existing);
    let clean_speaker = sanitize_plan_text(speaker).trim().to_string();
    let final_speaker = if clean_speaker.is_empty() {
        "Narrator".to_string()
    } else {
        clean_speaker
    };
    let clean_text = sanitize_plan_text(text).trim().to_string();
    let voice_id = infer_voice_id(&final_speaker);
    let fps = project.chapter.fps.max(1);

    history.push_undo(format!("Add line: {final_speaker}"), project.clone());
    project.lines.push(Line {
        id: line_id.clone(),
        speaker: final_speaker,
        text: clean_text,
        tts_text: None,
        voice_id,
        audio: None,
        audio_text_sha256: None,
        subtitle_only: false,
    });

    if let Some(shot_idx) = assign_shot_idx {
        if let Some(shot_id) = project.chapter.shot_ids.get(shot_idx).cloned() {
            if let Some(shot) = project.shot_mut(&shot_id) {
                let offset = if shot.lines.is_empty() {
                    (fps / 2).min(shot.duration_frames.saturating_sub(1))
                } else {
                    let max_off = shot
                        .lines
                        .iter()
                        .map(|lr| lr.offset_frames)
                        .max()
                        .unwrap_or(0);
                    max_off
                        .saturating_add(fps)
                        .min(shot.duration_frames.saturating_sub(1))
                };
                shot.lines.push(ShotLineRef {
                    line_id,
                    offset_frames: offset,
                });
            }
        }
    }
    project.lines.len() - 1
}

/// Delete the dialogue line at `line_idx` and remove all references to it from every shot.
pub fn delete_line_from_project(
    project: &mut ProjectV4,
    line_idx: usize,
) -> Result<String, String> {
    if line_idx >= project.lines.len() {
        return Err(format!(
            "line index {line_idx} out of bounds (len={})",
            project.lines.len()
        ));
    }
    let removed = project.lines.remove(line_idx);
    for shot in &mut project.shots {
        shot.lines.retain(|lr| lr.line_id != removed.id);
    }
    Ok(removed.id)
}

/// Add a character sheet to `project` (pushing an undo snapshot) with empty `FourViews`
/// (no fake PNG files) and return its index in `project.sheets`.
pub fn add_character_sheet_to_project(
    project: &mut ProjectV4,
    history: &mut ProjectHistoryV4,
    name: &str,
    notes: &str,
) -> usize {
    let clean_name = sanitize_plan_text(name).trim().to_string();
    let final_name = if clean_name.is_empty() {
        format!("Character {}", project.sheets.len() + 1)
    } else {
        clean_name
    };
    let clean_notes = sanitize_plan_text(notes).trim().to_string();
    let slug = slug_for_id(&final_name, "char");
    let existing: BTreeSet<String> = project.sheets.iter().map(|s| s.id.clone()).collect();
    let base = format!("sheet_{slug}");
    let sheet_id = if !existing.contains(&base) {
        base
    } else {
        let mut n = 2usize;
        loop {
            let cand = format!("sheet_{slug}_{n}");
            if !existing.contains(&cand) {
                break cand;
            }
            n += 1;
        }
    };

    history.push_undo(format!("Add character: {final_name}"), project.clone());
    project.sheets.push(Sheet {
        id: sheet_id,
        character_id: final_name,
        age: "adult".to_string(),
        display_name: None,
        age_label: None,
        outfit: clean_notes,
        views: FourViews::default(),
        forbid: Vec::new(),
        locked: false,
    });
    project.sheets.len() - 1
}
