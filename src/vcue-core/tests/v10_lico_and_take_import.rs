//! V10 Wave 1 verification:
//! 1. Extended RemarkContext (frame range + chapter time + video_path) & `lico_session` roundtrip.
//! 2. Mock `VCUE_LICO_BIN` live send -> remark persisted FIRST, stdin includes shot/range/video/text,
//!    JSON `{"request_id":"...","answer":"고쳤습니다"}` stored with `lico_status = "replied"`.
//! 3. Missing / failing `VCUE_LICO_BIN` -> remark safely preserved with `lico_status = "offline_saved"`.
//! 4. `vcue import-take --shot` and `--dir` import real MP4s non-destructively, preserve planned
//!    `shot.duration_frames`, record `first_frame_sha256`, and set `fixed_watch_again = Some(true)`.

use serde_json::json;
use std::env;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Mutex;
use vcue_core::{
    add_remark, dispatch, get_remarks_lico_session, load_remarks, load_v4_workspace, reply_remark,
    save_v4_workspace_pair, send_remark_to_lico_and_store_reply, set_remarks_lico_session,
    DispatchOptions,
};
use vcue_model::{
    Chapter, FileRef, KeyframeCandidate, ProjectHistoryV4, ProjectV4, QualityTier, RemarkContext,
    RemarkStatus, Shot, FIRST_FRAME_NONE_SENTINEL, REMARKS_V1_FILENAME, SCHEMA_PROJECT_V4,
};
use vcue_splice::{synthesize_shot_mp4, SynthTierStyle, SynthVisualSpec};

static NEXT_ID: AtomicU64 = AtomicU64::new(1);
static LICO_ENV_LOCK: Mutex<()> = Mutex::new(());

fn temp_ws(tag: &str) -> PathBuf {
    let n = NEXT_ID.fetch_add(1, Ordering::Relaxed);
    let base = env::var_os("TMPDIR")
        .map(PathBuf::from)
        .unwrap_or_else(env::temp_dir);
    let dir = base.join(format!("vcue_v10_{tag}_{}_{n}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).expect("create temp workspace");
    dir
}

struct EnvGuard {
    prev: Option<String>,
}

impl EnvGuard {
    fn set(val: &str) -> Self {
        let prev = env::var("VCUE_LICO_BIN").ok();
        env::set_var("VCUE_LICO_BIN", val);
        Self { prev }
    }
}

impl Drop for EnvGuard {
    fn drop(&mut self) {
        match &self.prev {
            Some(v) => env::set_var("VCUE_LICO_BIN", v),
            None => env::remove_var("VCUE_LICO_BIN"),
        }
    }
}

fn write_executable(path: &Path, content: &str) {
    fs::write(path, content).expect("write mock executable");
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mut perms = fs::metadata(path).expect("metadata").permissions();
        perms.set_mode(0o755);
        fs::set_permissions(path, perms).expect("chmod +x");
    }
}

fn seed_v4_project(ws: &Path) -> ProjectV4 {
    let kf_dir = ws.join("media/keyframes");
    fs::create_dir_all(&kf_dir).expect("mkdir keyframes");
    let kf_abs = kf_dir.join("sh_01_kf.png");
    fs::write(&kf_abs, b"fake-png-bytes-for-hash-check").expect("write kf");
    let kf_ref = FileRef::from_file(&kf_abs, "media/keyframes/sh_01_kf.png").expect("hash kf");

    let proj = ProjectV4 {
        schema: SCHEMA_PROJECT_V4.to_string(),
        chapter: Chapter {
            schema: "vcue.chapter/v4".to_string(),
            id: "ch_v10_test".to_string(),
            title: "V10 Take Import Test".to_string(),
            fps: 24,
            width: 320,
            height: 180,
            shot_ids: vec!["sh_01".into(), "sh_02".into(), "sh_03".into()],
            bgm_regions: Vec::new(),
            bgm_candidates: Vec::new(),
            selected_bgm_candidate_id: None,
            script: Vec::new(),
            bgm_mix: None,
            bgm_dips: Vec::new(),
        },
        sheets: Vec::new(),
        lines: Vec::new(),
        shots: vec![
            Shot {
                id: "sh_01".into(),
                title: "Shot One".into(),
                direction: "Wide shot".into(),
                duration_frames: 48,
                lines: Vec::new(),
                sheet_ids: Vec::new(),
                selected_take_id: None,
                approved_take_id: None,
                quality_tier: QualityTier::Standard,
                blocking: None,
                first_frames: vec![KeyframeCandidate {
                    id: "kf_01".into(),
                    image: kf_ref,
                    recipe: None,
                }],
                selected_first_frame_id: Some("kf_01".into()),
                approved_first_frame_id: Some("kf_01".into()),
                no_first_frame: false,
                part_label: None, act_label: None,
            },
            Shot {
                id: "sh_02".into(),
                title: "Shot Two".into(),
                direction: "Medium shot".into(),
                duration_frames: 72,
                lines: Vec::new(),
                sheet_ids: Vec::new(),
                selected_take_id: None,
                approved_take_id: None,
                quality_tier: QualityTier::Draft,
                blocking: None,
                first_frames: Vec::new(),
                selected_first_frame_id: None,
                approved_first_frame_id: None,
                no_first_frame: true,
                part_label: None, act_label: None,
            },
            Shot {
                id: "sh_03".into(),
                title: "Shot Three".into(),
                direction: "Close shot".into(),
                duration_frames: 60,
                lines: Vec::new(),
                sheet_ids: Vec::new(),
                selected_take_id: None,
                approved_take_id: None,
                quality_tier: QualityTier::Highlight,
                blocking: None,
                first_frames: Vec::new(),
                selected_first_frame_id: None,
                approved_first_frame_id: None,
                no_first_frame: true,
                part_label: None, act_label: None,
            },
        ],
        takes: Vec::new(),
        repairs: Vec::new(),
        sets: Vec::new(),
    };
    save_v4_workspace_pair(ws, &proj, &ProjectHistoryV4::new()).expect("save v4 ws");
    proj
}

#[test]
fn range_and_video_context_roundtrip_and_lico_session_config() {
    let _lock = LICO_ENV_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let _env_guard = EnvGuard::set("/nonexistent/vcue_test_lico_not_installed");
    let ws = temp_ws("range_session");
    assert_eq!(get_remarks_lico_session(&ws).expect("default session"), None);

    let opts = DispatchOptions {
        json: true,
        dry_run: false,
        root: Some(ws.clone()),
    };

    // CLI --set-session and roundtrip
    let set_out = dispatch("remarks", &json!({ "set_session": "director-agent" }), &opts);
    assert!(set_out.ok, "set_session failed: {}", set_out.human_text);
    assert_eq!(
        get_remarks_lico_session(&ws).expect("read session"),
        Some("director-agent".to_string())
    );

    // Add remark with range frames, chapter time, and video_path
    let add_out = dispatch(
        "remarks",
        &json!({
            "add": "Soften specular rim on frames 12..36",
            "tab": "watch",
            "shot": "sh_01",
            "frame": 18,
            "global_frame": 118,
            "range_start": 12,
            "range_end": 36,
            "range_start_global": 112,
            "range_end_global": 136,
            "chapter_time_sec": 4.92,
            "video_path": "media/takes/sh_01_imp_0001.mp4",
        }),
        &opts,
    );
    assert!(add_out.ok, "add failed: {}", add_out.human_text);

    let store = load_remarks(&ws).expect("reload store");
    assert_eq!(store.lico_session.as_deref(), Some("director-agent"));
    assert_eq!(store.remarks.len(), 1);
    let ctx = &store.remarks[0].context;
    assert_eq!(ctx.range_start_frame, Some(12));
    assert_eq!(ctx.range_end_frame, Some(36));
    assert_eq!(ctx.range_start_global, Some(112));
    assert_eq!(ctx.range_end_global, Some(136));
    assert_eq!(ctx.chapter_time_sec, Some(4.92));
    assert_eq!(
        ctx.video_path.as_deref(),
        Some("media/takes/sh_01_imp_0001.mp4")
    );

    // Resolving via reply_remark sets fixed_watch_again = Some(true)
    let resolved = reply_remark(&ws, "rem_0001", "Done", RemarkStatus::Done).expect("reply");
    assert_eq!(resolved.fixed_watch_again, Some(true));

    // CLI --clear-session clears lico_session back to None
    let clr = dispatch("remarks", &json!({ "clear_session": true }), &opts);
    assert!(clr.ok, "clear_session failed: {}", clr.human_text);
    assert_eq!(get_remarks_lico_session(&ws).expect("cleared"), None);

    // Explicit helper roundtrip
    assert_eq!(
        set_remarks_lico_session(&ws, Some("  studio-helper  ")).expect("set"),
        Some("studio-helper".to_string())
    );
    assert_eq!(set_remarks_lico_session(&ws, Some("   ")).expect("blank clears"), None);
}

#[test]
fn mock_lico_bridge_persists_first_sends_context_and_stores_reply() {
    let _lock = LICO_ENV_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let ws = temp_ws("lico_ok");
    let captured_stdin = ws.join("captured_stdin.txt");
    let captured_args = ws.join("captured_args.txt");
    let remarks_path = ws.join(REMARKS_V1_FILENAME);
    let mock_bin = ws.join("mock_lico");

    let script = format!(
        "#!/bin/sh\n\
         test -f \"{}\" || exit 99\n\
         printf '%s\\n' \"$@\" > \"{}\"\n\
         cat > \"{}\"\n\
         printf '{{\"request_id\":\"rem_0001\",\"answer\":\"고쳤습니다\"}}\\n'\n",
        remarks_path.display(),
        captured_args.display(),
        captured_stdin.display(),
    );
    write_executable(&mock_bin, &script);
    let _env = EnvGuard::set(&mock_bin.to_string_lossy());

    let entry = add_remark(
        &ws,
        "Fix eyebrow flicker across the middle span",
        RemarkContext {
            tab: "watch".to_string(),
            shot_id: Some("sh_02".to_string()),
            local_frame: Some(24),
            global_frame: Some(72),
            range_start_frame: Some(15),
            range_end_frame: Some(40),
            range_start_global: Some(63),
            range_end_global: Some(88),
            chapter_time_sec: Some(3.0),
            take_id: None,
            video_path: Some("media/takes/sh_02_imp_0001.mp4".to_string()),
            audio_paths: None,
            bgm_candidate_id: None,
            bgm_label: None,
            bgm_pos_sec: None,
            referenced_takes: None,
        },
    )
    .expect("save remark before lico send");
    assert!(remarks_path.is_file());

    let answer = send_remark_to_lico_and_store_reply(&ws, &entry.id, "mock-director", 30)
        .expect("lico send ok");
    assert_eq!(answer, "고쳤습니다");

    let store = load_remarks(&ws).expect("reload remarks");
    assert_eq!(store.remarks[0].reply.as_deref(), Some("고쳤습니다"));
    assert_eq!(store.remarks[0].lico_status.as_deref(), Some("replied"));
    assert_eq!(store.remarks[0].lico_session.as_deref(), Some("mock-director"));
    assert!(store.remarks[0].replied_at.is_some());

    let stdin_text = fs::read_to_string(&captured_stdin).expect("read captured stdin");
    assert!(stdin_text.contains("sh_02"), "missing shot_id: {stdin_text}");
    assert!(stdin_text.contains("f15..f40"), "missing frame range: {stdin_text}");
    assert!(
        stdin_text.contains("media/takes/sh_02_imp_0001.mp4"),
        "missing video_path: {stdin_text}"
    );
    assert!(
        stdin_text.contains("Fix eyebrow flicker across the middle span"),
        "missing remark text: {stdin_text}"
    );
    assert!(stdin_text.contains("00:03.0"), "missing chapter time: {stdin_text}");

    let args_text = fs::read_to_string(&captured_args).expect("read captured args");
    let expected_req_id = vcue_core::workspace_lico_request_id(&ws, "rem_0001", 0);
    assert!(
        args_text.contains(&format!(
            "session\nsend\nmock-director\n-\n--request-id\n{expected_req_id}\n--wait\n--timeout\n30"
        )),
        "expected workspace-scoped request_id in args, got:\n{args_text}"
    );
}

#[test]
fn missing_or_failing_lico_bin_keeps_remark_safely_as_offline_saved() {
    let _lock = LICO_ENV_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let ws = temp_ws("lico_offline");

    // Case A: missing VCUE_LICO_BIN path
    let missing_bin = ws.join("does_not_exist_lico");
    {
        let _env = EnvGuard::set(&missing_bin.to_string_lossy());
        let r1 = add_remark(
            &ws,
            "Hold camera steady on sunrise",
            RemarkContext {
                tab: "video".to_string(),
                shot_id: Some("sh_01".to_string()),
                ..Default::default()
            },
        )
        .expect("add r1");

        let err = send_remark_to_lico_and_store_reply(&ws, &r1.id, "mock-director", 10)
            .expect_err("missing bin should return Err");
        assert!(err.contains("not found"), "unexpected err: {err}");

        let store = load_remarks(&ws).expect("reload");
        assert_eq!(store.remarks.len(), 1);
        assert_eq!(store.remarks[0].text, "Hold camera steady on sunrise");
        assert_eq!(
            store.remarks[0].lico_status.as_deref(),
            Some("delivery_failed")
        );
        assert!(store.remarks[0].lico_error.is_some());
        assert_eq!(store.remarks[0].reply, None);
    }

    // Case B: failing exit code mock executable
    let failing_bin = ws.join("failing_lico");
    write_executable(&failing_bin, "#!/bin/sh\necho 'session offline' >&2\nexit 1\n");
    {
        let _env = EnvGuard::set(&failing_bin.to_string_lossy());
        set_remarks_lico_session(&ws, Some("mock-director")).expect("set session");
        let opts = DispatchOptions {
            json: true,
            dry_run: false,
            root: Some(ws.clone()),
        };
        let out = dispatch(
            "remarks",
            &json!({
                "add": "Brighten lantern glow",
                "tab": "watch",
                "shot": "sh_02",
                "send_lico": true,
            }),
            &opts,
        );
        assert!(out.ok, "remark save must still succeed offline: {}", out.human_text);
        assert_eq!(out.data["lico_replied"], false);
        assert_eq!(out.data["remark"]["lico_status"], "delivery_failed");
        assert!(out.data["remark"]["lico_error"].as_str().is_some());

        let store = load_remarks(&ws).expect("reload");
        assert_eq!(store.remarks.len(), 2);
        assert_eq!(store.remarks[1].text, "Brighten lantern glow");
        assert_eq!(
            store.remarks[1].lico_status.as_deref(),
            Some("delivery_failed")
        );
    }
}

#[test]
fn cli_import_take_shot_and_dir_preserve_duration_hash_and_flag_remarks_fixed() {
    let ws = temp_ws("import_take");
    let proj_before = seed_v4_project(&ws);
    let expected_kf_sha = proj_before.shots[0]
        .current_first_frame_sha256()
        .expect("approved kf sha");

    // Seed open remarks for sh_01, sh_02, and an untouched/wont_fix remark for sh_03
    add_remark(
        &ws,
        "Needs brighter sky on shot 1",
        RemarkContext {
            tab: "watch".to_string(),
            shot_id: Some("sh_01".to_string()),
            ..Default::default()
        },
    )
    .expect("remark sh_01");
    add_remark(
        &ws,
        "Adjust pacing on shot 2",
        RemarkContext {
            tab: "watch".to_string(),
            shot_id: Some("sh_02".to_string()),
            ..Default::default()
        },
    )
    .expect("remark sh_02");
    add_remark(
        &ws,
        "Untouched shot 3 remark",
        RemarkContext {
            tab: "watch".to_string(),
            shot_id: Some("sh_03".to_string()),
            ..Default::default()
        },
    )
    .expect("remark sh_03");

    // Synthesize real MP4s with deliberately different frame counts than planned durations
    let films_dir = ws.join("incoming_films");
    fs::create_dir_all(&films_dir).expect("mkdir incoming");
    let sh01_mp4 = films_dir.join("sh_01_single.mp4");
    synthesize_shot_mp4(
        &sh01_mp4,
        &SynthVisualSpec::new(160, 90, 24, 20, 101, SynthTierStyle::Standard, "sh_01"),
    )
    .expect("synth sh01");

    let sh02_mp4 = films_dir.join("sh_02.mp4");
    synthesize_shot_mp4(
        &sh02_mp4,
        &SynthVisualSpec::new(160, 90, 24, 30, 102, SynthTierStyle::Draft, "sh_02"),
    )
    .expect("synth sh02");

    // Also add an unrelated mp4 to verify bulk dir import skips unknown stems cleanly
    let extra_mp4 = films_dir.join("unrelated_clip.mp4");
    fs::copy(&sh02_mp4, &extra_mp4).expect("copy extra");

    let opts = DispatchOptions {
        json: true,
        dry_run: false,
        root: Some(ws.clone()),
    };

    // 1. Single-shot CLI import with --approve
    let single = dispatch(
        "import-take",
        &json!({
            "shot": "sh_01",
            "video": sh01_mp4.to_string_lossy(),
            "approve": true,
        }),
        &opts,
    );
    assert!(single.ok, "single import-take failed: {}", single.human_text);
    assert_eq!(single.data["item"]["shot_id"], "sh_01");
    assert_eq!(single.data["item"]["frame_count"], 20);
    assert_eq!(single.data["item"]["planned_duration_frames"], 48);
    assert_eq!(single.data["item"]["approved"], true);
    assert_eq!(single.data["item"]["remarks_marked_fixed"], 0);

    // 2. Bulk directory CLI import without --approve
    let bulk = dispatch(
        "import-take",
        &json!({
            "dir": films_dir.to_string_lossy(),
        }),
        &opts,
    );
    assert!(bulk.ok, "dir import-take failed: {}", bulk.human_text);
    assert_eq!(bulk.data["summary"]["imported"].as_array().unwrap().len(), 1);
    assert_eq!(bulk.data["summary"]["imported"][0]["shot_id"], "sh_02");
    assert_eq!(bulk.data["summary"]["imported"][0]["frame_count"], 30);
    assert_eq!(bulk.data["summary"]["imported"][0]["planned_duration_frames"], 72);
    assert_eq!(bulk.data["summary"]["total_remarks_marked_fixed"], 0);
    let skipped = bulk.data["summary"]["skipped_files"].as_array().unwrap();
    assert!(skipped.iter().any(|v| v == "unrelated_clip.mp4"));

    // Verify workspace invariants on disk
    let (proj, hist) = load_v4_workspace(&ws).expect("reload v4 workspace");
    assert_eq!(hist.undo_stack.len(), 2, "one undo entry per import-take call");

    let s1 = proj.shot("sh_01").expect("sh_01");
    assert_eq!(s1.duration_frames, 48, "V3 invariant: planned duration must never mutate");
    assert!(s1.is_selected_approved());
    let t1 = proj.take(s1.selected_take_id.as_deref().unwrap()).expect("t1");
    assert_eq!(t1.frame_count, 20);
    assert_eq!(t1.first_frame_sha256.as_deref(), Some(expected_kf_sha.as_str()));
    assert!(ws.join(&t1.video.path).is_file());
    assert!(t1.video.path.starts_with("media/takes/sh_01_imp_"));

    let s2 = proj.shot("sh_02").expect("sh_02");
    assert_eq!(s2.duration_frames, 72, "V3 invariant: planned duration must never mutate");
    assert!(s2.selected_take_id.is_some());
    assert_eq!(s2.approved_take_id, None);
    let t2 = proj.take(s2.selected_take_id.as_deref().unwrap()).expect("t2");
    assert_eq!(t2.frame_count, 30);
    assert_eq!(t2.first_frame_sha256.as_deref(), Some(FIRST_FRAME_NONE_SENTINEL));
    assert!(ws.join(&t2.video.path).is_file());

    // V16 #5: import-take must NOT auto-set fixed_watch_again on unverified remarks
    let remarks = load_remarks(&ws).expect("reload remarks");
    assert_eq!(remarks.remarks[0].fixed_watch_again, None);
    assert_eq!(remarks.remarks[1].fixed_watch_again, None);
    assert_eq!(remarks.remarks[2].fixed_watch_again, None);
}
