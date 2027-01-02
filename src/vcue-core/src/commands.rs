//! Command dispatcher and CLI argument runner wiring all VCUE Layer-0 and Layer-1 components.

use crate::cmd_helpers::{
    default_cluster, is_flag_true, parse_cli_flags_for_command, resolve_input_path,
    resolve_splice_span, run_audio_from_timeline, run_audio_self_test, run_audio_wav,
    sample_timeline,
};
use crate::import_director::{import_director_episode, validate_episode_id};
use crate::registry::{all_commands, find_command, format_command_help_text, format_help_text};
use crate::v4_cli::{
    cmd_bgm_label, cmd_export_subtitles, cmd_import_plan, cmd_import_take, cmd_import_voice,
    cmd_init_sample, cmd_v4_export, cmd_v4_status,
};
use crate::v4_cli_batch_queue::cmd_render_batch_queue;
use crate::v4_cli_live_gpu::cmd_live_gpu_shot;
use crate::v4_cli_objects::cmd_objects;
use crate::v4_cli_segments::{cmd_assemble_segments, cmd_rain_guide};
use crate::v4_cli_still::cmd_live_gpu_still;
use crate::v4_cli_pipeline::{
    cmd_batch_phase, cmd_import_bgm_plan, cmd_import_v4, cmd_models_status, cmd_prefilter,
    cmd_run_stage, cmd_tier_plan, cmd_tier_set,
};
use crate::v4_add_shot::cmd_add_shot;
use crate::v4_remarks_cli::cmd_remarks;
use crate::v4_select_take::cmd_select_take;
use crate::v4_spatial_set_refs::cmd_add_set_ref;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::fs;
use std::path::{Path, PathBuf};
use vcue_block::{route_camera_by_yaw, validate_method_allowed, BlenderCommand};
use vcue_check::{
    check_micro_segment_ripple, gate_is_clear, rank_and_fold, CheckVerdict,
    DEFAULT_REGULAR_REVIEW_CAP,
};
use vcue_grid::{plan_segment_from_audio, ripple_sync, DEFAULT_FPS, DEFAULT_HEAD_TRIM};
use vcue_job::cluster::{ClusterDispatcher, WorkloadKind};
use vcue_memguard::Limits;
use vcue_model::{load_json, AssetBible, ComputeClusterConfig, LatentGrid, Timeline};
use vcue_splice::{
    build_assemble_bt709_ledger_cmd, build_extract_bt709_png_ledger_cmd, plan_one_take_repair,
    BridgeWorkflowKind, RepairRequest,
};
use vcue_text::check_era1_text;

#[derive(Debug, Clone, Default)]
pub struct DispatchOptions {
    pub json: bool,
    pub dry_run: bool,
    pub root: Option<PathBuf>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CommandOutcome {
    pub command: String,
    pub ok: bool,
    pub exit_code: i32,
    pub dry_run: bool,
    pub data: Value,
    pub human_text: String,
}

impl CommandOutcome {
    pub fn ok(command: &str, dry_run: bool, data: Value, human_text: String) -> Self {
        Self {
            command: command.to_string(),
            ok: true,
            exit_code: 0,
            dry_run,
            data,
            human_text,
        }
    }

    pub fn err(command: &str, code: i32, dry_run: bool, message: impl Into<String>) -> Self {
        let msg = message.into();
        Self {
            command: command.to_string(),
            ok: false,
            exit_code: code,
            dry_run,
            data: json!({"status": "error", "command": command, "error": msg}),
            human_text: format!("vcue {command} error: {msg}"),
        }
    }
}

pub fn read_self_rss_kib() -> u64 {
    let Ok(text) = fs::read_to_string("/proc/self/status") else {
        return 0;
    };
    for line in text.lines() {
        if let Some(rest) = line.strip_prefix("VmRSS:") {
            if let Some(tok) = rest.split_whitespace().next() {
                if let Ok(v) = tok.parse::<u64>() {
                    return v;
                }
            }
        }
    }
    0
}

fn workspace_root(opts: &DispatchOptions) -> PathBuf {
    let raw = opts
        .root
        .clone()
        .unwrap_or_else(|| std::env::current_dir().unwrap_or_else(|_| PathBuf::from(".")));
    crate::still_image_correction_jobs::absolutize_lexical_path(&raw)
}

pub fn dispatch(cmd_id: &str, args: &Value, opts: &DispatchOptions) -> CommandOutcome {
    if find_command(cmd_id).is_none() {
        return CommandOutcome::err(cmd_id, 2, opts.dry_run, format!("unknown command '{cmd_id}'"));
    }
    let root = workspace_root(opts);
    match cmd_id {
        "commands" => cmd_commands(opts),
        "status" => cmd_status(&root, opts),
        "assets" => cmd_assets(&root, opts),
        "timeline" => cmd_timeline(&root, args, opts),
        "audio" => cmd_audio(&root, args, opts),
        "block" => cmd_block(args, opts),
        "splice" => cmd_splice(&root, args, opts),
        "job" => cmd_job(&root, args, opts),
        "check" => cmd_check(&root, opts),
        "doctor" => cmd_doctor(&root, opts),
        "import-director" => cmd_import_director(&root, args, opts),
        "init-sample" => cmd_init_sample(&root, args, opts),
        "v4-export" => cmd_v4_export(&root, args, opts),
        "export-subtitles" => cmd_export_subtitles(&root, args, opts),
        "v4-status" => cmd_v4_status(&root, opts),
        "import-v4" => cmd_import_v4(&root, args, opts),
        "import-plan" => cmd_import_plan(&root, args, opts),
        "import-take" => cmd_import_take(&root, args, opts),
        "select-take" => cmd_select_take(&root, args, opts),
        "add-shot" => cmd_add_shot(&root, args, opts),
        "add-set-ref" => cmd_add_set_ref(&root, args, opts),
        "objects" => cmd_objects(&root, args, opts),
        "import-voice" => cmd_import_voice(&root, args, opts),
        "import-bgm-plan" => cmd_import_bgm_plan(&root, args, opts),
        "bgm-label" => cmd_bgm_label(&root, args, opts),
        "models-status" => cmd_models_status(&root, opts),
        "tier-plan" => cmd_tier_plan(&root, opts),
        "tier-set" => cmd_tier_set(&root, args, opts),
        "run-stage" => cmd_run_stage(&root, args, opts),
        "batch-phase" => cmd_batch_phase(&root, args, opts),
        "prefilter" => cmd_prefilter(&root, args, opts),
        "remarks" => cmd_remarks(&root, args, opts),
        "live-gpu-shot" => cmd_live_gpu_shot(&root, args, opts),
        "live-gpu-still" => cmd_live_gpu_still(&root, args, opts),
        "render-batch-queue" => cmd_render_batch_queue(&root, args, opts),
        "rain-guide" => cmd_rain_guide(&root, args, opts),
        "assemble-segments" => cmd_assemble_segments(&root, args, opts),
        _ => CommandOutcome::err(cmd_id, 2, opts.dry_run, "unhandled command"),
    }
}

fn cmd_commands(opts: &DispatchOptions) -> CommandOutcome {
    let cmds = all_commands();
    let mut text = format!("VCUE Command Registry ({} commands)\n", cmds.len());
    for c in &cmds {
        text.push_str(&format!("  {:<10} {}\n", c.id, c.summary));
    }
    CommandOutcome::ok(
        "commands",
        opts.dry_run,
        json!({"status": "ok", "count": cmds.len(), "commands": cmds}),
        text.trim_end().to_string(),
    )
}

fn cmd_status(root: &Path, opts: &DispatchOptions) -> CommandOutcome {
    let rss_kib = read_self_rss_kib();
    let limits = Limits::default();
    let level = limits.level(rss_kib);
    let assets_present = root.join("vcue_assets.json").is_file();
    let timeline_present = root.join("vcue_timeline.json").is_file();
    let cluster_present = root.join("vcue_cluster.json").is_file();
    let segments = load_json::<Timeline>(root.join("vcue_timeline.json"))
        .map(|t| t.segments.len())
        .unwrap_or(0);

    let data = json!({
        "status": "ok",
        "version": crate::build_ident::VERSION,
        "commit": crate::build_ident::BUILT_COMMIT,
        "build_state": crate::build_ident::build_state_tag(),
        "root": root.display().to_string(),
        "rss_kib": rss_kib,
        "rss_mib": ((rss_kib as f64) / 1024.0 * 100.0).round() / 100.0,
        "mem_limit_mib": limits.limit_mib,
        "mem_level": format!("{level:?}"),
        "assets_present": assets_present,
        "timeline_present": timeline_present,
        "cluster_present": cluster_present,
        "segments_count": segments,
    });
    let human = format!(
        "vcue status: v{} | RSS {:.2} / {} MiB ({:?}) | assets={} timeline={} (segs={}) cluster={}",
        env!("CARGO_PKG_VERSION"),
        rss_kib as f64 / 1024.0,
        limits.limit_mib,
        level,
        assets_present,
        timeline_present,
        segments,
        cluster_present,
    );
    CommandOutcome::ok("status", opts.dry_run, data, human)
}

fn cmd_assets(root: &Path, opts: &DispatchOptions) -> CommandOutcome {
    let path = root.join("vcue_assets.json");
    if !path.is_file() {
        return CommandOutcome::err(
            "assets",
            1,
            opts.dry_run,
            format!("missing vcue_assets.json at {}", path.display()),
        );
    }
    match load_json::<AssetBible>(&path) {
        Ok(bible) => {
            let data = json!({
                "status": "ok",
                "path": path.display().to_string(),
                "id": bible.id,
                "characters": bible.characters.len(),
                "voices": bible.voices.len(),
                "bgm_cues": bible.bgm_cues.len(),
            });
            let human = format!(
                "assets ({}): {} characters, {} voices, {} BGM cues",
                bible.id,
                bible.characters.len(),
                bible.voices.len(),
                bible.bgm_cues.len()
            );
            CommandOutcome::ok("assets", opts.dry_run, data, human)
        }
        Err(e) => CommandOutcome::err("assets", 1, opts.dry_run, e.to_string()),
    }
}

fn cmd_timeline(root: &Path, args: &Value, opts: &DispatchOptions) -> CommandOutcome {
    let audio_ms = args
        .get("audio_ms")
        .and_then(|v| v.as_u64())
        .unwrap_or(3500);
    let grid = match args.get("grid").and_then(|v| v.as_str()) {
        Some("wan") => LatentGrid::Wan,
        _ => LatentGrid::H3,
    };
    let plan = plan_segment_from_audio(audio_ms, 500, 500, DEFAULT_FPS, DEFAULT_HEAD_TRIM, grid);

    let path = root.join("vcue_timeline.json");
    let demo = is_flag_true(args, "demo");
    let mut tl = if demo {
        sample_timeline()
    } else {
        match load_json::<Timeline>(&path) {
            Ok(t) => t,
            Err(e) => {
                return CommandOutcome::err(
                    "timeline",
                    1,
                    opts.dry_run,
                    format!(
                        "failed to load {}: {e} (pass --demo for sample timeline)",
                        path.display()
                    ),
                );
            }
        }
    };
    let ripple = ripple_sync(&mut tl);

    let data = json!({
        "status": "ok",
        "demo": demo,
        "timeline_id": tl.id,
        "fps": tl.fps,
        "segments": tl.segments.len(),
        "total_frames": ripple.total_frames,
        "shifted_count": ripple.shifted.len(),
        "sample_plan": {
            "audio_ms": audio_ms,
            "grid": grid,
            "content_frames": plan.content_frames,
            "render_frames": plan.render_frames,
            "head_trim_frames": plan.head_trim_frames,
            "exceeds_1344_cap": plan.exceeds_1344_cap,
        }
    });
    let human = format!(
        "timeline ({}): {} segments, {}f total | sample {}ms -> {}f content / {}f render ({:?})",
        tl.id,
        tl.segments.len(),
        ripple.total_frames,
        audio_ms,
        plan.content_frames,
        plan.render_frames,
        grid
    );
    CommandOutcome::ok("timeline", opts.dry_run, data, human)
}

fn cmd_audio(root: &Path, args: &Value, opts: &DispatchOptions) -> CommandOutcome {
    if let Some(raw_val) = args.get("wav").or_else(|| args.get("input")) {
        let Some(raw_str) = raw_val.as_str().map(str::trim).filter(|s| !s.is_empty()) else {
            return CommandOutcome::err(
                "audio",
                2,
                opts.dry_run,
                "flag --wav / --input requires a WAV file path",
            );
        };
        let wav_path = resolve_input_path(root, raw_str);
        return run_audio_wav(&wav_path, opts);
    }

    if is_flag_true(args, "self_test") || is_flag_true(args, "demo") {
        return run_audio_self_test(opts);
    }

    run_audio_from_timeline(root, opts)
}

fn cmd_block(args: &Value, opts: &DispatchOptions) -> CommandOutcome {
    let yaw = args
        .get("yaw")
        .and_then(|v| v.as_f64())
        .unwrap_or(0.0) as f32;
    let cam_x = args
        .get("cam_x")
        .and_then(|v| v.as_f64())
        .unwrap_or(2.0) as f32;
    let cam_z = args
        .get("cam_z")
        .and_then(|v| v.as_f64())
        .unwrap_or(4.0) as f32;

    let decision = route_camera_by_yaw([0.0, 0.0, 0.0], yaw, [cam_x, 1.5, cam_z]);
    let mcp_safe = validate_method_allowed("get_scene_info").is_ok()
        && validate_method_allowed("execute_blender_code").is_err();
    let sample_cmd = BlenderCommand::GetSceneInfo {};

    let data = json!({
        "status": "ok",
        "route": decision,
        "blender_mcp_allowlist_ok": mcp_safe,
        "sample_mcp_method": sample_cmd.method_name(),
    });
    let human = format!(
        "block: routed primary={} ({:.2}) secondary={:?} ({:.2}) | blender-mcp guard={}",
        decision.primary_angle.as_str(),
        decision.primary_weight,
        decision.secondary_angle.map(|a| a.as_str()),
        decision.secondary_weight,
        mcp_safe
    );
    CommandOutcome::ok("block", opts.dry_run, data, human)
}

fn cmd_splice(root: &Path, args: &Value, opts: &DispatchOptions) -> CommandOutcome {
    let path = root.join("vcue_timeline.json");
    let demo = is_flag_true(args, "demo");
    let tl = if demo {
        sample_timeline()
    } else {
        match load_json::<Timeline>(&path) {
            Ok(t) => t,
            Err(e) => {
                return CommandOutcome::err(
                    "splice",
                    1,
                    opts.dry_run,
                    format!(
                        "failed to load {}: {e} (pass --demo for sample timeline)",
                        path.display()
                    ),
                );
            }
        }
    };

    if tl.segments.is_empty() {
        return CommandOutcome::err("splice", 1, opts.dry_run, "timeline has no segments");
    }

    let seg = if let Some(seg_val) = args.get("segment") {
        let Some(id) = seg_val.as_str().map(str::trim).filter(|s| !s.is_empty()) else {
            return CommandOutcome::err(
                "splice",
                2,
                opts.dry_run,
                "flag --segment requires a segment id",
            );
        };
        match tl.segment(id) {
            Some(found) => found,
            None => {
                return CommandOutcome::err(
                    "splice",
                    1,
                    opts.dry_run,
                    format!("segment '{id}' not found in timeline"),
                );
            }
        }
    } else {
        &tl.segments[0]
    };

    let span = match resolve_splice_span(seg, args) {
        Ok(s) => s,
        Err(msg) => return CommandOutcome::err("splice", 1, opts.dry_run, msg),
    };

    let req = RepairRequest {
        repair_id: format!("rep_{}", seg.id),
        defect_start_frame: span.local_start,
        defect_end_frame: span.local_end,
        anchor_margin_frames: 6,
        overlap_frames: 16,
        bridge_workflow: BridgeWorkflowKind::Flf2v,
        roi_crop: None,
        reason: "CLI one-take repair plan".into(),
    };
    let plan = match plan_one_take_repair(seg, &req) {
        Ok(p) => p,
        Err(e) => return CommandOutcome::err("splice", 1, opts.dry_run, e.to_string()),
    };
    let extract_cmd = build_extract_bt709_png_ledger_cmd("in.mp4", "ledger/f_%05d.png", tl.fps);
    let assemble_cmd =
        build_assemble_bt709_ledger_cmd("ledger/f_%05d.png", None, "out.mp4", tl.fps, 18);

    let anchor_local = plan.repair_record.splice_span;
    let anchor_abs = [
        seg.start_frame.saturating_add(anchor_local[0]),
        seg.start_frame.saturating_add(anchor_local[1]),
    ];

    let data = json!({
        "status": "ok",
        "demo": demo,
        "segment_id": seg.id,
        "segment_start_frame": seg.start_frame,
        "segment_duration_frames": seg.duration_frames,
        "segment_local_span": [span.local_start, span.local_end],
        "timeline_absolute_span": [span.abs_start, span.abs_end],
        "splice_local_span": anchor_local,
        "splice_absolute_span": anchor_abs,
        "plan": plan,
        "ffmpeg_extract": extract_cmd,
        "ffmpeg_assemble": assemble_cmd,
    });
    let human = format!(
        "splice ({}): local [{}..{}] / timeline [{}..{}] | anchor local #{}..#{} (timeline #{}..#{}) | bridge={}f (grid {:?}) | overlap={}f",
        seg.id,
        span.local_start,
        span.local_end,
        span.abs_start,
        span.abs_end,
        anchor_local[0],
        anchor_local[1],
        anchor_abs[0],
        anchor_abs[1],
        plan.bridge_render_frames,
        plan.grid,
        plan.repair_record.overlap_frames,
    );
    CommandOutcome::ok("splice", opts.dry_run, data, human)
}

fn cmd_job(root: &Path, args: &Value, opts: &DispatchOptions) -> CommandOutcome {
    let cluster_path = root.join("vcue_cluster.json");
    let demo = is_flag_true(args, "demo");
    let cfg = if demo {
        default_cluster()
    } else {
        match load_json::<ComputeClusterConfig>(&cluster_path) {
            Ok(c) => c,
            Err(e) => {
                return CommandOutcome::err(
                    "job",
                    1,
                    opts.dry_run,
                    format!(
                        "failed to load {}: {e} (pass --demo for sample cluster)",
                        cluster_path.display()
                    ),
                );
            }
        }
    };
    let dispatcher = match ClusterDispatcher::new(cfg) {
        Ok(d) => d,
        Err(e) => return CommandOutcome::err("job", 1, opts.dry_run, e.to_string()),
    };
    let workload = match args.get("workload").and_then(|v| v.as_str()) {
        Some("audio") => WorkloadKind::AudioLipsync,
        Some("video") => WorkloadKind::VideoSegment,
        _ => WorkloadKind::General,
    };
    let slots = dispatcher.schedulable_slots(workload);
    let reserved_gpu_forbidden = dispatcher.config().is_forbidden_gpu("reserved-llm", 7);

    let data = json!({
        "status": "ok",
        "demo": demo,
        "workload": workload,
        "schedulable_slots": slots,
        "reserved_gpu_forbidden": reserved_gpu_forbidden,
    });
    let human = format!(
        "job ({:?}): {} schedulable slot(s) | reserved-llm:gpu7 forbidden={}",
        workload,
        slots.len(),
        reserved_gpu_forbidden
    );
    CommandOutcome::ok("job", opts.dry_run, data, human)
}

fn cmd_check(root: &Path, opts: &DispatchOptions) -> CommandOutcome {
    let timeline_path = root.join("vcue_timeline.json");
    let tl = match load_json::<Timeline>(&timeline_path) {
        Ok(t) => t,
        Err(e) => {
            return CommandOutcome::err(
                "check",
                1,
                opts.dry_run,
                format!("failed to load {}: {e}", timeline_path.display()),
            );
        }
    };

    let mut config_errors: Vec<String> = Vec::new();
    let assets_path = root.join("vcue_assets.json");
    let assets_present = assets_path.is_file();
    if assets_present {
        if let Err(e) = load_json::<AssetBible>(&assets_path) {
            config_errors.push(format!("invalid vcue_assets.json: {e}"));
        }
    }

    let cluster_path = root.join("vcue_cluster.json");
    let cluster_present = cluster_path.is_file();
    if cluster_present {
        match load_json::<ComputeClusterConfig>(&cluster_path) {
            Ok(cfg) => {
                if let Err(e) = ClusterDispatcher::new(cfg) {
                    config_errors.push(format!("invalid vcue_cluster.json: {e}"));
                }
            }
            Err(e) => {
                config_errors.push(format!("invalid vcue_cluster.json: {e}"));
            }
        }
    }

    let ripple_out = check_micro_segment_ripple("ck_ripple", &tl);
    let _queue = rank_and_fold(&[], DEFAULT_REGULAR_REVIEW_CAP);
    let ripple_passed = ripple_out.record.verdict == CheckVerdict::Pass;
    let all_ok = ripple_passed && config_errors.is_empty();
    let gate_ok = all_ok && gate_is_clear(&[]);

    let data = json!({
        "status": if all_ok { "ok" } else { "fail" },
        "ok": all_ok,
        "timeline_id": tl.id,
        "ripple_verdict": ripple_out.record.verdict,
        "ripple_issues": ripple_out.issues,
        "assets_checked": assets_present,
        "cluster_checked": cluster_present,
        "config_errors": config_errors,
        "review_gate_clear": gate_ok,
    });

    let human = if all_ok {
        format!(
            "check: PASS | ripple={:?} (0 issues) | assets_checked={} cluster_checked={} | gate_clear={}",
            ripple_out.record.verdict, assets_present, cluster_present, gate_ok
        )
    } else {
        let mut all_issues = Vec::with_capacity(ripple_out.issues.len() + config_errors.len());
        all_issues.extend(ripple_out.issues.iter().cloned());
        all_issues.extend(config_errors.iter().cloned());
        format!(
            "check: FAIL | ripple={:?} ({} issue(s)) | {}",
            ripple_out.record.verdict,
            all_issues.len(),
            all_issues.join("; ")
        )
    };

    CommandOutcome {
        command: "check".into(),
        ok: all_ok,
        exit_code: if all_ok { 0 } else { 1 },
        dry_run: opts.dry_run,
        data,
        human_text: human,
    }
}

fn cmd_doctor(root: &Path, opts: &DispatchOptions) -> CommandOutcome {
    let rss_kib = read_self_rss_kib();
    let limits = Limits::default();
    let rss_ok = rss_kib < limits.limit_mib * 1024;
    let era_clean =
        check_era1_text("reed-covered pit house with natural stone altar", true).is_empty();
    let mcp_guard_ok = validate_method_allowed("execute_blender_code").is_err();

    let cluster_path = root.join("vcue_cluster.json");
    let reserved_gpu_guard_ok = if cluster_path.is_file() {
        load_json::<ComputeClusterConfig>(&cluster_path)
            .ok()
            .and_then(|c| ClusterDispatcher::new(c).ok())
            .map(|d| d.config().is_forbidden_gpu("reserved-llm", 7))
            .unwrap_or(false)
    } else {
        default_cluster().is_forbidden_gpu("reserved-llm", 7)
    };

    let all_ok = rss_ok && era_clean && mcp_guard_ok && reserved_gpu_guard_ok;

    let data = json!({
        "status": if all_ok { "ok" } else { "issues" },
        "ok": all_ok,
        "root": root.display().to_string(),
        "rss_kib": rss_kib,
        "rss_under_100_mib": rss_ok,
        "era1_lint_ok": era_clean,
        "blender_mcp_guard_ok": mcp_guard_ok,
        "reserved_gpu_guard_ok": reserved_gpu_guard_ok,
    });
    let human = format!(
        "vcue doctor: {} | RSS {:.2} MiB (<=100={}) | Era1={} | BlenderMCP={} | ReservedGpuGuard={}",
        if all_ok { "OK" } else { "ISSUES" },
        rss_kib as f64 / 1024.0,
        rss_ok,
        era_clean,
        mcp_guard_ok,
        reserved_gpu_guard_ok
    );
    CommandOutcome {
        command: "doctor".into(),
        ok: all_ok,
        exit_code: if all_ok { 0 } else { 1 },
        dry_run: opts.dry_run,
        data,
        human_text: human,
    }
}

fn cmd_import_director(root: &Path, args: &Value, opts: &DispatchOptions) -> CommandOutcome {
    let source = args.get("source").and_then(|v| v.as_str());
    let episode = args.get("episode").and_then(|v| v.as_str());
    let out_dir = args
        .get("out")
        .and_then(|v| v.as_str())
        .map(PathBuf::from)
        .unwrap_or_else(|| root.to_path_buf());

    if opts.dry_run {
        if let Some(ep) = episode {
            if let Err(e) = validate_episode_id(ep) {
                return CommandOutcome::err("import-director", 1, true, e);
            }
        }
        let data = json!({
            "status": "dry_run",
            "source": source,
            "episode": episode,
            "out_dir": out_dir.display().to_string(),
        });
        let human = format!(
            "import-director (dry-run): source={} episode={} out={}",
            source.unwrap_or("<unset>"),
            episode.unwrap_or("<unset>"),
            out_dir.display()
        );
        return CommandOutcome::ok("import-director", true, data, human);
    }

    let Some(source_str) = source else {
        return CommandOutcome::err(
            "import-director",
            2,
            false,
            "missing required flag --source <03_director_dir>",
        );
    };
    let Some(episode_id) = episode else {
        return CommandOutcome::err(
            "import-director",
            2,
            false,
            "missing required flag --episode <episode_id>",
        );
    };

    match import_director_episode(Path::new(source_str), episode_id, &out_dir) {
        Ok(report) => {
            let human = format!(
                "import-director ({}): {} chars, {} places, {} props, {} voices, {} bgm | {} segs ({}f, {} must_review), {} cues | gpu7_forbidden={}",
                report.episode_id,
                report.characters_count,
                report.places_count,
                report.props_count,
                report.voices_count,
                report.bgm_cues_count,
                report.segments_count,
                report.total_frames,
                report.must_review_count,
                report.audio_cues_count,
                report.reserved_gpu_forbidden
            );
            CommandOutcome::ok(
                "import-director",
                false,
                json!({"status": "ok", "report": report}),
                human,
            )
        }
        Err(e) => CommandOutcome::err("import-director", 1, false, e),
    }
}

/// Parse CLI arguments (starting with subcommand name) and return the structured [`CommandOutcome`].
pub fn run_cli_outcome(raw_args: &[String]) -> CommandOutcome {
    let Some(cmd_id) = raw_args.first().map(String::as_str) else {
        return CommandOutcome::err("", 2, false, "missing command");
    };
    let (opts, args_val) = if cmd_id == "objects"
        && matches!(
            raw_args.get(1).map(String::as_str),
            Some("list" | "add" | "add-ref" | "request" | "lock" | "link-shot")
        )
    {
        match parse_cli_flags_for_command(cmd_id, &raw_args[2..]) {
            Ok((o, mut v)) => {
                if let Some(m) = v.as_object_mut() {
                    m.insert("action".to_string(), json!(raw_args[1]));
                }
                (o, v)
            }
            Err(msg) => {
                return CommandOutcome::err(cmd_id, 2, raw_args.iter().any(|a| a == "--dry-run"), msg);
            }
        }
    } else {
        match parse_cli_flags_for_command(cmd_id, &raw_args[1..]) {
            Ok(parsed) => parsed,
            Err(msg) => {
                return CommandOutcome::err(cmd_id, 2, raw_args.iter().any(|a| a == "--dry-run"), msg);
            }
        }
    };
    dispatch(cmd_id, &args_val, &opts)
}

/// Parse CLI arguments and execute the matching `vcue-core` command.
pub fn run_cli(raw_args: &[String]) -> i32 {
    if raw_args.is_empty() || raw_args.iter().any(|a| a == "--help" || a == "-h" || a == "help") {
        let help_cmd = if raw_args.first().map(String::as_str) == Some("help") {
            raw_args.get(1).and_then(|c| find_command(c))
        } else {
            raw_args.first().and_then(|c| find_command(c))
        };
        if let Some(spec) = help_cmd {
            print!("{}", format_command_help_text(&spec));
        } else {
            print!("{}", format_help_text());
        }
        return 0;
    }
    if raw_args.iter().any(|a| a == "--version" || a == "-V") {
        println!("{}", crate::build_ident::cli_version_line());
        return 0;
    }

    let want_json = raw_args.iter().any(|a| a == "--json");
    let outcome = run_cli_outcome(raw_args);
    if want_json {
        println!(
            "{}",
            serde_json::to_string_pretty(&outcome.data).unwrap_or_else(|_| "{}".into())
        );
    } else if outcome.ok {
        println!("{}", outcome.human_text);
    } else {
        eprintln!("{}", outcome.human_text);
    }
    outcome.exit_code
}
