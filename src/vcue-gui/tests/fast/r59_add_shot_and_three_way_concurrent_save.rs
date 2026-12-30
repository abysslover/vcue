//! R59 Regression Tests (v0.0.49):
//! 1. Live GUI hot-reload (`poll_external_disk_changes`) after CLI `add-shot --before` merges
//!    the new shot(s) at the exact position and preserves the GUI's selected shot by ID.
//! 2. 3-way concurrent writer regression: two external batch queues (`gpu1` and `local_a6000`)
//!    racing via the real workspace lock/import path (on both distinct shots AND the same shot),
//!    interleaved with live native GUI edits & saves (without polling first) AND CLI
//!    `add-shot --before`, verifying 100% survival of every batch candidate, inserted shot order,
//!    GUI edits/approvals, and byte-for-byte untouched `vcue_remarks.json`.

use serde_json::json;
use std::env;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Barrier};
use std::thread;
use vcue_core::{
    add_shot_in_workspace, create_gen09_sample_project, dispatch,
    import_take_for_shot_with_config, load_v4_workspace, save_v4_workspace_pair, AddShotRequest,
    DispatchOptions, ShotInsertPosition, TakeImportOptions,
};
use vcue_gui::WorkbenchState;
use vcue_gui_primitives::controls::{Action, TextInputTarget};
use vcue_model::{sha256_file, Line, Shot, ShotLineRef, REMARKS_V1_FILENAME};
use vcue_splice::{synthesize_shot_mp4, SynthTierStyle, SynthVisualSpec};

static NEXT_ID: AtomicU64 = AtomicU64::new(1);

fn temp_ws(tag: &str) -> PathBuf {
    let n = NEXT_ID.fetch_add(1, Ordering::Relaxed);
    let base = env::var_os("TMPDIR")
        .map(PathBuf::from)
        .unwrap_or_else(env::temp_dir);
    let dir = base.join(format!("vcue_r59_gui_{tag}_{}_{n}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).expect("mkdir temp_ws");
    dir
}

fn synth_candidate_mp4(path: &Path, seed: u64, frames: u32, label: &str) {
    synthesize_shot_mp4(
        path,
        &SynthVisualSpec::new(160, 96, 24, frames, seed, SynthTierStyle::Standard, label),
    )
    .expect("synthesize candidate mp4");
}

/// Seeds a 4-shot workspace (`a2.04`, `a2.05a`, `a2.05b`, `a2.06`) with distinct lines, takes,
/// and `vcue_remarks.json` so we can simulate live `ws_gen09` production.
fn seed_four_shot_ws(ws: &Path) {
    create_gen09_sample_project(ws).expect("create sample project");
    let (mut proj, mut hist) = load_v4_workspace(ws).expect("load sample");
    let base_shot = proj.shots[0].clone();
    let base_take = proj.takes[0].clone();

    proj.shots.clear();
    proj.takes.clear();
    proj.repairs.clear();
    proj.lines.clear();
    proj.chapter.shot_ids.clear();
    proj.chapter.bgm_regions.clear();
    proj.chapter.bgm_dips.clear();

    let specs = [
        ("a2.04", "Rain Begins", 96u32, "line_a204", "The sky darkens."),
        ("a2.05a", "Ark Hull", 120u32, "line_a205a", "Timber creaks in the wind."),
        ("a2.05b", "Noah Looks Up", 144u32, "line_a205b", "Noah raises his eyes."),
        ("a2.06", "Clouds Gather", 72u32, "line_a206", "Thunder rolls across the valley."),
    ];

    for (sid, title, dur, lid, text) in specs {
        proj.lines.push(Line {
            id: lid.to_string(),
            speaker: "Narrator".to_string(),
            text: text.to_string(),
            tts_text: None,
            voice_id: "voice_narrator".to_string(),
            audio: None,
            audio_text_sha256: None,
            subtitle_only: false,
        });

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
        s.lines = vec![ShotLineRef {
            line_id: lid.to_string(),
            offset_frames: 6,
        }];
        s.selected_take_id = Some(tid);
        s.approved_take_id = None;
        proj.shots.push(s);
        proj.chapter.shot_ids.push(sid.to_string());
    }
    hist.selected_shot_id = Some("a2.05b".to_string());
    proj.validate().expect("seeded 4-shot project valid");
    save_v4_workspace_pair(ws, &proj, &hist).expect("save seeded workspace");

    let rem_out = dispatch(
        "remarks",
        &json!({ "add": "Insert a2.05c & a2.05d before a2.05b safely", "shot": "a2.05b" }),
        &DispatchOptions {
            json: true,
            dry_run: false,
            root: Some(ws.to_path_buf()),
        },
    );
    assert!(rem_out.ok, "seed remarks failed: {}", rem_out.human_text);
}

#[test]
fn r59_gui_hot_reload_after_cli_add_shot_before_preserves_selection_and_order() {
    let _env_read = crate::common::env_read_guard();
    let ws = temp_ws("gui_hotreload_add_shot");
    seed_four_shot_ws(&ws);
    let remarks_path = ws.join(REMARKS_V1_FILENAME);
    let remarks_sha_before = sha256_file(&remarks_path).expect("hash remarks");

    let mut gui = WorkbenchState::load_workspace_with_lang(Some(&ws), Some("ko"));
    gui.use_null_audio_backend();
    gui.apply_action(Action::SelectShot(2));
    assert_eq!(gui.current_shot().map(|s| s.id.as_str()), Some("a2.05b"));

    // External CLI inserts a2.05c and a2.05d immediately before a2.05b while GUI is open
    for (new_id, dur) in [("a2.05c", 96u32), ("a2.05d", 72u32)] {
        let req = AddShotRequest {
            position: ShotInsertPosition::Before {
                anchor_shot_id: "a2.05b".to_string(),
            },
            shot_id: Some(new_id.to_string()),
            title: Some(format!("Inserted {new_id}")),
            duration_frames: Some(dur),
            ..AddShotRequest::default()
        };
        add_shot_in_workspace(&ws, &req).expect("add_shot_in_workspace");
    }

    assert!(
        gui.poll_external_disk_changes(),
        "GUI must detect external add-shot changes"
    );
    assert_eq!(
        gui.project.chapter.shot_ids,
        vec!["a2.04", "a2.05a", "a2.05c", "a2.05d", "a2.05b", "a2.06"]
    );
    assert_eq!(
        gui.current_shot().map(|s| s.id.as_str()),
        Some("a2.05b"),
        "GUI must preserve its currently selected shot by ID even after its index shifted 2 -> 4"
    );
    assert_eq!(gui.selected_shot, 4);
    assert_eq!(
        sha256_file(&remarks_path).expect("hash remarks after"),
        remarks_sha_before,
        "vcue_remarks.json must remain byte-for-byte untouched"
    );

    let _ = fs::remove_dir_all(&ws);
}

#[test]
fn r59_three_way_concurrent_two_batch_queues_gui_save_and_add_shot() {
    let _env_read = crate::common::env_read_guard();
    let ws = temp_ws("three_way_race");
    seed_four_shot_ws(&ws);
    let remarks_path = ws.join(REMARKS_V1_FILENAME);
    let remarks_sha_before = sha256_file(&remarks_path).expect("hash remarks");

    // Pre-synthesize distinct candidate MP4 files for gpu1 and local_a6000 outside the race
    // so both queues race directly on workspace lock + import + JSON merge.
    let cand_dir = ws.join("_batch_cands");
    fs::create_dir_all(&cand_dir).expect("mkdir _batch_cands");
    let gpu1_r1 = [
        ("a2.04", cand_dir.join("gpu1_a204_r1.mp4"), 9101u64),
        ("a2.05a", cand_dir.join("gpu1_a205a_r1.mp4"), 9102u64),
        ("a2.05b", cand_dir.join("gpu1_a205b_r1.mp4"), 9103u64),
    ];
    let local_r1 = [
        ("a2.06", cand_dir.join("local_a206_r1.mp4"), 9201u64),
        ("a2.05a", cand_dir.join("local_a205a_r1.mp4"), 9202u64),
        ("a2.05b", cand_dir.join("local_a205b_r1.mp4"), 9203u64),
    ];
    let gpu1_r2 = ("a2.05a", cand_dir.join("gpu1_a205a_r2.mp4"), 9104u64);
    let local_r2 = ("a2.05a", cand_dir.join("local_a205a_r2.mp4"), 9204u64);

    for (_, p, seed) in gpu1_r1
        .iter()
        .chain(local_r1.iter())
        .chain([&gpu1_r2, &local_r2])
    {
        synth_candidate_mp4(p, *seed, 24, &format!("seed_{seed}"));
    }

    // 1. Live native GUI opens workspace, selects a2.05b (index 2) and its dialogue line
    //    `line_a205b` (index 2), and begins editing (pausing 1s disk auto-reload while typing).
    let mut gui = WorkbenchState::load_workspace_with_lang(Some(&ws), Some("ko"));
    gui.use_null_audio_backend();
    gui.apply_action(Action::SelectShot(2));
    gui.apply_action(Action::SelectLine(2));
    assert_eq!(gui.current_shot().map(|s| s.id.as_str()), Some("a2.05b"));
    let orig_line_text = gui
        .project
        .line("line_a205b")
        .expect("line_a205b")
        .text
        .clone();
    gui.apply_action(Action::FocusTextInput(TextInputTarget::ActiveLineText));
    gui.apply_action(Action::CommitText(" [gui edit]".to_string()));
    assert_eq!(
        gui.project.line("line_a205b").expect("line_a205b").text,
        format!("{orig_line_text} [gui edit]")
    );
    assert!(
        !gui.poll_external_disk_changes(),
        "auto-reload must remain paused while GUI text input is focused"
    );

    // 2. Round 1 race: `gpu1` batch thread + `local_a6000` batch thread + `add-shot --before a2.05b`
    //    ALL race concurrently on the same workspace while GUI holds an unpolled edit!
    let keep_cfg = TakeImportOptions {
        approve: false,
        changed_only: false,
        keep_selection: true,
    };
    let barrier = Arc::new(Barrier::new(3));

    let ws_g1 = ws.clone();
    let b_g1 = Arc::clone(&barrier);
    let jobs_g1: Vec<(String, PathBuf)> = gpu1_r1
        .iter()
        .map(|(s, p, _)| ((*s).to_string(), p.clone()))
        .collect();
    let h_gpu1 = thread::spawn(move || {
        b_g1.wait();
        let mut ids = Vec::new();
        for (sid, mp4) in jobs_g1 {
            let item = import_take_for_shot_with_config(&ws_g1, &sid, &mp4, keep_cfg)
                .expect("gpu1 import")
                .expect("gpu1 item");
            ids.push((sid, item.take_id));
        }
        ids
    });

    let ws_loc = ws.clone();
    let b_loc = Arc::clone(&barrier);
    let jobs_loc: Vec<(String, PathBuf)> = local_r1
        .iter()
        .map(|(s, p, _)| ((*s).to_string(), p.clone()))
        .collect();
    let h_local = thread::spawn(move || {
        b_loc.wait();
        let mut ids = Vec::new();
        for (sid, mp4) in jobs_loc {
            let item = import_take_for_shot_with_config(&ws_loc, &sid, &mp4, keep_cfg)
                .expect("local_a6000 import")
                .expect("local_a6000 item");
            ids.push((sid, item.take_id));
        }
        ids
    });

    let ws_add = ws.clone();
    let b_add = Arc::clone(&barrier);
    let h_add = thread::spawn(move || {
        b_add.wait();
        add_shot_in_workspace(
            &ws_add,
            &AddShotRequest {
                position: ShotInsertPosition::Before {
                    anchor_shot_id: "a2.05b".to_string(),
                },
                shot_id: Some("a2.05c".to_string()),
                title: Some("Inserted C".to_string()),
                duration_frames: Some(96),
                ..AddShotRequest::default()
            },
        )
        .expect("concurrent add-shot a2.05c")
    });

    let mut all_batch_takes = h_gpu1.join().expect("gpu1 thread panicked");
    all_batch_takes.extend(h_local.join().expect("local_a6000 thread panicked"));
    let _rep_c = h_add.join().expect("add-shot thread panicked");
    assert_eq!(all_batch_takes.len(), 6);

    // 3. GUI blurs text input and immediately approves selected take on `a2.05b` WITHOUT calling
    //    `poll_external_disk_changes()` first! 3-way merge save MUST preserve all 6 batch takes
    //    AND `a2.05c` at exact index 2 AND GUI's dialogue edit + approval!
    gui.apply_action(Action::BlurTextInput);
    assert_eq!(
        gui.current_shot().map(|s| s.id.as_str()),
        Some("a2.05b"),
        "GUI must stay focused on a2.05b after 3-way merge save"
    );
    gui.apply_action(Action::ApproveSelectedTake);

    // 4. Round 2 race while GUI is still open: second `add-shot --before a2.05b` (`a2.05d`)
    //    plus `gpu1` & `local_a6000` racing on the same shot (`a2.05a`).
    let barrier2 = Arc::new(Barrier::new(3));
    let ws_g2 = ws.clone();
    let b_g2 = Arc::clone(&barrier2);
    let p_g2 = gpu1_r2.1.clone();
    let h_gpu2 = thread::spawn(move || {
        b_g2.wait();
        let item = import_take_for_shot_with_config(&ws_g2, "a2.05a", &p_g2, keep_cfg)
            .expect("gpu1 r2 import")
            .expect("gpu1 r2 item");
        ("a2.05a".to_string(), item.take_id)
    });

    let ws_l2 = ws.clone();
    let b_l2 = Arc::clone(&barrier2);
    let p_l2 = local_r2.1.clone();
    let h_loc2 = thread::spawn(move || {
        b_l2.wait();
        let item = import_take_for_shot_with_config(&ws_l2, "a2.05a", &p_l2, keep_cfg)
            .expect("local r2 import")
            .expect("local r2 item");
        ("a2.05a".to_string(), item.take_id)
    });

    let ws_add2 = ws.clone();
    let b_add2 = Arc::clone(&barrier2);
    let h_add2 = thread::spawn(move || {
        b_add2.wait();
        add_shot_in_workspace(
            &ws_add2,
            &AddShotRequest {
                position: ShotInsertPosition::Before {
                    anchor_shot_id: "a2.05b".to_string(),
                },
                shot_id: Some("a2.05d".to_string()),
                title: Some("Inserted D".to_string()),
                duration_frames: Some(72),
                ..AddShotRequest::default()
            },
        )
        .expect("concurrent add-shot a2.05d")
    });

    all_batch_takes.push(h_gpu2.join().expect("gpu1 r2 thread panicked"));
    all_batch_takes.push(h_loc2.join().expect("local r2 thread panicked"));
    let _rep_d = h_add2.join().expect("add-shot d thread panicked");
    assert_eq!(all_batch_takes.len(), 8);

    // 5. GUI polls external disk changes -> merges Round 2 cleanly while keeping `a2.05b` selected.
    assert!(gui.poll_external_disk_changes());
    assert_eq!(gui.current_shot().map(|s| s.id.as_str()), Some("a2.05b"));

    // 6. Final end-to-end verification on BOTH disk and GUI memory
    let (disk_proj, _) = load_v4_workspace(&ws).expect("reload final workspace");
    disk_proj.validate().expect("final disk project must validate");

    let expected_order = vec!["a2.04", "a2.05a", "a2.05c", "a2.05d", "a2.05b", "a2.06"];
    assert_eq!(disk_proj.chapter.shot_ids, expected_order);
    assert_eq!(gui.project.chapter.shot_ids, expected_order);

    let expected_text = format!("{orig_line_text} [gui edit]");
    assert_eq!(
        disk_proj.line("line_a205b").expect("disk line").text,
        expected_text,
        "GUI text edit must survive on disk"
    );
    assert_eq!(
        gui.project.line("line_a205b").expect("gui line").text,
        expected_text
    );

    assert_eq!(
        disk_proj
            .shot("a2.05b")
            .and_then(|s| s.approved_take_id.as_deref()),
        Some("tk_a2.05b_base"),
        "GUI approval on a2.05b must survive on disk"
    );
    assert_eq!(
        gui.project
            .shot("a2.05b")
            .and_then(|s| s.approved_take_id.as_deref()),
        Some("tk_a2.05b_base")
    );

    // Every single batch candidate from gpu1 (4) and local_a6000 (4) must survive intact!
    for (expected_shot, take_id) in &all_batch_takes {
        let disk_take = disk_proj
            .take(take_id)
            .unwrap_or_else(|| panic!("missing batch take '{take_id}' on disk"));
        assert_eq!(&disk_take.shot_id, expected_shot);
        assert!(
            ws.join(&disk_take.video.path).is_file(),
            "missing batch take video file '{}'",
            disk_take.video.path
        );
        assert!(
            gui.project.take(take_id).is_some(),
            "missing batch take '{take_id}' in GUI memory"
        );
    }

    // All 4 original base takes must also remain intact
    for base_tid in [
        "tk_a2.04_base",
        "tk_a2.05a_base",
        "tk_a2.05b_base",
        "tk_a2.06_base",
    ] {
        assert!(disk_proj.take(base_tid).is_some(), "missing base take {base_tid}");
    }
    assert_eq!(disk_proj.takes.len(), 4 + 8);

    // `vcue_remarks.json` MUST remain 100% byte-for-byte untouched!
    assert_eq!(
        sha256_file(&remarks_path).expect("hash final remarks"),
        remarks_sha_before,
        "vcue_remarks.json must be byte-for-byte untouched across 3-way concurrent writes"
    );

    let _ = fs::remove_dir_all(&ws);
}
