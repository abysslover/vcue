//! CLI command handlers for v0.0.4 sample generation, status inspection, and chapter export.

use crate::cmd_helpers::is_flag_true;
use crate::commands::{CommandOutcome, DispatchOptions};
use crate::v4_plan_import::create_project_from_markdown_plan;
use crate::v4_sample::create_gen09_sample_project;
use crate::v4_subtitles::export_v4_subtitles_srt;
use crate::v4_workflow::{export_v4_chapter_with_options, load_v4_workspace, ExportMode};
use serde_json::{json, Value};
use std::path::{Path, PathBuf};
use vcue_model::PROJECT_V4_FILENAME;

pub(crate) fn cmd_init_sample(
    root: &Path,
    args: &Value,
    opts: &DispatchOptions,
) -> CommandOutcome {
    let out_opt = args.get("out").and_then(|v| v.as_str());
    let resolved_out = out_opt
        .map(PathBuf::from)
        .unwrap_or_else(|| root.to_path_buf());

    if opts.dry_run {
        let data = json!({
            "status": "dry_run",
            "out_dir": resolved_out.display().to_string(),
        });
        let human = format!("init-sample (dry-run): out={}", resolved_out.display());
        return CommandOutcome::ok("init-sample", true, data, human);
    }

    let Some(out_str) = out_opt else {
        return CommandOutcome::err(
            "init-sample",
            2,
            false,
            "missing required flag --out <dir>",
        );
    };

    match create_gen09_sample_project(Path::new(out_str)) {
        Ok(report) => {
            let human = format!(
                "init-sample: created {} | shots={} takes={} candidates={}",
                report.root_dir.display(),
                report.shot_count,
                report.take_count,
                report.candidate_files.len()
            );
            CommandOutcome::ok(
                "init-sample",
                false,
                json!({"status": "ok", "report": report}),
                human,
            )
        }
        Err(e) => CommandOutcome::err("init-sample", 1, false, e),
    }
}

pub(crate) fn cmd_v4_export(
    root: &Path,
    args: &Value,
    opts: &DispatchOptions,
) -> CommandOutcome {
    let out_opt = args.get("out").and_then(|v| v.as_str());
    let mode = match args.get("mode").and_then(|v| v.as_str()) {
        None => ExportMode::FinalMaster,
        Some(raw) => match raw.trim().to_ascii_lowercase().as_str() {
            "final" | "final_master" | "master" => ExportMode::FinalMaster,
            "draft" | "draft_preview" | "preview" => ExportMode::DraftPreview,
            other => {
                return CommandOutcome::err(
                    "v4-export",
                    2,
                    opts.dry_run,
                    format!("invalid mode '{other}': expected final|draft"),
                );
            }
        },
    };

    let allow_overwrite = is_flag_true(args, "overwrite");

    if opts.dry_run {
        let data = json!({
            "status": "dry_run",
            "root": root.display().to_string(),
            "out": out_opt,
            "mode": mode,
            "overwrite": allow_overwrite,
        });
        let human = format!(
            "v4-export (dry-run): root={} out={} mode={:?} overwrite={}",
            root.display(),
            out_opt.unwrap_or("<unset>"),
            mode,
            allow_overwrite
        );
        return CommandOutcome::ok("v4-export", true, data, human);
    }

    let Some(out_str) = out_opt else {
        return CommandOutcome::err("v4-export", 2, false, "missing required flag --out <mp4>");
    };

    let (project, _history) = match load_v4_workspace(root) {
        Ok(loaded) => loaded,
        Err(e) => return CommandOutcome::err("v4-export", 1, false, e),
    };

    match export_v4_chapter_with_options(
        root,
        &project,
        Path::new(out_str),
        mode,
        allow_overwrite,
        None,
    ) {
        Ok(report) => {
            let human = format!(
                "v4-export: {} | frames={}/{} (verified={}) | shots={} | voice={} bgm={} | unapproved={}",
                report.output_mp4.display(),
                report.probed_frames,
                report.total_frames,
                report.verified_ok,
                report.shot_take_ids.len(),
                report.voice_count,
                report.bgm_count,
                report.unapproved_shots.len()
            );
            CommandOutcome::ok(
                "v4-export",
                false,
                json!({"status": "ok", "report": report}),
                human,
            )
        }
        Err(e) => CommandOutcome::err("v4-export", 1, false, e),
    }
}

pub(crate) fn cmd_v4_status(root: &Path, opts: &DispatchOptions) -> CommandOutcome {
    let project_path = root.join(PROJECT_V4_FILENAME);
    if opts.dry_run && !project_path.is_file() {
        let data = json!({
            "status": "dry_run",
            "root": root.display().to_string(),
            "project_present": false,
        });
        let human = format!(
            "v4-status (dry-run): root={} project_present=false",
            root.display()
        );
        return CommandOutcome::ok("v4-status", true, data, human);
    }

    let (project, history) = match load_v4_workspace(root) {
        Ok(loaded) => loaded,
        Err(e) => return CommandOutcome::err("v4-status", 1, opts.dry_run, e),
    };

    let spans = project.computed_shot_spans();
    let impact = project.compute_change_impact_on_disk(root);
    let mut unapproved_shots = Vec::new();
    let mut shots_json = Vec::with_capacity(spans.len());

    for span in &spans {
        if let Some(shot) = project.shot(&span.shot_id) {
            let approved = shot.is_selected_approved();
            if !approved {
                unapproved_shots.push(shot.id.clone());
            }
            let stale_status = impact.shot_statuses.get(&shot.id);
            shots_json.push(json!({
                "id": shot.id,
                "title": shot.title,
                "start_frame": span.start_frame,
                "end_frame": span.end_frame,
                "duration_frames": span.duration_frames,
                "selected_take_id": shot.selected_take_id,
                "approved_take_id": shot.approved_take_id,
                "approved": approved,
                "stale_status": stale_status,
            }));
        }
    }

    let undo_depth = history.undo_stack.len();
    let redo_depth = history.redo_stack.len();
    let total_frames = project.total_frames();

    let data = json!({
        "status": "ok",
        "root": root.display().to_string(),
        "chapter_id": project.chapter.id,
        "chapter_title": project.chapter.title,
        "fps": project.chapter.fps,
        "total_frames": total_frames,
        "shot_count": spans.len(),
        "take_count": project.takes.len(),
        "repair_count": project.repairs.len(),
        "shots": shots_json,
        "unapproved_shots": unapproved_shots,
        "stale_impact": impact,
        "undo_depth": undo_depth,
        "redo_depth": redo_depth,
    });

    let human = format!(
        "v4-status ({}): {} shots ({}f @ {}fps) | takes={} repairs={} | {} | unapproved={} | undo_depth={}",
        project.chapter.id,
        spans.len(),
        total_frames,
        project.chapter.fps,
        project.takes.len(),
        project.repairs.len(),
        impact.summary_ko,
        unapproved_shots.len(),
        undo_depth
    );

    CommandOutcome::ok("v4-status", opts.dry_run, data, human)
}

pub(crate) fn cmd_import_plan(
    root: &Path,
    args: &Value,
    opts: &DispatchOptions,
) -> CommandOutcome {
    let plan_opt = args.get("plan").and_then(|v| v.as_str());
    let out_opt = args.get("out").and_then(|v| v.as_str());
    let resolved_out = out_opt
        .map(PathBuf::from)
        .unwrap_or_else(|| root.to_path_buf());

    if opts.dry_run {
        let data = json!({
            "status": "dry_run",
            "plan": plan_opt,
            "out_dir": resolved_out.display().to_string(),
        });
        let human = format!(
            "import-plan (dry-run): plan={} out={}",
            plan_opt.unwrap_or("<unset>"),
            resolved_out.display()
        );
        return CommandOutcome::ok("import-plan", true, data, human);
    }

    let Some(plan_str) = plan_opt else {
        return CommandOutcome::err(
            "import-plan",
            2,
            false,
            "missing required flag --plan <path.md>",
        );
    };
    let out_dir = match out_opt {
        Some(s) => PathBuf::from(s),
        None if opts.root.is_some() => root.to_path_buf(),
        None => {
            return CommandOutcome::err("import-plan", 2, false, "missing required flag --out <dir>");
        }
    };

    match create_project_from_markdown_plan(Path::new(plan_str), &out_dir) {
        Ok((_project, _history, summary)) => {
            let project_path = out_dir.join(PROJECT_V4_FILENAME);
            let human = format!(
                "import-plan: {} | shots={} (highlight={}) | lines={} | chars={} | {}f -> {}",
                summary.chapter_title,
                summary.shots_imported,
                summary.highlight_shots,
                summary.lines_imported,
                summary.characters_imported,
                summary.total_frames,
                project_path.display()
            );
            CommandOutcome::ok(
                "import-plan",
                false,
                json!({
                    "status": "ok",
                    "project_path": project_path.display().to_string(),
                    "summary": summary,
                }),
                human,
            )
        }
        Err(e) => CommandOutcome::err("import-plan", 1, false, e),
    }
}

pub(crate) fn cmd_export_subtitles(
    root: &Path,
    args: &Value,
    opts: &DispatchOptions,
) -> CommandOutcome {
    let out_opt = args.get("out").and_then(|v| v.as_str());
    if opts.dry_run {
        let data = json!({
            "status": "dry_run",
            "root": root.display().to_string(),
            "out": out_opt,
        });
        let human = format!(
            "export-subtitles (dry-run): root={} out={}",
            root.display(),
            out_opt.unwrap_or("<unset>")
        );
        return CommandOutcome::ok("export-subtitles", true, data, human);
    }

    let Some(out_str) = out_opt else {
        return CommandOutcome::err(
            "export-subtitles",
            2,
            false,
            "missing required flag --out <file.srt>",
        );
    };

    let (project, _history) = match load_v4_workspace(root) {
        Ok(loaded) => loaded,
        Err(e) => return CommandOutcome::err("export-subtitles", 1, false, e),
    };

    let out_path = PathBuf::from(out_str);
    match export_v4_subtitles_srt(root, &project, &out_path) {
        Ok(cue_count) => {
            let human = format!(
                "export-subtitles: {} ({cue_count} cues)",
                out_path.display()
            );
            CommandOutcome::ok(
                "export-subtitles",
                false,
                json!({
                    "status": "ok",
                    "output_srt": out_path.display().to_string(),
                    "cue_count": cue_count,
                }),
                human,
            )
        }
        Err(e) => CommandOutcome::err("export-subtitles", 1, false, e),
    }
}
