//! Non-destructive positional `add-shot` command (`--before <shot_id>` | `--after <shot_id>`).
//!
//! Inserts a new `Shot` into a v4 workspace under `WorkspaceLockGuard`, preserving all existing
//! shot IDs, takes, selections, approvals, lines, repairs, and never touching `vcue_remarks.json`
//! or `vcue_cluster.json`. Records an undo entry in `vcue_history.json` so `undo_v4` cleanly
//! reverts the insertion, and supports `--dry-run` with exact timeline shift previews.

use crate::cmd_helpers::parse_bool_flag;
use crate::commands::{CommandOutcome, DispatchOptions};
use crate::v4_plan_text::sanitize_plan_text;
use crate::v4_workflow::{load_v4_workspace, save_v4_workspace_pair_unlocked};
use crate::v4_workspace_merge::WorkspaceLockGuard;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::BTreeSet;
use std::path::Path;
use vcue_model::{ProjectHistoryV4, ProjectV4, QualityTier, Shot};

const DEFAULT_ADD_SHOT_SECS: u32 = 5;
const MAX_SHOT_DURATION_SECS: u32 = 600;
const MAX_SHOT_ID_LEN: usize = 64;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "mode", rename_all = "snake_case")]
pub enum ShotInsertPosition {
    Before { anchor_shot_id: String },
    After { anchor_shot_id: String },
    End,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AddShotRequest {
    pub position: ShotInsertPosition,
    pub shot_id: Option<String>,
    pub title: Option<String>,
    pub direction: String,
    pub duration_frames: Option<u32>,
    pub duration_sec: Option<f64>,
    pub quality_tier: QualityTier,
    pub act_label: Option<String>,
    pub part_label: Option<String>,
    pub no_first_frame: bool,
}

impl Default for AddShotRequest {
    fn default() -> Self {
        Self {
            position: ShotInsertPosition::End,
            shot_id: None,
            title: None,
            direction: String::new(),
            duration_frames: None,
            duration_sec: None,
            quality_tier: QualityTier::Standard,
            act_label: None,
            part_label: None,
            no_first_frame: false,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ShiftedShotSpan {
    pub shot_id: String,
    pub old_index: usize,
    pub new_index: usize,
    pub old_start_frame: u32,
    pub new_start_frame: u32,
    pub old_start_tc: String,
    pub new_start_tc: String,
    pub delta_frames: u32,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AddShotReport {
    pub shot_id: String,
    pub title: String,
    pub insert_index: usize,
    pub duration_frames: u32,
    pub quality_tier: QualityTier,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub act_label: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub part_label: Option<String>,
    pub no_first_frame: bool,
    pub fps: u32,
    pub new_shot_start_frame: u32,
    pub new_shot_start_tc: String,
    pub previous_total_frames: u32,
    pub new_total_frames: u32,
    pub previous_shot_count: usize,
    pub new_shot_count: usize,
    pub existing_shots_modified: usize,
    pub existing_takes_modified: usize,
    pub remarks_modified: usize,
    pub shifted_shots: Vec<ShiftedShotSpan>,
    pub undo_depth: usize,
}

/// Formats a 0-based frame index at `fps` as `MM:SS:FF`.
pub fn format_shot_tc(frame: u32, fps: u32) -> String {
    let f = fps.max(1);
    let total_sec = frame / f;
    let rem = frame % f;
    let mm = total_sec / 60;
    let ss = total_sec % 60;
    format!("{mm:02}:{ss:02}:{rem:02}")
}

/// Validates that a user-supplied `shot_id` is non-empty, bounded in length, free of path
/// separators or traversal sequences, and composed strictly of safe identifier characters.
pub fn validate_safe_shot_id(raw: &str) -> Result<String, String> {
    if raw.is_empty() || raw != raw.trim() {
        return Err("invalid shot id: must be non-empty with no leading or trailing whitespace".into());
    }
    if raw.len() > MAX_SHOT_ID_LEN {
        return Err(format!(
            "invalid shot id '{raw}': length {} exceeds max {MAX_SHOT_ID_LEN}",
            raw.len()
        ));
    }
    if raw.starts_with('-') || raw.starts_with('.') {
        return Err(format!(
            "invalid shot id '{raw}': must not start with '-' or '.'"
        ));
    }
    if raw.contains("..") {
        return Err(format!("invalid shot id '{raw}': must not contain '..'"));
    }
    if !raw
        .chars()
        .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-'))
    {
        return Err(format!(
            "invalid shot id '{raw}': allowed characters are ASCII letters, digits, '.', '_', '-'"
        ));
    }
    Ok(raw.to_string())
}

fn next_auto_shot_id(existing: &BTreeSet<String>) -> String {
    let mut n = 1usize;
    loop {
        let candidate = format!("shot_{n:02}");
        if !existing.contains(&candidate) {
            return candidate;
        }
        n += 1;
    }
}

fn resolve_duration_frames(fps: u32, req: &AddShotRequest) -> Result<u32, String> {
    let eff_fps = fps.max(1);
    let max_frames = eff_fps.saturating_mul(MAX_SHOT_DURATION_SECS);
    match (req.duration_frames, req.duration_sec) {
        (Some(_), Some(_)) => Err("cannot combine --duration-frames with --duration-sec".into()),
        (Some(frames), None) => {
            if frames == 0 || frames > max_frames {
                return Err(format!(
                    "invalid --duration-frames {frames}: expected 1..={max_frames}"
                ));
            }
            Ok(frames)
        }
        (None, Some(sec)) => {
            if !sec.is_finite() || sec <= 0.0 {
                return Err(format!(
                    "invalid --duration-sec {sec}: expected finite positive number"
                ));
            }
            let raw = (sec * eff_fps as f64).round();
            if !raw.is_finite() || raw < 1.0 || raw > max_frames as f64 {
                return Err(format!(
                    "invalid --duration-sec {sec}: resolves outside 1..={max_frames} frames at {eff_fps}fps"
                ));
            }
            Ok(raw as u32)
        }
        (None, None) => Ok(eff_fps.saturating_mul(DEFAULT_ADD_SHOT_SECS)),
    }
}

fn clean_optional_label(raw: Option<&str>) -> Option<String> {
    raw.map(|s| sanitize_plan_text(s).trim().to_string())
        .filter(|s| !s.is_empty())
}

/// Computes the exact `Shot` and `AddShotReport` for inserting into `project` without mutating
/// `project`, `history`, or disk.
pub fn plan_add_shot_in_project(
    project: &ProjectV4,
    history: &ProjectHistoryV4,
    req: &AddShotRequest,
) -> Result<(Shot, AddShotReport), String> {
    let insert_index = match &req.position {
        ShotInsertPosition::Before { anchor_shot_id } => project
            .chapter
            .shot_ids
            .iter()
            .position(|id| id == anchor_shot_id)
            .ok_or_else(|| {
                format!("anchor shot '{anchor_shot_id}' not found in chapter timeline")
            })?,
        ShotInsertPosition::After { anchor_shot_id } => project
            .chapter
            .shot_ids
            .iter()
            .position(|id| id == anchor_shot_id)
            .map(|pos| pos + 1)
            .ok_or_else(|| {
                format!("anchor shot '{anchor_shot_id}' not found in chapter timeline")
            })?,
        ShotInsertPosition::End => project.chapter.shot_ids.len(),
    };

    let existing_ids: BTreeSet<String> = project
        .shots
        .iter()
        .map(|s| s.id.clone())
        .chain(project.chapter.shot_ids.iter().cloned())
        .collect();

    let (shot_id, custom_id_supplied) = match req.shot_id.as_deref() {
        Some(raw) => {
            let valid = validate_safe_shot_id(raw)?;
            if existing_ids.contains(&valid) {
                return Err(format!("shot id '{valid}' already exists in workspace"));
            }
            (valid, true)
        }
        None => (next_auto_shot_id(&existing_ids), false),
    };

    let fps = project.chapter.fps.max(1);
    let duration_frames = resolve_duration_frames(fps, req)?;

    let title = clean_optional_label(req.title.as_deref()).unwrap_or_else(|| {
        if custom_id_supplied {
            shot_id.clone()
        } else {
            format!("Shot {}", project.chapter.shot_ids.len() + 1)
        }
    });
    let direction = sanitize_plan_text(&req.direction).trim().to_string();
    let act_label = clean_optional_label(req.act_label.as_deref());
    let part_label = clean_optional_label(req.part_label.as_deref());

    let before_spans = project.computed_shot_spans();
    let previous_total_frames = project.total_frames();
    let previous_shot_count = project.chapter.shot_ids.len();
    let new_shot_start_frame = before_spans
        .get(insert_index)
        .map(|s| s.start_frame)
        .unwrap_or(previous_total_frames);
    let new_shot_start_tc = format_shot_tc(new_shot_start_frame, fps);
    let new_total_frames = previous_total_frames.saturating_add(duration_frames);

    let shifted_shots: Vec<ShiftedShotSpan> = before_spans
        .iter()
        .enumerate()
        .skip(insert_index)
        .map(|(idx, span)| {
            let old_start_frame = span.start_frame;
            let new_start_frame = old_start_frame.saturating_add(duration_frames);
            ShiftedShotSpan {
                shot_id: span.shot_id.clone(),
                old_index: idx,
                new_index: idx + 1,
                old_start_frame,
                new_start_frame,
                old_start_tc: format_shot_tc(old_start_frame, fps),
                new_start_tc: format_shot_tc(new_start_frame, fps),
                delta_frames: duration_frames,
            }
        })
        .collect();

    let shot = Shot {
        id: shot_id.clone(),
        title: title.clone(),
        direction,
        duration_frames,
        lines: Vec::new(),
        sheet_ids: Vec::new(),
        selected_take_id: None,
        approved_take_id: None,
        quality_tier: req.quality_tier,
        blocking: None,
        first_frames: Vec::new(),
        selected_first_frame_id: None,
        approved_first_frame_id: None,
        no_first_frame: req.no_first_frame,
        part_label: part_label.clone(),
        act_label: act_label.clone(),
    };

    let report = AddShotReport {
        shot_id,
        title,
        insert_index,
        duration_frames,
        quality_tier: req.quality_tier,
        act_label,
        part_label,
        no_first_frame: req.no_first_frame,
        fps,
        new_shot_start_frame,
        new_shot_start_tc,
        previous_total_frames,
        new_total_frames,
        previous_shot_count,
        new_shot_count: previous_shot_count + 1,
        existing_shots_modified: 0,
        existing_takes_modified: 0,
        remarks_modified: 0,
        shifted_shots,
        undo_depth: history.undo_stack.len(),
    };

    Ok((shot, report))
}

/// Inserts a new shot into `project` at the requested position, pushes an undo snapshot onto
/// `history`, and validates `project.validate()`.
pub fn insert_shot_in_project(
    project: &mut ProjectV4,
    history: &mut ProjectHistoryV4,
    req: &AddShotRequest,
) -> Result<AddShotReport, String> {
    let (new_shot, mut report) = plan_add_shot_in_project(project, history, req)?;
    let pre_snapshot = project.clone();

    project.shots.push(new_shot);
    project
        .chapter
        .shot_ids
        .insert(report.insert_index, report.shot_id.clone());

    if let Err(e) = project.validate() {
        *project = pre_snapshot;
        return Err(format!("inserted shot failed project validation: {e}"));
    }

    history.push_undo(
        format!("Add shot: {} ({})", report.shot_id, report.title),
        pre_snapshot,
    );
    report.undo_depth = history.undo_stack.len();
    Ok(report)
}

/// Computes the dry-run insertion plan for `workspace_dir` without acquiring a write lock or
/// modifying any file on disk.
pub fn dry_run_add_shot_in_workspace(
    workspace_dir: &Path,
    req: &AddShotRequest,
) -> Result<AddShotReport, String> {
    let (project, history) = load_v4_workspace(workspace_dir)?;
    let (_shot, report) = plan_add_shot_in_project(&project, &history, req)?;
    Ok(report)
}

/// Inserts a new shot in `workspace_dir` under `WorkspaceLockGuard`, recording an undo entry
/// and saving `vcue_project.json` + `vcue_history.json` atomically without touching
/// `vcue_remarks.json` or `vcue_cluster.json`.
pub fn add_shot_in_workspace(
    workspace_dir: &Path,
    req: &AddShotRequest,
) -> Result<AddShotReport, String> {
    let _lock = WorkspaceLockGuard::acquire(workspace_dir)?;
    let (mut project, mut history) = load_v4_workspace(workspace_dir)?;
    let report = insert_shot_in_project(&mut project, &mut history, req)?;
    save_v4_workspace_pair_unlocked(workspace_dir, &project, &history)?;
    Ok(report)
}

const ALLOWED_ADD_SHOT_KEYS: &[&str] = &[
    "before",
    "after",
    "id",
    "title",
    "direction",
    "duration_frames",
    "duration_sec",
    "tier",
    "act_label",
    "part_label",
    "no_first_frame",
];

fn parse_opt_value_string(args: &Value, key: &str, flag: &str) -> Result<Option<String>, String> {
    let Some(val) = args.get(key) else {
        return Ok(None);
    };
    match val {
        Value::Null => Ok(None),
        Value::String(s) => Ok(Some(s.clone())),
        Value::Number(n) => Ok(Some(n.to_string())),
        Value::Bool(_) => Err(format!("flag {flag} requires a value")),
        other => Err(format!("flag {flag} expects a string value, got {other}")),
    }
}

fn parse_opt_non_empty_string(args: &Value, key: &str, flag: &str) -> Result<Option<String>, String> {
    let Some(raw) = parse_opt_value_string(args, key, flag)? else {
        return Ok(None);
    };
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err(format!("flag {flag} requires a non-empty value"));
    }
    Ok(Some(trimmed.to_string()))
}

fn parse_opt_u32_flag(args: &Value, key: &str, flag: &str) -> Result<Option<u32>, String> {
    let Some(val) = args.get(key) else {
        return Ok(None);
    };
    match val {
        Value::Null => Ok(None),
        Value::Number(n) => {
            let u = n
                .as_u64()
                .ok_or_else(|| format!("flag {flag} expects a positive integer, got {n}"))?;
            u32::try_from(u)
                .map(Some)
                .map_err(|_| format!("flag {flag} value {u} exceeds u32 range"))
        }
        Value::String(s) => s
            .trim()
            .parse::<u32>()
            .map(Some)
            .map_err(|_| format!("flag {flag} expects a positive integer, got '{s}'")),
        _ => Err(format!("flag {flag} requires a positive integer value")),
    }
}

fn parse_opt_f64_flag(args: &Value, key: &str, flag: &str) -> Result<Option<f64>, String> {
    let Some(val) = args.get(key) else {
        return Ok(None);
    };
    match val {
        Value::Null => Ok(None),
        Value::Number(n) => n
            .as_f64()
            .ok_or_else(|| format!("flag {flag} expects a finite number, got {n}"))
            .map(Some),
        Value::String(s) => s
            .trim()
            .parse::<f64>()
            .map(Some)
            .map_err(|_| format!("flag {flag} expects a number, got '{s}'")),
        _ => Err(format!("flag {flag} requires a numeric value")),
    }
}

fn parse_add_shot_tier(raw: &str) -> Result<QualityTier, String> {
    match raw.trim().to_ascii_lowercase().as_str() {
        "draft" => Ok(QualityTier::Draft),
        "standard" | "std" => Ok(QualityTier::Standard),
        "highlight" | "hero" => Ok(QualityTier::Highlight),
        other => Err(format!(
            "invalid --tier '{other}': expected standard|highlight|hero (or draft)"
        )),
    }
}

fn parse_add_shot_request(args: &Value) -> Result<AddShotRequest, String> {
    if let Some(map) = args.as_object() {
        for key in map.keys() {
            if !ALLOWED_ADD_SHOT_KEYS.contains(&key.as_str()) {
                return Err(format!("unknown flag '--{}'", key.replace('_', "-")));
            }
        }
    }

    let before = parse_opt_non_empty_string(args, "before", "--before")?;
    let after = parse_opt_non_empty_string(args, "after", "--after")?;
    let position = match (before, after) {
        (Some(_), Some(_)) => return Err("cannot combine --before with --after".into()),
        (Some(anchor_shot_id), None) => ShotInsertPosition::Before { anchor_shot_id },
        (None, Some(anchor_shot_id)) => ShotInsertPosition::After { anchor_shot_id },
        (None, None) => ShotInsertPosition::End,
    };

    let shot_id = parse_opt_value_string(args, "id", "--id")?;
    let title = parse_opt_value_string(args, "title", "--title")?;
    let direction = parse_opt_value_string(args, "direction", "--direction")?.unwrap_or_default();
    let duration_frames = parse_opt_u32_flag(args, "duration_frames", "--duration-frames")?;
    let duration_sec = parse_opt_f64_flag(args, "duration_sec", "--duration-sec")?;
    if duration_frames.is_some() && duration_sec.is_some() {
        return Err("cannot combine --duration-frames with --duration-sec".into());
    }
    let quality_tier = match parse_opt_non_empty_string(args, "tier", "--tier")? {
        Some(raw) => parse_add_shot_tier(&raw)?,
        None => QualityTier::Standard,
    };
    let act_label = parse_opt_value_string(args, "act_label", "--act-label")?;
    let part_label = parse_opt_value_string(args, "part_label", "--part-label")?;
    let no_first_frame = parse_bool_flag(args, "no_first_frame", "--no-first-frame")?;

    Ok(AddShotRequest {
        position,
        shot_id,
        title,
        direction,
        duration_frames,
        duration_sec,
        quality_tier,
        act_label,
        part_label,
        no_first_frame,
    })
}

fn format_add_shot_human(report: &AddShotReport, dry_run: bool) -> String {
    let tag = if dry_run { "add-shot (dry-run)" } else { "add-shot" };
    let mut lines = vec![format!(
        "{tag}: shot={} title='{}' index={} ({}f @ {}fps, start={}f/{}, tier={}) | total_frames={}->{} | shifted={} | existing_shots_modified=0 existing_takes_modified=0 remarks_modified=0 | undo_depth={}",
        report.shot_id,
        report.title,
        report.insert_index,
        report.duration_frames,
        report.fps,
        report.new_shot_start_frame,
        report.new_shot_start_tc,
        report.quality_tier.as_str(),
        report.previous_total_frames,
        report.new_total_frames,
        report.shifted_shots.len(),
        report.undo_depth,
    )];
    if dry_run && !report.shifted_shots.is_empty() {
        lines.push("Shifted subsequent shots:".to_string());
        for s in &report.shifted_shots {
            lines.push(format!(
                "  [{}->{}] {} : {}f ({}) -> {}f ({}) (+{}f)",
                s.old_index,
                s.new_index,
                s.shot_id,
                s.old_start_frame,
                s.old_start_tc,
                s.new_start_frame,
                s.new_start_tc,
                s.delta_frames
            ));
        }
    }
    lines.join("\n")
}

pub(crate) fn cmd_add_shot(root: &Path, args: &Value, opts: &DispatchOptions) -> CommandOutcome {
    let req = match parse_add_shot_request(args) {
        Ok(r) => r,
        Err(msg) => return CommandOutcome::err("add-shot", 2, opts.dry_run, msg),
    };

    if opts.dry_run {
        return match dry_run_add_shot_in_workspace(root, &req) {
            Ok(report) => {
                let human = format_add_shot_human(&report, true);
                CommandOutcome::ok(
                    "add-shot",
                    true,
                    json!({ "status": "dry_run", "result": report }),
                    human,
                )
            }
            Err(e) => CommandOutcome::err("add-shot", 1, true, e),
        };
    }

    match add_shot_in_workspace(root, &req) {
        Ok(report) => {
            let human = format_add_shot_human(&report, false);
            CommandOutcome::ok(
                "add-shot",
                false,
                json!({ "status": "ok", "result": report }),
                human,
            )
        }
        Err(e) => CommandOutcome::err("add-shot", 1, false, e),
    }
}
