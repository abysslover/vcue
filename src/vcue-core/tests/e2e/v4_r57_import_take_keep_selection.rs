//! R57 (v0.0.43) Regression tests for `vcue import-take --keep-selection`:
//! 1. Single-shot and `--dir` bulk import with `--keep-selection` append new takes while keeping
//!    each shot's `selected_take_id` and `approved_take_id` unchanged.
//! 2. Without `--keep-selection`, behavior, JSON shape, and human output match v0.0.42.
//! 3. Combining `--approve` with `--keep-selection` is rejected with exit code 2 (and API error)
//!    in both live and `--dry-run` modes without modifying any workspace files.
//! 4. `--dry-run --keep-selection` explicitly reports selection preservation in both human and
//!    JSON outputs and modifies no files on disk.
//! 5. Shots with no selected take (`selected_take_id == None`) stay unselected (`None`) under
//!    `--keep-selection`, matching both global and per-command help text.
//! 6. Undo removes only the newly imported take(s) while preserving selection, approval, MP4 files
//!    on disk, and any concurrently added external takes; Redo restores them with selection intact.

use std::collections::BTreeSet;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use vcue_core::commands::run_cli_outcome;
use vcue_core::{
    create_gen09_sample_project, find_command, format_command_help_text, format_help_text,
    import_take_for_shot_with_config, import_takes_from_dir_with_config, load_v4_workspace,
    redo_v4, save_v4_workspace_pair, undo_v4, TakeImportOptions,
};
use vcue_model::{
    sha256_file, FileRef, HISTORY_V4_FILENAME, PROJECT_V4_FILENAME, Take, TakeOrigin,
};
use vcue_splice::{synthesize_shot_mp4, SynthTierStyle, SynthVisualSpec};

static SEQ: AtomicU64 = AtomicU64::new(1);

fn temp_ws(tag: &str) -> PathBuf {
    let n = SEQ.fetch_add(1, Ordering::Relaxed);
    let d = crate::base_temp_dir().join(format!(
        "vcue_r57_keep_sel_{tag}_{}_{}",
        std::process::id(),
        n
    ));
    let _ = fs::remove_dir_all(&d);
    fs::create_dir_all(&d).expect("mkdir ws");
    d
}

fn sv(items: &[&str]) -> Vec<String> {
    items.iter().map(|s| s.to_string()).collect()
}

fn synth_mp4(path: &Path, seed: u64, frames: u32, label: &str) {
    synthesize_shot_mp4(
        path,
        &SynthVisualSpec::new(160, 90, 24, frames, seed, SynthTierStyle::Standard, label),
    )
    .expect("synthesize mp4");
}

fn workspace_fingerprint(ws: &Path) -> (String, String, BTreeSet<String>) {
    let proj_sha = sha256_file(&ws.join(PROJECT_V4_FILENAME)).expect("hash project");
    let hist_sha = sha256_file(&ws.join(HISTORY_V4_FILENAME)).expect("hash history");
    let takes_dir = ws.join("media/takes");
    let files = if takes_dir.is_dir() {
        fs::read_dir(&takes_dir)
            .expect("read takes dir")
            .flatten()
            .map(|e| e.file_name().to_string_lossy().into_owned())
            .collect()
    } else {
        BTreeSet::new()
    };
    (proj_sha, hist_sha, files)
}

fn queue_register_take(ws: &Path, shot_id: &str, take_id: &str) {
    let (mut p, h) = load_v4_workspace(ws).expect("load ws for queue");
    let src_rel = p
        .takes
        .iter()
        .find(|t| t.shot_id == shot_id)
        .unwrap_or(&p.takes[0])
        .video
        .path
        .clone();
    let dest_rel = format!("media/{take_id}.mp4");
    fs::copy(ws.join(&src_rel), ws.join(&dest_rel)).expect("copy queue mp4");
    let vref = FileRef::from_file(ws.join(&dest_rel), &dest_rel).expect("hash queue mp4");
    p.append_take(Take {
        id: take_id.to_string(),
        shot_id: shot_id.to_string(),
        origin: TakeOrigin::Generated,
        video: vref,
        in_frame: 0,
        frame_count: 108,
        parent_take_id: None,
        repair_id: None,
        recipe: None,
        quality_tier: None,
        first_frame_sha256: None,
    })
    .expect("append queue take");
    p.shot_mut(shot_id).unwrap().selected_take_id = Some(take_id.to_string());
    save_v4_workspace_pair(ws, &p, &h).expect("save queue pair");
}

#[test]
fn r57_single_shot_and_dir_keep_selection_and_unselected_shot_and_undo_redo() {
    let ws = temp_ws("single_dir_undo");
    create_gen09_sample_project(&ws).expect("sample");
    let (mut p0, h0) = load_v4_workspace(&ws).expect("load0");
    assert!(
        p0.chapter.shot_ids.len() >= 2,
        "sample project needs at least 2 shots"
    );
    for extra_id in ["sh_03_unselected", "sh_04_queue"] {
        let mut extra_shot = p0.shots[0].clone();
        extra_shot.id = extra_id.to_string();
        extra_shot.selected_take_id = None;
        extra_shot.approved_take_id = None;
        p0.shots.push(extra_shot);
        p0.chapter.shot_ids.push(extra_id.to_string());
    }

    let s1 = p0.chapter.shot_ids[0].clone(); // selected + approved
    let s2 = p0.chapter.shot_ids[1].clone(); // selected, unapproved
    let s3 = "sh_03_unselected".to_string(); // unselected (None)
    let s4 = "sh_04_queue".to_string(); // untouched shot for external queue take

    let orig_s1_sel = p0.shot(&s1).unwrap().selected_take_id.clone().expect("s1 sel");
    p0.shot_mut(&s1).unwrap().approved_take_id = Some(orig_s1_sel.clone());

    let orig_s2_sel = p0.shot(&s2).unwrap().selected_take_id.clone().expect("s2 sel");
    p0.shot_mut(&s2).unwrap().approved_take_id = None;

    p0.shot_mut(&s3).unwrap().selected_take_id = None;
    p0.shot_mut(&s3).unwrap().approved_take_id = None;

    p0.validate().expect("seeded project valid");
    save_v4_workspace_pair(&ws, &p0, &h0).expect("save seeded");
    let base_take_count = p0.takes.len();

    let incoming = ws.join("incoming");
    fs::create_dir_all(&incoming).expect("mkdir incoming");
    let single_s1 = incoming.join("single_s1.mp4");
    let single_s3 = incoming.join("single_s3.mp4");
    synth_mp4(&single_s1, 5701, 24, "s1_cand");
    synth_mp4(&single_s3, 5702, 24, "s3_cand");

    // 1a. Single-shot import with --keep-selection on selected+approved shot s1
    let ws_str = ws.display().to_string();
    let s1_mp4_str = single_s1.display().to_string();
    let out1 = run_cli_outcome(&sv(&[
        "import-take",
        "--root",
        &ws_str,
        "--shot",
        &s1,
        "--video",
        &s1_mp4_str,
        "--keep-selection",
    ]));
    assert!(out1.ok, "single --keep-selection failed: {}", out1.human_text);
    assert_eq!(out1.exit_code, 0);
    assert_eq!(out1.data["item"]["shot_id"], s1);
    assert_eq!(out1.data["item"]["approved"], false);
    assert_eq!(out1.data["item"]["keep_selection"], true);
    assert!(
        out1.human_text.contains("keep_selection=true"),
        "human text should mention keep_selection=true: {}",
        out1.human_text
    );
    let tid1 = out1.data["item"]["take_id"].as_str().unwrap().to_string();
    let rel1 = out1.data["item"]["video_rel_path"].as_str().unwrap().to_string();

    let (p1, _) = load_v4_workspace(&ws).expect("load1");
    p1.validate().expect("valid after single keep-selection");
    assert_eq!(p1.takes.len(), base_take_count + 1);
    assert!(p1.take(&tid1).is_some(), "new take must be appended");
    assert_eq!(
        p1.shot(&s1).unwrap().selected_take_id.as_deref(),
        Some(orig_s1_sel.as_str()),
        "selected_take_id must stay unchanged"
    );
    assert_eq!(
        p1.shot(&s1).unwrap().approved_take_id.as_deref(),
        Some(orig_s1_sel.as_str()),
        "approved_take_id must stay unchanged"
    );
    assert!(p1.shot(&s1).unwrap().is_selected_approved());

    // Re-running with --keep-selection --changed-only skips the already-imported unselected take
    let out1_dup = run_cli_outcome(&sv(&[
        "import-take",
        "--root",
        &ws_str,
        "--shot",
        &s1,
        "--video",
        &s1_mp4_str,
        "--keep-selection",
        "--changed-only",
    ]));
    assert!(out1_dup.ok);
    assert_eq!(out1_dup.data["unchanged"], true);
    let (p1_dup, _) = load_v4_workspace(&ws).expect("load1_dup");
    assert_eq!(p1_dup.takes.len(), base_take_count + 1);

    // 1b. Single-shot import with --keep-selection on unselected shot s3 (selected_take_id == None)
    let s3_mp4_str = single_s3.display().to_string();
    let out_s3 = run_cli_outcome(&sv(&[
        "import-take",
        "--root",
        &ws_str,
        "--shot",
        &s3,
        "--video",
        &s3_mp4_str,
        "--keep-selection",
    ]));
    assert!(out_s3.ok, "unselected --keep-selection failed: {}", out_s3.human_text);
    let tid_s3 = out_s3.data["item"]["take_id"].as_str().unwrap().to_string();
    let (p_s3, _) = load_v4_workspace(&ws).expect("load_s3");
    p_s3.validate().expect("valid with unselected shot having takes");
    assert!(p_s3.take(&tid_s3).is_some());
    assert_eq!(
        p_s3.shot(&s3).unwrap().selected_take_id,
        None,
        "shot without selected take must stay unselected under --keep-selection"
    );
    assert_eq!(p_s3.shot(&s3).unwrap().approved_take_id, None);

    // Undo single-shot import on s3: removes tid_s3, keeps selected/approved as None, keeps MP4
    let (mut p_u, mut h_u) = load_v4_workspace(&ws).expect("load for undo s3");
    undo_v4(&ws, &mut p_u, &mut h_u).expect("undo s3");
    assert!(p_u.take(&tid_s3).is_none(), "undo must remove imported s3 take");
    assert_eq!(p_u.shot(&s3).unwrap().selected_take_id, None);
    assert_eq!(p_u.shot(&s3).unwrap().approved_take_id, None);
    assert!(p_u.take(&tid1).is_some(), "earlier s1 import remains");

    // Undo single-shot import on s1: removes tid1, keeps s1 selected & approved, keeps MP4 on disk
    undo_v4(&ws, &mut p_u, &mut h_u).expect("undo s1");
    assert_eq!(p_u.takes.len(), base_take_count);
    assert!(p_u.take(&tid1).is_none(), "undo must remove imported s1 take");
    assert_eq!(
        p_u.shot(&s1).unwrap().selected_take_id.as_deref(),
        Some(orig_s1_sel.as_str())
    );
    assert_eq!(
        p_u.shot(&s1).unwrap().approved_take_id.as_deref(),
        Some(orig_s1_sel.as_str())
    );
    assert!(ws.join(&rel1).is_file(), "undo must never delete MP4 on disk");

    // Redo restores tid1 while keeping s1 selection & approval untouched
    redo_v4(&ws, &mut p_u, &mut h_u).expect("redo s1");
    assert!(p_u.take(&tid1).is_some());
    assert_eq!(
        p_u.shot(&s1).unwrap().selected_take_id.as_deref(),
        Some(orig_s1_sel.as_str())
    );
    assert_eq!(
        p_u.shot(&s1).unwrap().approved_take_id.as_deref(),
        Some(orig_s1_sel.as_str())
    );

    // 1c. Bulk --dir import with --keep-selection across s1 (approved), s2 (selected), s3 (None)
    let dir_batch = ws.join("batch_dir");
    fs::create_dir_all(&dir_batch).expect("mkdir batch_dir");
    synth_mp4(&dir_batch.join(format!("{s1}.mp4")), 5711, 20, "dir_s1");
    synth_mp4(&dir_batch.join(format!("{s2}.mp4")), 5712, 20, "dir_s2");
    synth_mp4(&dir_batch.join(format!("{s3}.mp4")), 5713, 20, "dir_s3");
    let dir_str = dir_batch.display().to_string();

    let (p_before_dir, _) = load_v4_workspace(&ws).expect("load before dir");
    let before_dir_count = p_before_dir.takes.len();

    let out_dir = run_cli_outcome(&sv(&[
        "import-take",
        "--root",
        &ws_str,
        "--dir",
        &dir_str,
        "--keep-selection",
    ]));
    assert!(out_dir.ok, "dir --keep-selection failed: {}", out_dir.human_text);
    assert_eq!(out_dir.data["keep_selection"], true);
    assert!(out_dir.human_text.contains("keep_selection=true"));
    let imported_arr = out_dir.data["summary"]["imported"].as_array().unwrap();
    assert_eq!(imported_arr.len(), 3);
    let mut batch_tids = Vec::new();
    let mut batch_rels = Vec::new();
    for item in imported_arr {
        assert_eq!(item["keep_selection"], true);
        assert_eq!(item["approved"], false);
        batch_tids.push(item["take_id"].as_str().unwrap().to_string());
        batch_rels.push(item["video_rel_path"].as_str().unwrap().to_string());
    }

    let (p_after_dir, _) = load_v4_workspace(&ws).expect("load after dir");
    p_after_dir.validate().expect("valid after dir keep-selection");
    assert_eq!(p_after_dir.takes.len(), before_dir_count + 3);
    for tid in &batch_tids {
        assert!(p_after_dir.take(tid).is_some());
    }
    assert_eq!(
        p_after_dir.shot(&s1).unwrap().selected_take_id.as_deref(),
        Some(orig_s1_sel.as_str())
    );
    assert_eq!(
        p_after_dir.shot(&s1).unwrap().approved_take_id.as_deref(),
        Some(orig_s1_sel.as_str())
    );
    assert_eq!(
        p_after_dir.shot(&s2).unwrap().selected_take_id.as_deref(),
        Some(orig_s2_sel.as_str())
    );
    assert_eq!(p_after_dir.shot(&s2).unwrap().approved_take_id, None);
    assert_eq!(p_after_dir.shot(&s3).unwrap().selected_take_id, None);
    assert_eq!(p_after_dir.shot(&s3).unwrap().approved_take_id, None);

    // 6. Concurrent external queue take on s4, then Undo batch import -> removes ONLY the 3 batch
    //    takes while preserving s1/s2/s3 selection & approval AND keeping s4's queue take!
    queue_register_take(&ws, &s4, "tk_q_keep_sel_s4");
    let (mut p_undo_dir, mut h_undo_dir) = load_v4_workspace(&ws).expect("load for dir undo");
    undo_v4(&ws, &mut p_undo_dir, &mut h_undo_dir).expect("undo dir keep-selection");
    for (tid, rel) in batch_tids.iter().zip(batch_rels.iter()) {
        assert!(p_undo_dir.take(tid).is_none(), "batch take {tid} must be removed by undo");
        assert!(ws.join(rel).is_file(), "undo must preserve disk file {rel}");
    }
    assert_eq!(
        p_undo_dir.shot(&s1).unwrap().selected_take_id.as_deref(),
        Some(orig_s1_sel.as_str())
    );
    assert_eq!(
        p_undo_dir.shot(&s1).unwrap().approved_take_id.as_deref(),
        Some(orig_s1_sel.as_str())
    );
    assert_eq!(
        p_undo_dir.shot(&s2).unwrap().selected_take_id.as_deref(),
        Some(orig_s2_sel.as_str())
    );
    assert_eq!(p_undo_dir.shot(&s2).unwrap().approved_take_id, None);
    assert_eq!(p_undo_dir.shot(&s3).unwrap().selected_take_id, None);
    assert_eq!(p_undo_dir.shot(&s3).unwrap().approved_take_id, None);
    assert!(p_undo_dir.take("tk_q_keep_sel_s4").is_some(), "queue take must survive undo");
    assert_eq!(
        p_undo_dir.shot(&s4).unwrap().selected_take_id.as_deref(),
        Some("tk_q_keep_sel_s4")
    );

    // Redo restores all 3 batch takes while keeping s1/s2/s3 selection & approval and queue take
    redo_v4(&ws, &mut p_undo_dir, &mut h_undo_dir).expect("redo dir keep-selection");
    for tid in &batch_tids {
        assert!(p_undo_dir.take(tid).is_some(), "redo must restore {tid}");
    }
    assert_eq!(
        p_undo_dir.shot(&s1).unwrap().selected_take_id.as_deref(),
        Some(orig_s1_sel.as_str())
    );
    assert_eq!(
        p_undo_dir.shot(&s1).unwrap().approved_take_id.as_deref(),
        Some(orig_s1_sel.as_str())
    );
    assert_eq!(p_undo_dir.shot(&s3).unwrap().selected_take_id, None);
    assert!(p_undo_dir.take("tk_q_keep_sel_s4").is_some());

    let _ = fs::remove_dir_all(&ws);
}

#[test]
fn r57_approve_conflict_dry_run_default_compat_and_help_text() {
    let ws = temp_ws("conflict_dryrun_help");
    create_gen09_sample_project(&ws).expect("sample");
    let (p0, _) = load_v4_workspace(&ws).expect("load0");
    let s1 = p0.chapter.shot_ids[0].clone();
    let orig_s1_sel = p0.shot(&s1).unwrap().selected_take_id.clone().expect("s1 sel");

    let clips = ws.join("clips");
    fs::create_dir_all(&clips).expect("mkdir clips");
    let s1_mp4 = clips.join(format!("{s1}.mp4"));
    synth_mp4(&s1_mp4, 5720, 24, "s1_test");

    let ws_str = ws.display().to_string();
    let mp4_str = s1_mp4.display().to_string();
    let clips_str = clips.display().to_string();

    let fp_before = workspace_fingerprint(&ws);

    // 3. Combining --approve and --keep-selection must fail with exit 2 and zero disk changes
    for cmd_args in [
        sv(&[
            "import-take", "--root", &ws_str, "--shot", &s1, "--video", &mp4_str,
            "--approve", "--keep-selection",
        ]),
        sv(&[
            "import-take", "--root", &ws_str, "--shot", &s1, "--video", &mp4_str,
            "--approve", "--keep-selection", "--dry-run",
        ]),
        sv(&[
            "import-take", "--root", &ws_str, "--dir", &clips_str,
            "--approve", "--keep-selection",
        ]),
        sv(&[
            "import-take", "--root", &ws_str, "--dir", &clips_str,
            "--approve", "--keep-selection", "--dry-run",
        ]),
        sv(&[
            "import-take", "--root", &ws_str, "--shot", &s1, "--video", &mp4_str,
            "--keep-selection", "notabool",
        ]),
        sv(&[
            "import-take", "--root", &ws_str, "--shot", &s1, "--video", &mp4_str,
            "--approve", "yes",
        ]),
        sv(&[
            "import-take", "--root", &ws_str, "--shot", &s1, "--video", &mp4_str,
            "--changed-only", "1",
        ]),
        sv(&[
            "import-take", "--root", &ws_str, "--shot", &s1, "--video", &mp4_str,
            "--keep-selection=true",
        ]),
        sv(&[
            "import-take", "--root", &ws_str, "--shot", &s1, "--video", &mp4_str,
            "--keep-selection=true", "--dry-run",
        ]),
        sv(&[
            "import-take", "--root", &ws_str, "--shot", &s1, "--video", &mp4_str,
            "--keep-selecton",
        ]),
        sv(&[
            "import-take", "--root", &ws_str, "--dir", &clips_str,
            "--keep-selecton",
        ]),
    ] {
        let res = run_cli_outcome(&cmd_args);
        assert!(!res.ok, "expected rejection for {cmd_args:?}");
        assert_eq!(res.exit_code, 2, "expected exit 2 for {cmd_args:?}: {}", res.human_text);
        if cmd_args.iter().any(|a| a == "--keep-selection=true" || a == "--keep-selecton") {
            assert!(
                res.human_text.contains("unknown flag"),
                "expected 'unknown flag' error for {cmd_args:?}, got: {}",
                res.human_text
            );
        }
        assert_eq!(
            workspace_fingerprint(&ws),
            fp_before,
            "rejected call must not modify any workspace files"
        );
    }

    // Library API also rejects approve + keep_selection without touching disk
    let bad_cfg = TakeImportOptions {
        approve: true,
        changed_only: false,
        keep_selection: true,
    };
    assert!(import_take_for_shot_with_config(&ws, &s1, &s1_mp4, bad_cfg).is_err());
    assert!(import_takes_from_dir_with_config(&ws, &clips, bad_cfg).is_err());
    assert_eq!(workspace_fingerprint(&ws), fp_before);

    // 4. --dry-run with --keep-selection indicates selection preservation & changes nothing
    let dry_shot = run_cli_outcome(&sv(&[
        "import-take", "--root", &ws_str, "--shot", &s1, "--video", &mp4_str,
        "--keep-selection", "--dry-run",
    ]));
    assert!(dry_shot.ok);
    assert!(dry_shot.dry_run);
    assert_eq!(dry_shot.data["status"], "dry_run");
    assert_eq!(dry_shot.data["keep_selection"], true);
    assert!(dry_shot.human_text.contains("keep_selection=true"));
    assert!(dry_shot.human_text.contains("unselected"));
    assert_eq!(workspace_fingerprint(&ws), fp_before);

    let dry_dir = run_cli_outcome(&sv(&[
        "import-take", "--root", &ws_str, "--dir", &clips_str,
        "--keep-selection", "--dry-run",
    ]));
    assert!(dry_dir.ok);
    assert!(dry_dir.dry_run);
    assert_eq!(dry_dir.data["mode"], "dir");
    assert_eq!(dry_dir.data["keep_selection"], true);
    assert!(dry_dir.human_text.contains("keep_selection=true"));
    assert_eq!(workspace_fingerprint(&ws), fp_before);

    // 2. Without --keep-selection: dry-run & live output match v0.0.42 (no keep_selection field,
    //    and default import selects the newly imported take)
    let dry_default = run_cli_outcome(&sv(&[
        "import-take", "--root", &ws_str, "--shot", &s1, "--video", &mp4_str, "--dry-run",
    ]));
    assert!(dry_default.ok);
    assert!(
        dry_default.data.get("keep_selection").is_none(),
        "default dry-run JSON must stay compatible with v0.0.42"
    );
    assert!(
        !dry_default.human_text.contains("keep_selection"),
        "default dry-run human text must stay compatible with v0.0.42"
    );
    assert_eq!(workspace_fingerprint(&ws), fp_before);

    let live_default = run_cli_outcome(&sv(&[
        "import-take", "--root", &ws_str, "--shot", &s1, "--video", &mp4_str,
    ]));
    assert!(live_default.ok);
    assert!(
        live_default.data["item"].get("keep_selection").is_none(),
        "default item JSON must omit keep_selection for v0.0.42 compatibility"
    );
    assert!(!live_default.human_text.contains("keep_selection"));
    let new_tid = live_default.data["item"]["take_id"].as_str().unwrap().to_string();
    assert_ne!(new_tid, orig_s1_sel);
    let (p_after, _) = load_v4_workspace(&ws).expect("load after default");
    assert_eq!(
        p_after.shot(&s1).unwrap().selected_take_id.as_deref(),
        Some(new_tid.as_str()),
        "without --keep-selection, newly imported take must become selected"
    );

    // 5. Help text documents --keep-selection and unselected-shot behavior clearly
    let global_help = format_help_text();
    assert!(global_help.contains("--keep-selection"));
    assert!(global_help.contains("unselected"));

    let spec = find_command("import-take").expect("import-take spec");
    assert!(spec.usage.contains("--keep-selection"));
    assert!(spec.usage.contains("--approve | --keep-selection"));
    let cmd_help = format_command_help_text(&spec);
    assert!(cmd_help.contains("--keep-selection"));
    assert!(cmd_help.contains("remain unselected (None)"));
    assert!(cmd_help.contains("Cannot be combined with --approve"));
    assert!(cmd_help.contains("currently selected take"));
    assert!(cmd_help.contains("with --keep-selection, compares against any existing take"));

    let _ = fs::remove_dir_all(&ws);
}
