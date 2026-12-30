//! R43 Core Undo/Redo media preservation & R42 fail-closed unreadable external project tests:
//! - Undo/Redo skips legacy automated batch/GPU registration entries (`배치 GPU 생성`, etc.)
//!   and never drops existing takes/repairs/first-frames or newer shot selections (even across
//!   restarts and without in-memory diff logs).
//! - `save_v4_workspace_pair_merging_disk` refuses to overwrite a modified on-disk
//!   `vcue_project.json` that fails to parse or validate (e.g. written by a newer VCUE version).

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use vcue_core::{
    create_gen09_sample_project, load_v4_workspace, redo_v4, save_v4_workspace_pair,
    save_v4_workspace_pair_merging_disk, undo_v4, workspace_project_sha256,
};
use vcue_model::{FileRef, Take, TakeOrigin, PROJECT_V4_FILENAME};

static SEQ: AtomicU64 = AtomicU64::new(1);

fn temp_ws(tag: &str) -> PathBuf {
    let n = SEQ.fetch_add(1, Ordering::Relaxed);
    let dir = crate::base_temp_dir().join(format!(
        "vcue_r43_core_{tag}_{}_{}",
        std::process::id(),
        n
    ));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).expect("mkdir ws");
    dir
}

fn clone_take_for_shot(ws: &Path, take_id: &str, shot_id: &str, src_rel: &str) -> Take {
    let dest_rel = format!("media/{take_id}.mp4");
    fs::copy(ws.join(src_rel), ws.join(&dest_rel)).expect("copy take mp4");
    let vref = FileRef::from_file(ws.join(&dest_rel), &dest_rel).expect("hash take mp4");
    Take {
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
    }
}

fn simulate_legacy_queue_save(ws: &Path, shot_id: &str, take_id: &str, push_legacy_undo: bool) {
    let (mut p, mut h) = load_v4_workspace(ws).expect("load ws for queue");
    let pre = p.clone();
    let src_rel = p
        .takes
        .iter()
        .find(|t| t.shot_id == shot_id)
        .unwrap_or(&p.takes[0])
        .video
        .path
        .clone();
    let t = clone_take_for_shot(ws, take_id, shot_id, &src_rel);
    p.append_take(t).expect("append queue take");
    p.shot_mut(shot_id).unwrap().selected_take_id = Some(take_id.to_string());
    if push_legacy_undo {
        h.push_undo(format!("배치 GPU 생성: {shot_id} ({take_id})"), pre);
    }
    save_v4_workspace_pair(ws, &p, &h).expect("save queue pair");
}

#[test]
fn core_undo_redo_skips_legacy_batch_entries_and_preserves_media() {
    let ws = temp_ws("undo_batch_preserve");
    create_gen09_sample_project(&ws).expect("create sample");

    let (mut p, mut h) = load_v4_workspace(&ws).expect("load sample");
    let s1 = p.chapter.shot_ids[0].clone();
    let s2 = p.chapter.shot_ids[1].clone();
    let s1_orig = p.shot(&s1).unwrap().selected_take_id.clone().unwrap();

    // Seed an alternate existing take on Shot 1 so user selection toggles between two known takes.
    let s1_alt = format!("{s1}_alt_user");
    let s1_src = p.take(&s1_orig).unwrap().video.path.clone();
    let alt_take = clone_take_for_shot(&ws, &s1_alt, &s1, &s1_src);
    p.append_take(alt_take).expect("append s1 alt");
    save_v4_workspace_pair(&ws, &p, &h).expect("save seeded alt");

    // User selects s1_alt on Shot 1 (pushing a genuine user undo entry).
    let pre_user = p.clone();
    p.shot_mut(&s1).unwrap().selected_take_id = Some(s1_alt.clone());
    h.push_undo(format!("Select take: {s1} -> {s1_alt}"), pre_user);
    save_v4_workspace_pair(&ws, &p, &h).expect("save user select");

    // External legacy queue registers 3 takes on Shot 2 with legacy `"배치 GPU 생성"` undo entries
    // PLUS 1 plain registration without an undo entry.
    for i in 0..3 {
        simulate_legacy_queue_save(&ws, &s2, &format!("tk_queue_{i}"), true);
    }
    simulate_legacy_queue_save(&ws, &s2, "tk_queue_plain", false);

    // Reload from scratch (simulating restart — zero in-memory diff log).
    let (mut p_re, mut h_re) = load_v4_workspace(&ws).expect("reload ws");
    let total_takes = p_re.takes.len();

    // Undo #1 MUST skip all 3 legacy batch entries, revert Shot 1 -> s1_orig,
    // and preserve ALL 4 queue takes + Shot 2's selection (`tk_queue_plain`).
    let undone = undo_v4(&ws, &mut p_re, &mut h_re).expect("undo #1 must revert user edit");
    assert!(undone.contains("Select take"), "unexpected undone label: {undone}");
    assert_eq!(p_re.takes.len(), total_takes, "no takes may be dropped by Undo");
    assert_eq!(
        p_re.shot(&s1).unwrap().selected_take_id.as_deref(),
        Some(s1_orig.as_str())
    );
    assert_eq!(
        p_re.shot(&s2).unwrap().selected_take_id.as_deref(),
        Some("tk_queue_plain"),
        "other shot's newly registered queue selection must survive Undo"
    );
    for id in ["tk_queue_0", "tk_queue_1", "tk_queue_2", "tk_queue_plain"] {
        assert!(p_re.take(id).is_some(), "missing take {id} after Undo");
    }

    // Undo #2 MUST report empty (no remaining user edits) and leave all takes untouched.
    assert!(undo_v4(&ws, &mut p_re, &mut h_re).is_err());
    assert_eq!(p_re.takes.len(), total_takes);

    // Redo #1 MUST restore Shot 1 -> s1_alt while keeping all 4 queue takes & Shot 2 selection.
    let redone = redo_v4(&ws, &mut p_re, &mut h_re).expect("redo #1 must succeed");
    assert!(redone.contains("Select take"), "unexpected redone label: {redone}");
    assert_eq!(p_re.takes.len(), total_takes);
    assert_eq!(
        p_re.shot(&s1).unwrap().selected_take_id.as_deref(),
        Some(s1_alt.as_str())
    );
    assert_eq!(
        p_re.shot(&s2).unwrap().selected_take_id.as_deref(),
        Some("tk_queue_plain")
    );

    let _ = fs::remove_dir_all(&ws);
}

#[test]
fn core_merge_save_refuses_to_overwrite_unreadable_or_invalid_modified_project() {
    let ws = temp_ws("fail_closed_unreadable");
    create_gen09_sample_project(&ws).expect("create sample");

    let proj_path = ws.join(PROJECT_V4_FILENAME);
    let base_sha = workspace_project_sha256(&ws).expect("base sha");
    let (base_proj, mut hist) = load_v4_workspace(&ws).expect("load sample");
    let mut local_proj = base_proj.clone();
    local_proj.chapter.title = "Local edit that must not clobber newer schema".to_string();

    // 1. Unknown top-level field written by a newer VCUE version -> parse fails.
    let mut val: serde_json::Value =
        serde_json::from_str(&fs::read_to_string(&proj_path).expect("read json")).expect("parse");
    val.as_object_mut()
        .unwrap()
        .insert("future_schema_field".to_string(), serde_json::json!(true));
    let future_bytes = serde_json::to_vec_pretty(&val).expect("serialize future");
    fs::write(&proj_path, &future_bytes).expect("write future json");

    let err = save_v4_workspace_pair_merging_disk(
        &ws,
        Some(&base_proj),
        Some(&base_sha),
        &mut local_proj,
        &mut hist,
    )
    .expect_err("must refuse to overwrite unreadable modified vcue_project.json");
    assert!(
        err.contains("refusing to overwrite modified"),
        "expected fail-closed refusal error, got: {err}"
    );
    assert_eq!(
        fs::read(&proj_path).expect("read after refusal"),
        future_bytes,
        "unreadable on-disk vcue_project.json must remain byte-for-byte untouched"
    );

    // 2. Parseable JSON that fails `ProjectV4::validate()` (dangling shot_id in chapter.shot_ids).
    let mut invalid_proj = base_proj.clone();
    invalid_proj.chapter.shot_ids.push("ghost_shot_id".to_string());
    let invalid_bytes = serde_json::to_vec_pretty(&invalid_proj).expect("serialize invalid");
    fs::write(&proj_path, &invalid_bytes).expect("write invalid json");

    let err2 = save_v4_workspace_pair_merging_disk(
        &ws,
        Some(&base_proj),
        Some(&base_sha),
        &mut local_proj,
        &mut hist,
    )
    .expect_err("must refuse to overwrite invalid modified vcue_project.json");
    assert!(
        err2.contains("refusing to overwrite modified"),
        "expected validation fail-closed error, got: {err2}"
    );
    assert_eq!(
        fs::read(&proj_path).expect("read after validation refusal"),
        invalid_bytes,
        "invalid on-disk vcue_project.json must remain byte-for-byte untouched"
    );

    let _ = fs::remove_dir_all(&ws);
}
