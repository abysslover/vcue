//! Structured Markdown chapter/episode plan importer for `ProjectV4`.
//!
//! Parses studio drama Markdown plans (such as Genesis Chapter 9 v3.1 with numbered sections,
//! character tables, English visual prompts, ACT timeline tables, and bilingual dialogue
//! sections) as well as simpler `## Scene` / `Speaker: text` Markdown scripts.

use crate::v4_blocking_starter::build_starter_shot_blocking;
use crate::v4_plan_sections::{
    parse_characters_from_section, parse_dialogue_lines, parse_prompts_from_lines,
    parse_sets_from_section, parse_shots_from_headings, parse_shots_from_timeline_table,
    split_sections, DEFAULT_SHOT_SECS,
};
use crate::v4_plan_text::{sanitize_plan_text, slugify_ascii, strip_md_inline, SectionKind};
use crate::v4_workflow::save_v4_workspace_pair_with_fsync;
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::{Path, PathBuf};
use vcue_grid::DEFAULT_FPS;
use vcue_job::{ModelCatalog, MODELS_V1_FILENAME};
use vcue_model::{
    Chapter, FourViews, Line, ProjectHistoryV4, ProjectV4, QualityTier, Sheet, Shot, ShotLineRef,
    SpatialSet, PROJECT_V4_FILENAME, SCHEMA_PROJECT_V4,
};

const DEFAULT_WIDTH: u32 = 1280;
const DEFAULT_HEIGHT: u32 = 720;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ParsedShot {
    pub act_number: Option<u32>,
    pub title: String,
    pub direction: String,
    pub visual_prompt: Option<String>,
    pub duration_secs: u32,
    pub duration_frames: u32,
    pub quality_tier: QualityTier,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ParsedCharacter {
    pub slug: String,
    pub canonical_id: Option<String>,
    pub display_name: String,
    pub age: String,
    pub outfit: String,
    pub voice_note: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ParsedLine {
    pub act_number: Option<u32>,
    pub speaker: String,
    pub text: String,
    pub en_text: Option<String>,
    pub voice_id: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ParsedChapterPlan {
    pub title: String,
    pub fps: u32,
    pub shots: Vec<ParsedShot>,
    pub characters: Vec<ParsedCharacter>,
    pub lines: Vec<ParsedLine>,
    #[serde(default)]
    pub sets: Vec<SpatialSet>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PlanImportSummary {
    pub chapter_title: String,
    pub shots_imported: usize,
    pub lines_imported: usize,
    pub characters_imported: usize,
    pub highlight_shots: usize,
    pub total_frames: u32,
    pub copied_plan_path: Option<PathBuf>,
}

/// Parse a structured Markdown chapter plan (or plain `Speaker: text` script) into
/// normalized chapter title, shots, visual characters, and dialogue lines.
pub fn parse_markdown_chapter_plan(md_text: &str, fps: u32) -> Result<ParsedChapterPlan, String> {
    if md_text.trim().is_empty() {
        return Err("markdown chapter plan is empty".to_string());
    }
    let eff_fps = fps.max(1);
    let (h1_title, sections) = split_sections(md_text);
    let title = h1_title.unwrap_or_else(|| "Untitled Chapter".to_string());

    // 1. Collect per-ACT visual prompts from Prompts sections & prompt subheadings.
    let mut prompts_by_act: BTreeMap<u32, Vec<(Option<String>, String)>> = BTreeMap::new();
    for sec in &sections {
        if sec.kind == SectionKind::Prompts {
            parse_prompts_from_lines(&sec.lines, &mut prompts_by_act);
        } else if sec.kind != SectionKind::Ignored {
            let mut in_prompt_sub = false;
            let mut buf: Vec<&str> = Vec::new();
            for line in &sec.lines {
                if let Some(h3) = line.trim().strip_prefix("### ") {
                    if in_prompt_sub && !buf.is_empty() {
                        parse_prompts_from_lines(&buf, &mut prompts_by_act);
                        buf.clear();
                    }
                    let low = strip_md_inline(h3).to_ascii_lowercase();
                    in_prompt_sub = low.contains("프롬프트") || low.contains("prompt");
                } else if in_prompt_sub {
                    buf.push(line);
                }
            }
            if in_prompt_sub && !buf.is_empty() {
                parse_prompts_from_lines(&buf, &mut prompts_by_act);
            }
        }
    }

    // 2. Collect visual characters from Characters sections and spatial sets from Section 3 / Sets.
    let mut characters = Vec::new();
    let mut sets = Vec::new();
    let mut seen_set_ids = BTreeSet::new();
    for sec in &sections {
        if sec.kind == SectionKind::Characters {
            characters.extend(parse_characters_from_section(&sec.lines));
        }
        if sec.kind != SectionKind::Ignored {
            sets.extend(parse_sets_from_section(
                sec.heading.as_deref(),
                &sec.lines,
                &mut seen_set_ids,
            ));
        }
    }

    // 3. Collect shots from Timeline tables, falling back to `## Scene N` / `### ACT N` headings.
    let mut shots = Vec::new();
    for sec in &sections {
        if sec.kind == SectionKind::Timeline {
            shots.extend(parse_shots_from_timeline_table(
                &sec.lines,
                eff_fps,
                &prompts_by_act,
            ));
        }
    }
    if shots.is_empty() {
        for sec in &sections {
            if matches!(sec.kind, SectionKind::Other | SectionKind::SceneHeading(_)) {
                shots.extend(parse_shots_from_timeline_table(
                    &sec.lines,
                    eff_fps,
                    &prompts_by_act,
                ));
            }
        }
    }
    if shots.is_empty() {
        shots = parse_shots_from_headings(&sections, eff_fps, &prompts_by_act);
    }

    // 4. Collect dialogue lines strictly from Dialogue sections when present;
    //    otherwise from SceneHeading sections, or plain-text script lines.
    let mut lines = Vec::new();
    let has_dialogue = sections.iter().any(|s| s.kind == SectionKind::Dialogue);
    let has_scenes = sections
        .iter()
        .any(|s| matches!(s.kind, SectionKind::SceneHeading(_)));

    if has_dialogue {
        for sec in &sections {
            if sec.kind == SectionKind::Dialogue {
                parse_dialogue_lines(&sec.lines, None, &mut lines);
            }
        }
    } else if has_scenes {
        for sec in &sections {
            if let SectionKind::SceneHeading(act_num) = sec.kind {
                parse_dialogue_lines(&sec.lines, Some(act_num), &mut lines);
            }
        }
    } else {
        for sec in &sections {
            if sec.kind == SectionKind::Other {
                parse_dialogue_lines(&sec.lines, None, &mut lines);
            }
        }
    }

    // Reject any Markdown plan document with 0 parsed characters so unrecognized
    // production breakdowns (e.g. 71-shot docs without character tables) fail honestly
    // instead of silently producing bogus shots/lines.
    if characters.is_empty() {
        return Err(
            "unrecognized plan document format: found 0 characters; use import-v4 for episode directories"
                .to_string(),
        );
    }

    // 5. Fallback: create a default shot if lines exist without explicit shots.
    if shots.is_empty() && !lines.is_empty() {
        let dur_secs = ((lines.len() as u32).saturating_mul(4)).max(DEFAULT_SHOT_SECS);
        shots.push(ParsedShot {
            act_number: Some(1),
            title: "Shot 1".to_string(),
            direction: String::new(),
            visual_prompt: None,
            duration_secs: dur_secs,
            duration_frames: dur_secs.saturating_mul(eff_fps),
            quality_tier: QualityTier::Standard,
        });
    }

    if shots.is_empty() && lines.is_empty() && characters.is_empty() {
        return Err("no shots, characters, or dialogue lines found in markdown plan".to_string());
    }

    Ok(ParsedChapterPlan {
        title,
        fps: eff_fps,
        shots,
        characters,
        lines,
        sets,
    })
}

fn next_unique_id(prefix: &str, used: &mut BTreeSet<String>, start: usize) -> String {
    let mut n = start.max(1);
    loop {
        let candidate = format!("{prefix}_{n:02}");
        if used.insert(candidate.clone()) {
            return candidate;
        }
        n += 1;
    }
}

fn allocate_sheet_id(slug: &str, used: &mut BTreeSet<String>) -> String {
    let base = format!("sheet_{slug}");
    if used.insert(base.clone()) {
        return base;
    }
    let mut n = 2usize;
    loop {
        let candidate = format!("{base}_{n}");
        if used.insert(candidate.clone()) {
            return candidate;
        }
        n += 1;
    }
}

fn build_project_entities(
    plan: &ParsedChapterPlan,
    used_shot_ids: &mut BTreeSet<String>,
    used_line_ids: &mut BTreeSet<String>,
    used_sheet_ids: &mut BTreeSet<String>,
) -> (Vec<Shot>, Vec<Line>, Vec<Sheet>, Vec<SpatialSet>) {
    let mut sheets = Vec::with_capacity(plan.characters.len());
    let mut char_matchers: Vec<(String, Vec<String>)> = Vec::with_capacity(plan.characters.len());

    for ch in &plan.characters {
        let sheet_id = allocate_sheet_id(&ch.slug, used_sheet_ids);
        let mut terms = vec![ch.display_name.to_ascii_lowercase(), ch.slug.clone()];
        if let Some(ref cid) = ch.canonical_id {
            terms.push(cid.clone());
        }
        char_matchers.push((sheet_id.clone(), terms));
        sheets.push(Sheet {
            id: sheet_id,
            character_id: ch.display_name.clone(),
            age: ch.age.clone(),
            display_name: Some(ch.display_name.clone()),
            age_label: None,
            outfit: ch.outfit.clone(),
            views: FourViews::default(),
            forbid: Vec::new(),
            locked: false,
        });
    }

    let mut shots = Vec::with_capacity(plan.shots.len());
    let mut act_to_shot_idx: BTreeMap<u32, usize> = BTreeMap::new();
    for (idx, ps) in plan.shots.iter().enumerate() {
        let shot_id = next_unique_id("shot", used_shot_ids, idx + 1);
        if let Some(act) = ps.act_number {
            act_to_shot_idx.entry(act).or_insert(idx);
        }
        shots.push(Shot {
            id: shot_id,
            title: ps.title.clone(),
            direction: ps.direction.clone(),
            duration_frames: ps.duration_frames.max(1),
            lines: Vec::new(),
            sheet_ids: Vec::new(),
            selected_take_id: None,
            approved_take_id: None,
            quality_tier: ps.quality_tier,
            blocking: None,
            first_frames: Vec::new(),
            selected_first_frame_id: None,
            approved_first_frame_id: None,
            no_first_frame: false,
            part_label: None, act_label: None,
        });
    }

    let mut lines = Vec::with_capacity(plan.lines.len());
    let mut grouped_line_ids: BTreeMap<usize, Vec<String>> = BTreeMap::new();
    for (idx, pl) in plan.lines.iter().enumerate() {
        let line_id = next_unique_id("line", used_line_ids, idx + 1);
        let target_shot = pl
            .act_number
            .and_then(|act| act_to_shot_idx.get(&act).copied())
            .unwrap_or(0);
        if target_shot < shots.len() {
            grouped_line_ids
                .entry(target_shot)
                .or_default()
                .push(line_id.clone());
        }
        lines.push(Line {
            id: line_id,
            speaker: pl.speaker.clone(),
            text: pl.text.clone(),
            tts_text: None,
            voice_id: pl.voice_id.clone(),
            audio: None,
            audio_text_sha256: None,
            subtitle_only: false,
        });
    }

    let fps = plan.fps.max(1);
    for (shot_idx, line_ids) in grouped_line_ids {
        let shot = &mut shots[shot_idx];
        let count = line_ids.len() as u32;
        if count == 0 {
            continue;
        }
        let slot = (shot.duration_frames / count).max(1);
        let lead = (fps / 2).min(slot / 4);
        let mut prev_offset: Option<u32> = None;
        for (i, line_id) in line_ids.iter().enumerate() {
            let mut offset = (i as u32)
                .saturating_mul(slot)
                .saturating_add(lead)
                .min(shot.duration_frames.saturating_sub(1));
            if let Some(prev) = prev_offset {
                if offset <= prev && prev + 1 < shot.duration_frames {
                    offset = prev + 1;
                }
            }
            prev_offset = Some(offset);
            shot.lines.push(ShotLineRef {
                line_id: line_id.clone(),
                offset_frames: offset,
            });
        }
    }

    let line_speakers: BTreeMap<&str, &str> = lines
        .iter()
        .map(|l| (l.id.as_str(), l.speaker.as_str()))
        .collect();
    let sets = plan.sets.clone();
    for shot in &mut shots {
        let mut corpus = format!("{} {}", shot.title, shot.direction).to_ascii_lowercase();
        for lr in &shot.lines {
            if let Some(sp) = line_speakers.get(lr.line_id.as_str()) {
                corpus.push(' ');
                corpus.push_str(&sp.to_ascii_lowercase());
            }
        }
        for (sheet_id, terms) in &char_matchers {
            if terms.iter().any(|t| !t.is_empty() && corpus.contains(t))
                && !shot.sheet_ids.contains(sheet_id)
            {
                shot.sheet_ids.push(sheet_id.clone());
            }
        }
        if !sets.is_empty() || !shot.sheet_ids.is_empty() {
            shot.blocking = Some(build_starter_shot_blocking(
                shot,
                &sheets,
                &line_speakers,
                &sets,
            ));
        }
    }

    (shots, lines, sheets, sets)
}

/// Import a Markdown chapter plan into an existing `ProjectV4` with full undo support.
pub fn import_markdown_plan_into_project(
    project: &mut ProjectV4,
    history: &mut ProjectHistoryV4,
    md_text: &str,
) -> Result<PlanImportSummary, String> {
    let fps = project.chapter.fps.max(1);
    let plan = parse_markdown_chapter_plan(md_text, fps)?;

    let pre_snapshot = project.clone();
    let replace_clean = project.takes.is_empty()
        && project.repairs.is_empty()
        && project.chapter.bgm_regions.is_empty();

    let mut used_shot_ids: BTreeSet<String> = if replace_clean {
        BTreeSet::new()
    } else {
        project.shots.iter().map(|s| s.id.clone()).collect()
    };
    let mut used_line_ids: BTreeSet<String> = if replace_clean {
        BTreeSet::new()
    } else {
        project.lines.iter().map(|l| l.id.clone()).collect()
    };
    let mut used_sheet_ids: BTreeSet<String> = if replace_clean {
        BTreeSet::new()
    } else {
        project.sheets.iter().map(|s| s.id.clone()).collect()
    };

    let (new_shots, new_lines, new_sheets, new_sets) = build_project_entities(
        &plan,
        &mut used_shot_ids,
        &mut used_line_ids,
        &mut used_sheet_ids,
    );

    let highlight_shots = new_shots
        .iter()
        .filter(|s| s.quality_tier == QualityTier::Highlight)
        .count();
    let shots_imported = new_shots.len();
    let lines_imported = new_lines.len();
    let characters_imported = new_sheets.len();

    let mut candidate = project.clone();
    if !plan.title.is_empty() && plan.title != "Untitled Chapter" {
        candidate.chapter.title = plan.title.clone();
    }
    if replace_clean {
        candidate.chapter.shot_ids = new_shots.iter().map(|s| s.id.clone()).collect();
        candidate.shots = new_shots;
        candidate.lines = new_lines;
        candidate.sheets = new_sheets;
        candidate.sets = new_sets;
    } else {
        for s in &new_shots {
            candidate.chapter.shot_ids.push(s.id.clone());
        }
        candidate.shots.extend(new_shots);
        candidate.lines.extend(new_lines);
        candidate.sheets.extend(new_sheets);
        for set in new_sets {
            if candidate.set(&set.id).is_none() {
                candidate.sets.push(set);
            }
        }
    }

    candidate
        .validate()
        .map_err(|e| format!("imported plan failed project validation: {e}"))?;

    history.push_undo(format!("Import plan: {}", plan.title), pre_snapshot);
    *project = candidate;
    if history.selected_shot_id.is_none()
        || !project
            .chapter
            .shot_ids
            .iter()
            .any(|id| Some(id) == history.selected_shot_id.as_ref())
    {
        history.selected_shot_id = project.chapter.shot_ids.first().cloned();
    }

    Ok(PlanImportSummary {
        chapter_title: project.chapter.title.clone(),
        shots_imported,
        lines_imported,
        characters_imported,
        highlight_shots,
        total_frames: project.total_frames(),
        copied_plan_path: None,
    })
}

/// Create a brand-new `vcue.project/v4` workspace from a Markdown chapter plan file.
///
/// Refuses to overwrite an existing `vcue_project.json` in `out_dir`, copies the source
/// plan into `out_dir/scripts/`, and atomically writes `vcue_project.json`,
/// `vcue_history.json`, and `vcue_models.json` (`allow_live_gpu = false`).
pub fn create_project_from_markdown_plan(
    plan_path: &Path,
    out_dir: &Path,
) -> Result<(ProjectV4, ProjectHistoryV4, PlanImportSummary), String> {
    let (project, history, summary, _) =
        create_project_from_markdown_plan_inner(plan_path, out_dir, true)?;
    Ok((project, history, summary))
}

/// Same as `create_project_from_markdown_plan`, but skips inline `fsync()` and returns the
/// written file paths so the GUI's background `WorkspaceFsyncWorker` can persist durability
/// off the interactive UI thread.
pub fn create_project_from_markdown_plan_no_fsync(
    plan_path: &Path,
    out_dir: &Path,
) -> Result<(ProjectV4, ProjectHistoryV4, PlanImportSummary, Vec<PathBuf>), String> {
    create_project_from_markdown_plan_inner(plan_path, out_dir, false)
}

fn create_project_from_markdown_plan_inner(
    plan_path: &Path,
    out_dir: &Path,
    fsync_inline: bool,
) -> Result<(ProjectV4, ProjectHistoryV4, PlanImportSummary, Vec<PathBuf>), String> {
    if out_dir.join(PROJECT_V4_FILENAME).exists() {
        return Err(format!(
            "refusing to overwrite existing {}: target directory '{}' already contains a VCUE v4 project",
            PROJECT_V4_FILENAME,
            out_dir.display()
        ));
    }

    let md_text = fs::read_to_string(plan_path)
        .map_err(|e| format!("failed to read plan '{}': {e}", plan_path.display()))?;
    let mut plan = parse_markdown_chapter_plan(&md_text, DEFAULT_FPS)?;
    if plan.title == "Untitled Chapter" {
        if let Some(stem) = plan_path.file_stem().and_then(|s| s.to_str()) {
            let cleaned = sanitize_plan_text(stem).trim().to_string();
            if !cleaned.is_empty() {
                plan.title = cleaned;
            }
        }
    }

    let mut used_shots = BTreeSet::new();
    let mut used_lines = BTreeSet::new();
    let mut used_sheets = BTreeSet::new();
    let (shots, lines, sheets, sets) =
        build_project_entities(&plan, &mut used_shots, &mut used_lines, &mut used_sheets);

    let stem_slug = plan_path
        .file_stem()
        .and_then(|s| s.to_str())
        .map(slugify_ascii)
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| "chapter".to_string());
    let chapter_id = format!("ch_{stem_slug}");

    let highlight_shots = shots
        .iter()
        .filter(|s| s.quality_tier == QualityTier::Highlight)
        .count();

    let project = ProjectV4 {
        schema: SCHEMA_PROJECT_V4.to_string(),
        chapter: Chapter {
            schema: "vcue.chapter/v4".to_string(),
            id: chapter_id,
            title: plan.title.clone(),
            fps: plan.fps,
            width: DEFAULT_WIDTH,
            height: DEFAULT_HEIGHT,
            shot_ids: shots.iter().map(|s| s.id.clone()).collect(),
            bgm_regions: Vec::new(),
            bgm_candidates: Vec::new(),
            selected_bgm_candidate_id: None,
            script: Vec::new(),
            bgm_mix: None,
            bgm_dips: Vec::new(),
        },
        lines,
        shots,
        takes: Vec::new(),
        repairs: Vec::new(),
        sheets,
        sets,
        objects: Vec::new(),
    };
    project
        .validate()
        .map_err(|e| format!("created plan project failed validation: {e}"))?;

    let mut history = ProjectHistoryV4::new();
    history.selected_shot_id = project.chapter.shot_ids.first().cloned();
    history.playhead_frame = 0;
    let preserved_plan_path = if plan_path.is_absolute() {
        plan_path.to_path_buf()
    } else {
        std::env::current_dir()
            .map(|cwd| cwd.join(plan_path))
            .unwrap_or_else(|_| plan_path.to_path_buf())
    };
    history.source_plan_path = Some(preserved_plan_path.to_string_lossy().into_owned());

    fs::create_dir_all(out_dir)
        .map_err(|e| format!("create output dir '{}': {e}", out_dir.display()))?;
    let scripts_dir = out_dir.join("scripts");
    fs::create_dir_all(&scripts_dir)
        .map_err(|e| format!("create scripts dir '{}': {e}", scripts_dir.display()))?;
    let plan_name = plan_path
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("chapter_plan.md");
    let copied_plan_path = scripts_dir.join(plan_name);
    fs::copy(plan_path, &copied_plan_path)
        .map_err(|e| format!("copy plan to '{}': {e}", copied_plan_path.display()))?;

    let mut sync_paths = save_v4_workspace_pair_with_fsync(out_dir, &project, &history, fsync_inline)?;
    sync_paths.push(copied_plan_path.clone());

    let models_path = out_dir.join(MODELS_V1_FILENAME);
    if !models_path.exists() {
        let catalog = ModelCatalog::default_pre_gpu();
        if fsync_inline {
            catalog
                .save_atomic(&models_path)
                .map_err(|e| format!("save {}: {e}", models_path.display()))?;
        } else {
            catalog
                .save_atomic_no_fsync(&models_path)
                .map_err(|e| format!("save {}: {e}", models_path.display()))?;
            sync_paths.push(models_path);
        }
    }

    let summary = PlanImportSummary {
        chapter_title: project.chapter.title.clone(),
        shots_imported: project.shots.len(),
        lines_imported: project.lines.len(),
        characters_imported: project.sheets.len(),
        highlight_shots,
        total_frames: project.total_frames(),
        copied_plan_path: Some(copied_plan_path),
    };
    Ok((project, history, summary, sync_paths))
}
