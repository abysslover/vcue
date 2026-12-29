//! CLI command handlers for v0.0.4 sample generation, status inspection, and chapter export.

use crate::cmd_helpers::{is_flag_true, parse_bool_flag};
use crate::commands::{CommandOutcome, DispatchOptions};
use crate::v4_bgm_ops::rename_chapter_bgm_candidate;
use crate::v4_plan_import::create_project_from_markdown_plan;
use crate::v4_sample::create_gen09_sample_project;
use crate::v4_subtitles::export_v4_subtitles_srt_for_part;
use crate::v4_take_import::{
    import_take_for_shot_with_config, import_takes_from_dir_with_config, TakeImportOptions,
};
use crate::v4_voice_import::{import_voice_for_line, import_voices_from_dir};
use crate::v4_workflow::{export_v4_chapter_for_part, load_v4_workspace, ExportMode};
use crate::v4_workspace_merge::{load_v4_workspace_for_merge, save_v4_workspace_pair_merging_disk};
use serde_json::{json, Value};
use std::path::{Path, PathBuf};
use vcue_model::PROJECT_V4_FILENAME;

fn arg_as_string(args: &Value, key: &str) -> Option<String> {
    match args.get(key)? {
        Value::String(s) => {
            let t = s.trim();
            (!t.is_empty()).then(|| t.to_string())
        }
        Value::Number(n) => Some(n.to_string()),
        _ => None,
    }
}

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
    let part_opt = arg_as_string(args, "part");

    if opts.dry_run {
        let data = json!({
            "status": "dry_run",
            "root": root.display().to_string(),
            "out": out_opt,
            "mode": mode,
            "overwrite": allow_overwrite,
            "part": part_opt,
        });
        let human = format!(
            "v4-export (dry-run): root={} out={} mode={:?} overwrite={} part={}",
            root.display(),
            out_opt.unwrap_or("<unset>"),
            mode,
            allow_overwrite,
            part_opt.as_deref().unwrap_or("<all>")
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

    match export_v4_chapter_for_part(
        root,
        &project,
        Path::new(out_str),
        mode,
        allow_overwrite,
        part_opt.as_deref(),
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
    let part_opt = arg_as_string(args, "part");
    if opts.dry_run {
        let data = json!({
            "status": "dry_run",
            "root": root.display().to_string(),
            "out": out_opt,
            "part": part_opt,
        });
        let human = format!(
            "export-subtitles (dry-run): root={} out={} part={}",
            root.display(),
            out_opt.unwrap_or("<unset>"),
            part_opt.as_deref().unwrap_or("<all>")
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
    match export_v4_subtitles_srt_for_part(root, &project, &out_path, part_opt.as_deref()) {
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
                    "part": part_opt,
                }),
                human,
            )
        }
        Err(e) => CommandOutcome::err("export-subtitles", 1, false, e),
    }
}

const ALLOWED_IMPORT_TAKE_KEYS: &[&str] = &[
    "shot",
    "video",
    "dir",
    "approve",
    "changed_only",
    "keep_selection",
];

pub(crate) fn cmd_import_take(
    root: &Path,
    args: &Value,
    opts: &DispatchOptions,
) -> CommandOutcome {
    if let Some(map) = args.as_object() {
        for key in map.keys() {
            if !ALLOWED_IMPORT_TAKE_KEYS.contains(&key.as_str()) {
                return CommandOutcome::err(
                    "import-take",
                    2,
                    opts.dry_run,
                    format!("unknown flag '--{}'", key.replace('_', "-")),
                );
            }
        }
    }

    let shot_opt = args.get("shot").and_then(|v| v.as_str()).map(str::trim).filter(|s| !s.is_empty());
    let video_opt = args.get("video").and_then(|v| v.as_str()).map(str::trim).filter(|s| !s.is_empty());
    let dir_opt = args.get("dir").and_then(|v| v.as_str()).map(str::trim).filter(|s| !s.is_empty());
    let approve = match parse_bool_flag(args, "approve", "--approve") {
        Ok(b) => b,
        Err(msg) => return CommandOutcome::err("import-take", 2, opts.dry_run, msg),
    };
    let changed_only = match parse_bool_flag(args, "changed_only", "--changed-only") {
        Ok(b) => b,
        Err(msg) => return CommandOutcome::err("import-take", 2, opts.dry_run, msg),
    };
    let keep_selection = match parse_bool_flag(args, "keep_selection", "--keep-selection") {
        Ok(b) => b,
        Err(msg) => return CommandOutcome::err("import-take", 2, opts.dry_run, msg),
    };

    if dir_opt.is_some() && (shot_opt.is_some() || video_opt.is_some()) {
        return CommandOutcome::err(
            "import-take",
            2,
            opts.dry_run,
            "cannot combine --dir with --shot/--video",
        );
    }

    if approve && keep_selection {
        return CommandOutcome::err(
            "import-take",
            2,
            opts.dry_run,
            "cannot combine --approve with --keep-selection",
        );
    }

    if opts.dry_run {
        let mode = if dir_opt.is_some() { "dir" } else { "shot" };
        let mut data = json!({
            "status": "dry_run",
            "mode": mode,
            "root": root.display().to_string(),
            "shot": shot_opt,
            "video": video_opt,
            "dir": dir_opt,
            "approve": approve,
            "changed_only": changed_only,
        });
        let human = if keep_selection {
            if let Some(obj) = data.as_object_mut() {
                obj.insert("keep_selection".to_string(), json!(true));
            }
            format!(
                "import-take (dry-run): mode={mode} root={} shot={} video={} dir={} approve={approve} changed_only={changed_only} keep_selection=true (keeps current selection and approval; shots with no selected take remain unselected)",
                root.display(),
                shot_opt.unwrap_or("<unset>"),
                video_opt.unwrap_or("<unset>"),
                dir_opt.unwrap_or("<unset>")
            )
        } else {
            format!(
                "import-take (dry-run): mode={mode} root={} shot={} video={} dir={} approve={approve} changed_only={changed_only}",
                root.display(),
                shot_opt.unwrap_or("<unset>"),
                video_opt.unwrap_or("<unset>"),
                dir_opt.unwrap_or("<unset>")
            )
        };
        return CommandOutcome::ok("import-take", true, data, human);
    }

    let cfg = TakeImportOptions {
        approve,
        changed_only,
        keep_selection,
    };

    if let Some(dir_str) = dir_opt {
        return match import_takes_from_dir_with_config(root, Path::new(dir_str), cfg) {
            Ok(summary) => {
                let keep_suffix = if keep_selection {
                    ", keep_selection=true"
                } else {
                    ""
                };
                let human = format!(
                    "import-take: imported {} shot(s) from {} (unchanged={}, skipped={}, remarks_fixed={}, approve={approve}{keep_suffix})",
                    summary.imported.len(),
                    dir_str,
                    summary.unchanged_shots.len(),
                    summary.skipped_files.len(),
                    summary.total_remarks_marked_fixed
                );
                let data = if keep_selection {
                    json!({ "status": "ok", "keep_selection": true, "summary": summary })
                } else {
                    json!({ "status": "ok", "summary": summary })
                };
                CommandOutcome::ok("import-take", false, data, human)
            }
            Err(e) => CommandOutcome::err("import-take", 1, false, e),
        };
    }

    let Some(shot_id) = shot_opt else {
        return CommandOutcome::err(
            "import-take",
            2,
            false,
            "missing required flags: specify --shot <shot_id> --video <file.mp4> OR --dir <folder>",
        );
    };
    let Some(video_str) = video_opt else {
        return CommandOutcome::err(
            "import-take",
            2,
            false,
            "missing required flag --video <file.mp4> with --shot",
        );
    };

    match import_take_for_shot_with_config(root, shot_id, Path::new(video_str), cfg) {
        Ok(Some(item)) => {
            let keep_suffix = if keep_selection {
                ", keep_selection=true"
            } else {
                ""
            };
            let human = format!(
                "import-take: shot={} take={} ({}f, planned={}f, approve={}, remarks_fixed={}{keep_suffix}) -> {}",
                item.shot_id,
                item.take_id,
                item.frame_count,
                item.planned_duration_frames,
                item.approved,
                item.remarks_marked_fixed,
                item.video_rel_path
            );
            CommandOutcome::ok(
                "import-take",
                false,
                json!({ "status": "ok", "item": item }),
                human,
            )
        }
        Ok(None) => {
            let data = if keep_selection {
                json!({ "status": "ok", "unchanged": true, "shot_id": shot_id, "keep_selection": true })
            } else {
                json!({ "status": "ok", "unchanged": true, "shot_id": shot_id })
            };
            CommandOutcome::ok(
                "import-take",
                false,
                data,
                format!("import-take: shot={shot_id} unchanged (skipped)"),
            )
        }
        Err(e) => CommandOutcome::err("import-take", 1, false, e),
    }
}

pub(crate) fn cmd_import_voice(
    root: &Path,
    args: &Value,
    opts: &DispatchOptions,
) -> CommandOutcome {
    let line_opt = args.get("line").and_then(|v| v.as_str()).map(str::trim).filter(|s| !s.is_empty());
    let audio_opt = args.get("audio").and_then(|v| v.as_str()).map(str::trim).filter(|s| !s.is_empty());
    let dir_opt = args.get("dir").and_then(|v| v.as_str()).map(str::trim).filter(|s| !s.is_empty());
    let changed_only = is_flag_true(args, "changed_only");

    if dir_opt.is_some() && (line_opt.is_some() || audio_opt.is_some()) {
        return CommandOutcome::err(
            "import-voice",
            2,
            opts.dry_run,
            "cannot combine --dir with --line/--audio",
        );
    }

    if opts.dry_run {
        let mode = if dir_opt.is_some() { "dir" } else { "line" };
        let data = json!({
            "status": "dry_run",
            "mode": mode,
            "root": root.display().to_string(),
            "line": line_opt,
            "audio": audio_opt,
            "dir": dir_opt,
            "changed_only": changed_only,
        });
        let human = format!(
            "import-voice (dry-run): mode={mode} root={} line={} audio={} dir={} changed_only={changed_only}",
            root.display(),
            line_opt.unwrap_or("<unset>"),
            audio_opt.unwrap_or("<unset>"),
            dir_opt.unwrap_or("<unset>")
        );
        return CommandOutcome::ok("import-voice", true, data, human);
    }

    if let Some(dir_str) = dir_opt {
        return match import_voices_from_dir(root, Path::new(dir_str), changed_only) {
            Ok(summary) => {
                let human = format!(
                    "import-voice: imported {} line(s) from {} (unchanged={}, skipped={})",
                    summary.imported.len(),
                    dir_str,
                    summary.unchanged_lines.len(),
                    summary.skipped_files.len()
                );
                CommandOutcome::ok(
                    "import-voice",
                    false,
                    json!({ "status": "ok", "summary": summary }),
                    human,
                )
            }
            Err(e) => CommandOutcome::err("import-voice", 1, false, e),
        };
    }

    let Some(line_id) = line_opt else {
        return CommandOutcome::err(
            "import-voice",
            2,
            false,
            "missing required flags: specify --line <line_id> --audio <file.wav> OR --dir <folder>",
        );
    };
    let Some(audio_str) = audio_opt else {
        return CommandOutcome::err(
            "import-voice",
            2,
            false,
            "missing required flag --audio <file.wav> with --line",
        );
    };

    match import_voice_for_line(root, line_id, Path::new(audio_str), changed_only) {
        Ok(Some(item)) => {
            let human = format!(
                "import-voice: line={} ({}ms @ {}Hz/{}ch) -> {}",
                item.line_id, item.duration_ms, item.sample_rate, item.channels, item.audio_rel_path
            );
            CommandOutcome::ok(
                "import-voice",
                false,
                json!({ "status": "ok", "item": item }),
                human,
            )
        }
        Ok(None) => CommandOutcome::ok(
            "import-voice",
            false,
            json!({ "status": "ok", "unchanged": true, "line_id": line_id }),
            format!("import-voice: line={line_id} unchanged (skipped)"),
        ),
        Err(e) => CommandOutcome::err("import-voice", 1, false, e),
    }
}

pub(crate) fn cmd_bgm_label(
    root: &Path,
    args: &Value,
    opts: &DispatchOptions,
) -> CommandOutcome {
    let id_opt = arg_as_string(args, "id");
    let label_opt = arg_as_string(args, "label");

    if opts.dry_run {
        let data = json!({
            "status": "dry_run",
            "root": root.display().to_string(),
            "id": id_opt,
            "label": label_opt,
        });
        let human = format!(
            "bgm-label (dry-run): root={} id={} label={}",
            root.display(),
            id_opt.as_deref().unwrap_or("<unset>"),
            label_opt.as_deref().unwrap_or("<unset>")
        );
        return CommandOutcome::ok("bgm-label", true, data, human);
    }

    let Some(cand_id) = id_opt else {
        return CommandOutcome::err("bgm-label", 2, false, "missing required flag --id <cand_id>");
    };
    let Some(new_label) = label_opt else {
        return CommandOutcome::err(
            "bgm-label",
            2,
            false,
            "missing required flag --label <new_label>",
        );
    };

    let (mut project, mut history, base_project, base_sha) = match load_v4_workspace_for_merge(root) {
        Ok(loaded) => loaded,
        Err(e) => return CommandOutcome::err("bgm-label", 1, false, e),
    };

    let clean_label = match rename_chapter_bgm_candidate(&mut project, &mut history, &cand_id, &new_label) {
        Ok(lbl) => lbl,
        Err(e) => return CommandOutcome::err("bgm-label", 1, false, e),
    };

    if let Err(e) = save_v4_workspace_pair_merging_disk(root, Some(&base_project), base_sha.as_deref(), &mut project, &mut history) {
        return CommandOutcome::err("bgm-label", 1, false, e);
    }

    CommandOutcome::ok(
        "bgm-label",
        false,
        json!({ "status": "ok", "id": cand_id, "label": clean_label }),
        format!("bgm-label: {cand_id} -> {clean_label}"),
    )
}
