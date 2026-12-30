//! R55 regression tests (v0.0.37):
//! `vcue select-take --root R --shot ID --take ID [--json] [--dry-run]`:
//! - Refuses unknown shot, unknown take, take belonging to another shot, or unknown flags with 0 disk writes
//! - Strictly preserves `approved_take_id` and `shot.duration_frames`
//! - Records an undo snapshot in `history.undo_stack`
//! - Matches desktop GUI (`action_select_shot_version`) rule on length mismatch (allowed, playhead clamped)
//! - Respects `WorkspaceLockGuard`

use serde_json::json;
use std::fs;
use std::thread;
use std::time::{Duration, Instant};
use vcue_core::v4_sample::{SAMPLE_SHOT1_ID, SAMPLE_SHOT2_ID};
use vcue_core::{
    create_gen09_sample_project, dispatch, load_v4_workspace, save_v4_workspace_pair,
    select_shot_take, DispatchOptions,
};
use vcue_job::GpuMachineLock;
use vcue_model::{sha256_file, FileRef, Take, TakeOrigin};

#[test]
fn select_take_cli_validates_preserves_approval_records_undo_and_handles_length_mismatch() {
    let base = crate::base_temp_dir().join(format!(
        "vcue_r55_select_take_{}_{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    let _ = fs::remove_dir_all(&base);
    let ws = base.join("ws");
    fs::create_dir_all(&ws).unwrap();
    create_gen09_sample_project(&ws).expect("generate v4 sample");

    let (mut proj, mut hist) = load_v4_workspace(&ws).unwrap();
    let shot1 = proj.shot(SAMPLE_SHOT1_ID).unwrap().clone();
    let orig_take = shot1.selected_take_id.clone().unwrap();
    let shot2_take = proj
        .shot(SAMPLE_SHOT2_ID)
        .unwrap()
        .selected_take_id
        .clone()
        .unwrap();
    let orig_video = proj.take(&orig_take).unwrap().video.clone();
    let dur = shot1.duration_frames;
    let short_dur = (dur / 2).max(4);

    let take_same = "take_r55_same_len".to_string();
    let take_short = "take_r55_short_len".to_string();
    proj.append_take(Take {
        id: take_same.clone(),
        shot_id: SAMPLE_SHOT1_ID.into(),
        origin: TakeOrigin::Generated,
        video: orig_video.clone(),
        in_frame: 0,
        frame_count: dur,
        parent_take_id: None,
        repair_id: None,
        recipe: None,
        quality_tier: None,
        first_frame_sha256: None,
    })
    .unwrap();
    proj.append_take(Take {
        id: take_short.clone(),
        shot_id: SAMPLE_SHOT1_ID.into(),
        origin: TakeOrigin::Generated,
        video: FileRef {
            path: orig_video.path,
            sha256: orig_video.sha256,
        },
        in_frame: 0,
        frame_count: short_dur,
        parent_take_id: None,
        repair_id: None,
        recipe: None,
        quality_tier: None,
        first_frame_sha256: None,
    })
    .unwrap();
    proj.shot_mut(SAMPLE_SHOT1_ID).unwrap().approved_take_id = Some(orig_take.clone());
    hist.selected_shot_id = Some(SAMPLE_SHOT1_ID.into());
    hist.playhead_frame = dur.saturating_sub(1);
    let undo_before = hist.undo_stack.len();
    save_v4_workspace_pair(&ws, &proj, &hist).unwrap();

    let proj_sha_before = sha256_file(&ws.join("vcue_project.json")).unwrap();
    let hist_sha_before = sha256_file(&ws.join("vcue_history.json")).unwrap();

    let opts = DispatchOptions {
        json: true,
        dry_run: false,
        root: Some(ws.clone()),
    };

    // Refusal 1: take belongs to a different shot -> error + zero disk mutation
    let bad_cross = dispatch(
        "select-take",
        &json!({ "shot": SAMPLE_SHOT1_ID, "take": shot2_take }),
        &opts,
    );
    assert!(!bad_cross.ok);
    assert!(bad_cross.human_text.contains("belongs to shot"));

    // Refusal 2: unknown take / unknown shot / unknown flag -> error + zero disk mutation
    assert!(!dispatch(
        "select-take",
        &json!({ "shot": SAMPLE_SHOT1_ID, "take": "no_such_take" }),
        &opts,
    )
    .ok);
    assert!(!dispatch(
        "select-take",
        &json!({ "shot": "no_such_shot", "take": take_same }),
        &opts,
    )
    .ok);
    let bad_flag = dispatch(
        "select-take",
        &json!({ "shot": SAMPLE_SHOT1_ID, "take": take_same, "bogus": true }),
        &opts,
    );
    assert_eq!(bad_flag.exit_code, 2);

    // Dry-run succeeds with zero disk mutation
    let dry_out = dispatch(
        "select-take",
        &json!({ "shot": SAMPLE_SHOT1_ID, "take": take_same }),
        &DispatchOptions {
            json: true,
            dry_run: true,
            root: Some(ws.clone()),
        },
    );
    assert!(dry_out.ok);
    assert_eq!(dry_out.data["status"], "dry_run");
    assert_eq!(dry_out.data["result"]["changed"], true);

    assert_eq!(
        sha256_file(&ws.join("vcue_project.json")).unwrap(),
        proj_sha_before,
        "refusals and dry-run must not mutate vcue_project.json"
    );
    assert_eq!(
        sha256_file(&ws.join("vcue_history.json")).unwrap(),
        hist_sha_before,
        "refusals and dry-run must not mutate vcue_history.json"
    );

    // Real select-take (same length): selects take, preserves approval, records undo
    let ok1 = dispatch(
        "select-take",
        &json!({ "shot": SAMPLE_SHOT1_ID, "take": take_same }),
        &opts,
    );
    assert!(ok1.ok, "select-take failed: {}", ok1.human_text);
    assert_eq!(ok1.data["result"]["changed"], true);
    assert_eq!(ok1.data["result"]["frame_count_mismatch"], false);
    assert_eq!(ok1.data["result"]["approved_take_id"], orig_take);
    assert_eq!(ok1.data["result"]["undo_depth"], undo_before + 1);

    let (mut p1, mut h1) = load_v4_workspace(&ws).unwrap();
    let s1 = p1.shot(SAMPLE_SHOT1_ID).unwrap();
    assert_eq!(s1.selected_take_id.as_deref(), Some(take_same.as_str()));
    assert_eq!(s1.approved_take_id.as_deref(), Some(orig_take.as_str()));
    assert_eq!(h1.undo_stack.len(), undo_before + 1);
    let (_lbl, restored) = h1.undo(p1.clone()).expect("undo must restore prior take");
    assert_eq!(
        restored
            .shot(SAMPLE_SHOT1_ID)
            .unwrap()
            .selected_take_id
            .as_deref(),
        Some(orig_take.as_str())
    );
    let _ = &mut p1;

    // Real select-take (shorter length -> matches GUI rule: allowed, duration unchanged, playhead clamped)
    let ok2 = dispatch(
        "select-take",
        &json!({ "shot": SAMPLE_SHOT1_ID, "take": take_short }),
        &opts,
    );
    assert!(ok2.ok, "select-take short failed: {}", ok2.human_text);
    assert_eq!(ok2.data["result"]["frame_count_mismatch"], true);
    assert_eq!(ok2.data["result"]["take_frame_count"], short_dur);
    assert_eq!(ok2.data["result"]["shot_duration_frames"], dur);

    let (p2, h2) = load_v4_workspace(&ws).unwrap();
    let s2 = p2.shot(SAMPLE_SHOT1_ID).unwrap();
    assert_eq!(s2.selected_take_id.as_deref(), Some(take_short.as_str()));
    assert_eq!(s2.approved_take_id.as_deref(), Some(orig_take.as_str()));
    assert_eq!(s2.duration_frames, dur);
    assert_eq!(h2.playhead_frame, short_dur - 1);
    assert_eq!(h2.undo_stack.len(), undo_before + 2);

    // Workspace lock is respected: hold OS flock on work/.vcue_workspace.lock for 180ms while select_shot_take waits
    let lock = GpuMachineLock::acquire_path(&ws.join("work/.vcue_workspace.lock")).unwrap();
    let releaser = thread::spawn(move || {
        thread::sleep(Duration::from_millis(180));
        drop(lock);
    });
    let t0 = Instant::now();
    let rep_locked = select_shot_take(&ws, SAMPLE_SHOT1_ID, &orig_take).unwrap();
    let elapsed = t0.elapsed();
    let _ = releaser.join();
    assert!(
        elapsed >= Duration::from_millis(150),
        "select_shot_take must wait on WorkspaceLockGuard (elapsed={elapsed:?})"
    );
    assert!(rep_locked.changed);
    assert_eq!(rep_locked.take_id, orig_take);

    let _ = fs::remove_dir_all(&base);
}
