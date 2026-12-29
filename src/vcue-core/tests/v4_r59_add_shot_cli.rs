//! R59 regression tests (v0.0.49) for CLI `vcue add-shot`:
//! - Positional insertion with `--before <shot_id>`, `--after <shot_id>`, and default append
//! - Explicit `--id` (including duplicate & unsafe ID rejection) and auto-allocated ID
//! - Metadata flags (`--title`, `--direction`, `--duration-frames`, `--duration-sec`, `--tier`,
//!   `--act-label`, `--part-label`, `--no-first-frame`)
//! - `--dry-run` exact shift report with zero disk writes
//! - Existing shots keep exact IDs, `selected_take_id`, `approved_take_id`, and takes
//! - Exact timeline start-frame shifts (before unchanged, after shifted by exact `duration_frames`)
//! - `vcue_remarks.json` and `vcue_cluster.json` byte-for-byte untouched
//! - Undo/redo reversal via `undo_v4` / `redo_v4`
//! - Workspace OS `flock` contention wait on `work/.vcue_workspace.lock`

use serde_json::json;
use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::thread;
use std::time::{Duration, Instant};
use vcue_core::commands::run_cli_outcome;
use vcue_core::{
    add_shot_in_workspace, create_gen09_sample_project, dispatch, find_command,
    format_command_help_text, format_help_text, format_shot_tc, load_v4_workspace, redo_v4,
    save_v4_workspace_pair, undo_v4, AddShotRequest, DispatchOptions, ShotInsertPosition,
};
use vcue_job::GpuMachineLock;
use vcue_model::{
    sha256_file, QualityTier, Shot, Take, HISTORY_V4_FILENAME, PROJECT_V4_FILENAME,
    REMARKS_V1_FILENAME, SCHEMA_CLUSTER,
};

static SEQ: AtomicU64 = AtomicU64::new(1);

fn temp_ws(tag: &str) -> PathBuf {
    let n = SEQ.fetch_add(1, Ordering::Relaxed);
    let base = std::env::var_os("TMPDIR")
        .map(PathBuf::from)
        .unwrap_or_else(std::env::temp_dir);
    let dir = base.join(format!("vcue_r59_add_shot_{tag}_{}_{n}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).expect("mkdir ws");
    dir
}

fn sv(items: &[&str]) -> Vec<String> {
    items.iter().map(|s| s.to_string()).collect()
}

/// Seeds a 4-shot production-style workspace (`a2.04`, `a2.05a`, `a2.05b`, `a2.06`) with
/// real takes, approvals, `vcue_remarks.json`, and `vcue_cluster.json`.
fn seed_gen09_like_workspace(ws: &Path) {
    create_gen09_sample_project(ws).expect("create sample project");
    let (mut proj, mut hist) = load_v4_workspace(ws).expect("load sample");
    let base_shot = proj.shots[0].clone();
    let base_take = proj.takes[0].clone();
    let fps = proj.chapter.fps;
    assert_eq!(fps, 24);

    let specs = [
        ("a2.04", "Rain Begins", 96u32, true),
        ("a2.05a", "Ark Hull", 120u32, true),
        ("a2.05b", "Noah Looks Up", 144u32, false),
        ("a2.06", "Clouds Gather", 72u32, false),
    ];

    proj.shots.clear();
    proj.takes.clear();
    proj.repairs.clear();
    proj.chapter.shot_ids.clear();
    proj.chapter.bgm_regions.clear();
    proj.chapter.bgm_dips.clear();

    for (sid, title, dur, approved) in specs {
        let tid = format!("tk_{sid}_base");
        let mut t = base_take.clone();
        t.id = tid.clone();
        t.shot_id = sid.to_string();
        t.frame_count = dur;
        t.parent_take_id = None;
        t.repair_id = None;
        proj.takes.push(t);

        let mut s: Shot = base_shot.clone();
        s.id = sid.to_string();
        s.title = title.to_string();
        s.duration_frames = dur;
        s.lines.clear();
        s.selected_take_id = Some(tid.clone());
        s.approved_take_id = approved.then_some(tid);
        proj.shots.push(s);
        proj.chapter.shot_ids.push(sid.to_string());
    }
    hist.selected_shot_id = Some("a2.05b".to_string());
    proj.validate().expect("seeded project valid");
    save_v4_workspace_pair(ws, &proj, &hist).expect("save seeded workspace");

    let rem_out = dispatch(
        "remarks",
        &json!({ "add": "Keep rainbow arc warm on a2.05b", "shot": "a2.05b" }),
        &DispatchOptions {
            json: true,
            dry_run: false,
            root: Some(ws.to_path_buf()),
        },
    );
    assert!(rem_out.ok, "seed remarks failed: {}", rem_out.human_text);

    fs::write(
        ws.join("vcue_cluster.json"),
        json!({
            "schema": SCHEMA_CLUSTER,
            "default_node": "gpu1",
            "nodes": [],
            "never_gpus": ["reserved-llm:gpu7"]
        })
        .to_string(),
    )
    .expect("write vcue_cluster.json");
}

#[test]
fn r59_add_shot_before_after_append_dry_run_undo_and_exact_shifts() {
    let ws = temp_ws("flow");
    seed_gen09_like_workspace(&ws);

    let ws_str = ws.display().to_string();
    let remarks_path = ws.join(REMARKS_V1_FILENAME);
    let cluster_path = ws.join("vcue_cluster.json");
    let proj_path = ws.join(PROJECT_V4_FILENAME);
    let hist_path = ws.join(HISTORY_V4_FILENAME);

    let remarks_sha_before = sha256_file(&remarks_path).expect("hash remarks");
    let cluster_sha_before = sha256_file(&cluster_path).expect("hash cluster");
    let proj_sha_before = sha256_file(&proj_path).expect("hash project");
    let hist_sha_before = sha256_file(&hist_path).expect("hash history");

    let (proj0, hist0) = load_v4_workspace(&ws).expect("load0");
    let orig_spans: BTreeMap<String, u32> = proj0
        .computed_shot_spans()
        .into_iter()
        .map(|s| (s.shot_id, s.start_frame))
        .collect();
    let orig_total_frames = proj0.total_frames();
    assert_eq!(orig_total_frames, 96 + 120 + 144 + 72);
    let orig_takes: Vec<Take> = proj0.takes.clone();
    let orig_shot_sel_app: BTreeMap<String, (Option<String>, Option<String>)> = proj0
        .shots
        .iter()
        .map(|s| {
            (
                s.id.clone(),
                (s.selected_take_id.clone(), s.approved_take_id.clone()),
            )
        })
        .collect();
    let orig_undo_depth = hist0.undo_stack.len();

    // 1. --dry-run inserting `a2.05c` before `a2.05b` (duration-sec 4.5 => 108f @ 24fps)
    let dry = run_cli_outcome(&sv(&[
        "add-shot",
        "--root",
        &ws_str,
        "--before",
        "a2.05b",
        "--id",
        "a2.05c",
        "--title",
        "Ark Approach",
        "--direction",
        "Wide dolly across mist",
        "--duration-sec",
        "4.5",
        "--tier",
        "hero",
        "--act-label",
        "Act 2",
        "--part-label",
        "1부",
        "--no-first-frame",
        "--dry-run",
        "--json",
    ]));
    assert!(dry.ok, "dry-run failed: {}", dry.human_text);
    assert!(dry.dry_run);
    assert_eq!(dry.exit_code, 0);
    assert_eq!(dry.data["status"], "dry_run");
    let res = &dry.data["result"];
    assert_eq!(res["shot_id"], "a2.05c");
    assert_eq!(res["title"], "Ark Approach");
    assert_eq!(res["insert_index"], 2);
    assert_eq!(res["duration_frames"], 108);
    assert_eq!(res["quality_tier"], "highlight");
    assert_eq!(res["act_label"], "Act 2");
    assert_eq!(res["part_label"], "1부");
    assert_eq!(res["no_first_frame"], true);
    assert_eq!(res["new_shot_start_frame"], 216);
    assert_eq!(res["new_shot_start_tc"], format_shot_tc(216, 24));
    assert_eq!(res["previous_total_frames"], orig_total_frames);
    assert_eq!(res["new_total_frames"], orig_total_frames + 108);
    assert_eq!(res["existing_shots_modified"], 0);
    assert_eq!(res["existing_takes_modified"], 0);
    assert_eq!(res["remarks_modified"], 0);
    let shifted = res["shifted_shots"].as_array().expect("shifted_shots array");
    assert_eq!(shifted.len(), 2);
    assert_eq!(shifted[0]["shot_id"], "a2.05b");
    assert_eq!(shifted[0]["old_start_frame"], 216);
    assert_eq!(shifted[0]["new_start_frame"], 324);
    assert_eq!(shifted[0]["old_start_tc"], format_shot_tc(216, 24));
    assert_eq!(shifted[0]["new_start_tc"], format_shot_tc(324, 24));
    assert_eq!(shifted[1]["shot_id"], "a2.06");
    assert_eq!(shifted[1]["old_start_frame"], 360);
    assert_eq!(shifted[1]["new_start_frame"], 468);
    assert!(
        dry.human_text.contains("a2.05b") && dry.human_text.contains("00:09:00"),
        "dry-run human text must include shifted shots & timecodes: {}",
        dry.human_text
    );

    // Zero disk writes on --dry-run
    assert_eq!(sha256_file(&proj_path).unwrap(), proj_sha_before);
    assert_eq!(sha256_file(&hist_path).unwrap(), hist_sha_before);
    assert_eq!(sha256_file(&remarks_path).unwrap(), remarks_sha_before);
    assert_eq!(sha256_file(&cluster_path).unwrap(), cluster_sha_before);

    // 2. Live insert `a2.05c` before `a2.05b`, then `a2.05d` before `a2.05b`
    let live_c = run_cli_outcome(&sv(&[
        "add-shot",
        "--root",
        &ws_str,
        "--before",
        "a2.05b",
        "--id",
        "a2.05c",
        "--title",
        "Ark Approach",
        "--direction",
        "Wide dolly across mist",
        "--duration-sec",
        "4.5",
        "--tier",
        "hero",
        "--act-label",
        "Act 2",
        "--part-label",
        "1부",
        "--no-first-frame",
    ]));
    assert!(live_c.ok, "live a2.05c failed: {}", live_c.human_text);
    assert_eq!(live_c.data["status"], "ok");
    assert_eq!(live_c.data["result"]["undo_depth"], orig_undo_depth + 1);

    let live_d = run_cli_outcome(&sv(&[
        "add-shot",
        "--root",
        &ws_str,
        "--before",
        "a2.05b",
        "--id",
        "a2.05d",
        "--duration-frames",
        "72",
        "--tier",
        "standard",
    ]));
    assert!(live_d.ok, "live a2.05d failed: {}", live_d.human_text);
    assert_eq!(live_d.data["result"]["insert_index"], 3);
    assert_eq!(live_d.data["result"]["title"], "a2.05d");
    assert_eq!(live_d.data["result"]["undo_depth"], orig_undo_depth + 2);

    let (p_cd, h_cd) = load_v4_workspace(&ws).expect("load after c+d");
    p_cd.validate().expect("valid after c+d");
    assert_eq!(
        p_cd.chapter.shot_ids,
        vec!["a2.04", "a2.05a", "a2.05c", "a2.05d", "a2.05b", "a2.06"]
    );
    assert_eq!(h_cd.undo_stack.len(), orig_undo_depth + 2);

    // Mathematical verification of timeline shifts
    let spans_cd: BTreeMap<String, u32> = p_cd
        .computed_shot_spans()
        .into_iter()
        .map(|s| (s.shot_id, s.start_frame))
        .collect();
    assert_eq!(spans_cd["a2.04"], orig_spans["a2.04"]);
    assert_eq!(spans_cd["a2.05a"], orig_spans["a2.05a"]);
    assert_eq!(spans_cd["a2.05c"], orig_spans["a2.05b"]);
    assert_eq!(spans_cd["a2.05d"], orig_spans["a2.05b"] + 108);
    assert_eq!(spans_cd["a2.05b"], orig_spans["a2.05b"] + 108 + 72);
    assert_eq!(spans_cd["a2.06"], orig_spans["a2.06"] + 108 + 72);
    assert_eq!(p_cd.total_frames(), orig_total_frames + 108 + 72);

    // Verify new shot metadata
    let sc = p_cd.shot("a2.05c").expect("a2.05c exists");
    assert_eq!(sc.title, "Ark Approach");
    assert_eq!(sc.direction, "Wide dolly across mist");
    assert_eq!(sc.duration_frames, 108);
    assert_eq!(sc.quality_tier, QualityTier::Highlight);
    assert_eq!(sc.act_label.as_deref(), Some("Act 2"));
    assert_eq!(sc.part_label.as_deref(), Some("1부"));
    assert!(sc.no_first_frame);

    // Verify ALL existing shots kept exact ID, selected_take_id, approved_take_id, and takes
    assert_eq!(p_cd.takes, orig_takes);
    for (sid, (sel, app)) in &orig_shot_sel_app {
        let s = p_cd.shot(sid).expect("existing shot preserved");
        assert_eq!(&s.selected_take_id, sel, "selected_take_id mutated for {sid}");
        assert_eq!(&s.approved_take_id, app, "approved_take_id mutated for {sid}");
    }

    // 3. `--after` insertion + default append with auto-allocated ID and default fps*5 duration
    let after_out = run_cli_outcome(&sv(&[
        "add-shot",
        "--root",
        &ws_str,
        "--after",
        "a2.05b",
        "--id",
        "a2.05e",
        "--duration-frames",
        "48",
    ]));
    assert!(after_out.ok, "add-shot --after failed: {}", after_out.human_text);
    assert_eq!(after_out.data["result"]["insert_index"], 5);
    assert_eq!(
        after_out.data["result"]["shifted_shots"].as_array().unwrap().len(),
        1
    );
    assert_eq!(after_out.data["result"]["shifted_shots"][0]["shot_id"], "a2.06");

    let append_out = run_cli_outcome(&sv(&["add-shot", "--root", &ws_str]));
    assert!(append_out.ok, "append add-shot failed: {}", append_out.human_text);
    let auto_id = append_out.data["result"]["shot_id"]
        .as_str()
        .unwrap()
        .to_string();
    assert_eq!(auto_id, "shot_01");
    assert_eq!(append_out.data["result"]["duration_frames"], 24 * 5);
    assert!(
        append_out.data["result"]["shifted_shots"]
            .as_array()
            .unwrap()
            .is_empty()
    );

    // Remarks & cluster files MUST still be byte-for-byte untouched
    assert_eq!(sha256_file(&remarks_path).unwrap(), remarks_sha_before);
    assert_eq!(sha256_file(&cluster_path).unwrap(), cluster_sha_before);

    // 4. Undo all 4 insertions cleanly back to original project, then Redo one
    let (mut pu, mut hu) = load_v4_workspace(&ws).expect("load for undo");
    for _ in 0..4 {
        undo_v4(&ws, &mut pu, &mut hu).expect("undo add-shot");
    }
    assert_eq!(pu.chapter.shot_ids, vec!["a2.04", "a2.05a", "a2.05b", "a2.06"]);
    assert_eq!(pu.total_frames(), orig_total_frames);
    assert!(pu.shot("a2.05c").is_none());
    assert!(pu.shot("a2.05d").is_none());

    redo_v4(&ws, &mut pu, &mut hu).expect("redo first add-shot");
    assert_eq!(
        pu.chapter.shot_ids,
        vec!["a2.04", "a2.05a", "a2.05c", "a2.05b", "a2.06"]
    );
    assert_eq!(pu.total_frames(), orig_total_frames + 108);

    // Remarks & cluster still byte-for-byte untouched after undo & redo
    assert_eq!(sha256_file(&remarks_path).unwrap(), remarks_sha_before);
    assert_eq!(sha256_file(&cluster_path).unwrap(), cluster_sha_before);

    let _ = fs::remove_dir_all(&ws);
}

#[test]
fn r59_add_shot_rejects_invalid_args_duplicates_unknown_anchors_and_respects_flock() {
    let ws = temp_ws("errors_flock");
    seed_gen09_like_workspace(&ws);

    let ws_str = ws.display().to_string();
    let proj_sha_before = sha256_file(&ws.join(PROJECT_V4_FILENAME)).unwrap();
    let hist_sha_before = sha256_file(&ws.join(HISTORY_V4_FILENAME)).unwrap();
    let rem_sha_before = sha256_file(&ws.join(REMARKS_V1_FILENAME)).unwrap();

    // Exit-2 CLI validation failures (zero disk writes)
    for bad_args in [
        sv(&["add-shot", "--root", &ws_str, "--before", "a2.05b", "--after", "a2.05a"]),
        sv(&["add-shot", "--root", &ws_str, "--duration-frames", "48", "--duration-sec", "2"]),
        sv(&["add-shot", "--root", &ws_str, "--tier", "ultra"]),
        sv(&["add-shot", "--root", &ws_str, "--bogus-flag", "1"]),
        sv(&["add-shot", "--root", &ws_str, "--no-first-frame", "maybe"]),
        sv(&["add-shot", "--root", &ws_str, "--before"]),
        sv(&["add-shot", "--root", &ws_str, "--id"]),
    ] {
        let out = run_cli_outcome(&bad_args);
        assert!(!out.ok, "expected failure for {bad_args:?}");
        assert_eq!(out.exit_code, 2, "expected exit 2 for {bad_args:?}: {}", out.human_text);
    }

    // Domain validation failures (unknown anchor, duplicate ID, unsafe ID, invalid duration)
    for bad_args in [
        sv(&["add-shot", "--root", &ws_str, "--before", "no_such_shot", "--id", "a2.99"]),
        sv(&["add-shot", "--root", &ws_str, "--after", "no_such_shot", "--id", "a2.99"]),
        sv(&["add-shot", "--root", &ws_str, "--before", "a2.05b", "--id", "a2.05a"]),
        sv(&["add-shot", "--root", &ws_str, "--id", "../escape"]),
        sv(&["add-shot", "--root", &ws_str, "--id", "a/b"]),
        sv(&["add-shot", "--root", &ws_str, "--id", "-bad"]),
        sv(&["add-shot", "--root", &ws_str, "--id", "has space"]),
        sv(&["add-shot", "--root", &ws_str, "--duration-frames", "0"]),
        sv(&["add-shot", "--root", &ws_str, "--duration-sec", "0"]),
        sv(&["add-shot", "--root", &ws_str, "--duration-sec", "-3.0"]),
    ] {
        let out = run_cli_outcome(&bad_args);
        assert!(!out.ok, "expected rejection for {bad_args:?}");
        assert_eq!(out.exit_code, 1, "expected exit 1 for {bad_args:?}: {}", out.human_text);
    }

    // Zero disk writes across all rejected calls
    assert_eq!(sha256_file(&ws.join(PROJECT_V4_FILENAME)).unwrap(), proj_sha_before);
    assert_eq!(sha256_file(&ws.join(HISTORY_V4_FILENAME)).unwrap(), hist_sha_before);
    assert_eq!(sha256_file(&ws.join(REMARKS_V1_FILENAME)).unwrap(), rem_sha_before);

    // Help text documents add-shot cleanly
    assert!(format_help_text().contains("add-shot"));
    let spec = find_command("add-shot").expect("add-shot registered");
    let help = format_command_help_text(&spec);
    assert!(help.contains("--before <shot_id>"));
    assert!(help.contains("--after <shot_id>"));
    assert!(help.contains("--dry-run"));

    // Workspace OS flock contention: hold lock 180ms while add_shot_in_workspace waits
    let lock = GpuMachineLock::acquire_path(&ws.join("work/.vcue_workspace.lock")).unwrap();
    let releaser = thread::spawn(move || {
        thread::sleep(Duration::from_millis(180));
        drop(lock);
    });
    let t0 = Instant::now();
    let req = AddShotRequest {
        position: ShotInsertPosition::Before {
            anchor_shot_id: "a2.05b".to_string(),
        },
        shot_id: Some("a2.05c".to_string()),
        duration_frames: Some(96),
        ..AddShotRequest::default()
    };
    let report = add_shot_in_workspace(&ws, &req).expect("add_shot under flock contention");
    let elapsed = t0.elapsed();
    let _ = releaser.join();
    assert!(
        elapsed >= Duration::from_millis(150),
        "add_shot_in_workspace must wait on WorkspaceLockGuard (elapsed={elapsed:?})"
    );
    assert_eq!(report.shot_id, "a2.05c");
    assert_eq!(report.insert_index, 2);

    let _ = fs::remove_dir_all(&ws);
}
