//! V16 E2E tests for version-scoped remarks (Core + CLI):
//! - Video remarks bind to selected take (`take_id` + `video_path`) and transition to `prior`
//!   when `import-take` replaces the take (new version starts at 0 current video remarks).
//! - Voice and Music remarks survive video-only take replacement (`about = voice | music`).
//! - Legacy remarks without `take_id`/`video_path` on a shot with a take classify as `unknown`
//!   (in `prior_count`, NOT `current_count`).
//! - `import-take` does NOT auto-set `fixed_watch_again = true`.
//! - `--resolve`, `--carry-forward`, `--all`, `--prior`, `--about` (including `--reply --about`),
//!   and restoring the old take brings old remarks back to `current`.

use serde_json::json;
use std::fs;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use vcue_core::{
    add_remark_with_about, dispatch, import_take_for_shot, load_remarks, load_v4_workspace,
    save_v4_workspace_pair, DispatchOptions,
};
use vcue_model::{
    count_remark_board_statuses_for_project, remark_version_state, BgmCandidate, Chapter, FileRef,
    Line, ProjectHistoryV4, ProjectV4, QualityTier, RemarkAbout, RemarkContext, RemarkEntry,
    RemarkStatus, RemarkVersionState, RemarksStore, Shot, ShotLineRef, Take, TakeOrigin,
    REMARKS_V1_FILENAME, SCHEMA_PROJECT_V4,
};
use vcue_splice::{synthesize_shot_mp4, SynthTierStyle, SynthVisualSpec};

static SEQ: AtomicU64 = AtomicU64::new(1);

fn temp_ws(tag: &str) -> PathBuf {
    let n = SEQ.fetch_add(1, Ordering::Relaxed);
    let dir = crate::base_temp_dir().join(format!(
        "vcue_v16_core_{tag}_{}_{}",
        std::process::id(),
        n
    ));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).expect("mkdir temp ws");
    dir
}

fn seed_two_shot_ws(ws: &PathBuf) -> (String, String) {
    fs::create_dir_all(ws.join("media/takes")).expect("mkdir takes");
    fs::create_dir_all(ws.join("media/voice")).expect("mkdir voice");
    fs::create_dir_all(ws.join("media/bgm")).expect("mkdir bgm");

    let v1_rel = "media/takes/sh_01_v1.mp4";
    synthesize_shot_mp4(
        &ws.join(v1_rel),
        &SynthVisualSpec::new(160, 90, 24, 48, 11, SynthTierStyle::Draft, "sh_01_v1"),
    )
    .expect("synth v1");
    let voice_rel = "media/voice/ln_01.wav";
    fs::write(ws.join(voice_rel), b"RIFF0000WAVEfmt ").expect("dummy voice");
    let bgm_rel = "media/bgm/bgm_01.wav";
    fs::write(ws.join(bgm_rel), b"RIFF0000WAVEfmt ").expect("dummy bgm");

    let ch = Chapter {
        schema: "vcue.chapter/v4".to_string(),
        id: "ch_v16".to_string(),
        title: "V16 Test Chapter".to_string(),
        fps: 24,
        width: 160,
        height: 90,
        shot_ids: vec!["sh_01".to_string(), "sh_02".to_string()],
        bgm_regions: Vec::new(),
        bgm_candidates: vec![BgmCandidate {
            id: "bgm_cand_0001".to_string(),
            label: "Theme A".to_string(),
            audio: FileRef::from_file(ws.join(bgm_rel), bgm_rel).expect("bgm ref"),
            seed: 1,
            prompt: String::new(),
            structure: String::new(),
            duration_sec: 10,
            recipe: None,
        }],
        selected_bgm_candidate_id: Some("bgm_cand_0001".to_string()),
        script: Vec::new(),
        bgm_mix: None,
        bgm_dips: Vec::new(),
    };

    let s1 = Shot {
        id: "sh_01".to_string(),
        title: "Shot 1".to_string(),
        direction: "Opening".to_string(),
        duration_frames: 48,
        lines: vec![ShotLineRef {
            line_id: "ln_01".to_string(),
            offset_frames: 0,
        }],
        sheet_ids: Vec::new(),
        selected_take_id: Some("tk_v1".to_string()),
        approved_take_id: None,
        quality_tier: QualityTier::Draft,
        blocking: None,
        first_frames: Vec::new(),
        selected_first_frame_id: None,
        approved_first_frame_id: None,
        no_first_frame: true,
        part_label: None,
        act_label: None,
    };
    let s2 = Shot {
        id: "sh_02".to_string(),
        title: "Shot 2".to_string(),
        direction: "Second".to_string(),
        duration_frames: 48,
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
        part_label: None,
        act_label: None,
    };

    let tk_v1 = Take {
        id: "tk_v1".to_string(),
        shot_id: "sh_01".to_string(),
        origin: TakeOrigin::Imported,
        video: FileRef::from_file(ws.join(v1_rel), v1_rel).expect("v1 ref"),
        in_frame: 0,
        frame_count: 48,
        parent_take_id: None,
        repair_id: None,
        recipe: None,
        quality_tier: Some(QualityTier::Draft),
        first_frame_sha256: None,
    };
    let ln = Line {
        id: "ln_01".to_string(),
        speaker: "Narrator".to_string(),
        text: "Voice line one".to_string(),
        tts_text: None,
        voice_id: "v_narr".to_string(),
        audio: Some(FileRef::from_file(ws.join(voice_rel), voice_rel).expect("voice ref")),
        audio_text_sha256: None,
        subtitle_only: false,
    };

    let project = ProjectV4 {
        schema: SCHEMA_PROJECT_V4.to_string(),
        chapter: ch,
        shots: vec![s1, s2],
        sheets: Vec::new(),
        lines: vec![ln],
        takes: vec![tk_v1],
        repairs: Vec::new(),
        sets: Vec::new(),
        objects: Vec::new(),
    };
    save_v4_workspace_pair(ws, &project, &ProjectHistoryV4::new()).expect("save ws");
    ("tk_v1".to_string(), v1_rel.to_string())
}

#[test]
fn v16_version_scoped_remarks_cli_lifecycle_and_restore() {
    let ws = temp_ws("lifecycle");
    let (v1_take_id, v1_rel) = seed_two_shot_ws(&ws);
    let opts = DispatchOptions {
        json: true,
        dry_run: false,
        root: Some(ws.clone()),
    };

    // 1. Seed a legacy remark (no take_id / no video_path) on sh_01
    let mut legacy_store = RemarksStore::new();
    legacy_store.remarks.push(RemarkEntry {
        id: "rem_0001".to_string(),
        seq: 1,
        created_at: "2026-12-28T00:00:00Z".to_string(),
        text: "Legacy remark without version".to_string(),
        context: RemarkContext {
            tab: "watch".to_string(),
            shot_id: Some("sh_01".to_string()),
            local_frame: Some(12),
            ..Default::default()
        },
        status: RemarkStatus::Open,
        about: None,
        parent_remark_id: None,
        reply: None,
        replied_at: None,
        lico_session: None,
        lico_status: None,
        lico_error: None,
        lico_request_id: None,
        lico_retry_seq: None,
        lico_delivery_uncertain: None,
        fixed_watch_again: None,
    });
    legacy_store.next_seq = 2;
    legacy_store
        .save_atomic(ws.join(REMARKS_V1_FILENAME))
        .expect("save legacy");

    // 2. Add current video, voice, and music remarks on sh_01 (v1)
    let r_vid = add_remark_with_about(
        &ws,
        "Fix robe fold on v1",
        RemarkContext {
            tab: "watch".to_string(),
            shot_id: Some("sh_01".to_string()),
            local_frame: Some(20),
            global_frame: Some(20),
            ..Default::default()
        },
        Some(RemarkAbout::Video),
        None,
    )
    .expect("add video remark");
    assert_eq!(r_vid.context.take_id.as_deref(), Some(v1_take_id.as_str()));
    assert_eq!(r_vid.context.video_path.as_deref(), Some(v1_rel.as_str()));

    let r_voice = add_remark_with_about(
        &ws,
        "Voice line sounds slightly rushed",
        RemarkContext {
            tab: "watch".to_string(),
            shot_id: Some("sh_01".to_string()),
            local_frame: Some(10),
            global_frame: Some(10),
            ..Default::default()
        },
        Some(RemarkAbout::Voice),
        None,
    )
    .expect("add voice remark");
    assert!(r_voice.context.audio_paths.as_ref().is_some_and(|v| !v.is_empty()));

    let r_music = add_remark_with_about(
        &ws,
        "BGM slightly loud here",
        RemarkContext {
            tab: "watch".to_string(),
            shot_id: Some("sh_01".to_string()),
            local_frame: Some(5),
            global_frame: Some(5),
            ..Default::default()
        },
        Some(RemarkAbout::Music),
        None,
    )
    .expect("add music remark");
    assert!(r_music.context.audio_paths.as_ref().is_some_and(|v| !v.is_empty()));

    // Before import-take: 3 current (video, voice, music) + 1 unknown legacy
    let list_before = dispatch("remarks", &json!({}), &opts);
    assert!(list_before.ok);
    assert_eq!(list_before.data["current_count"], 3);
    assert_eq!(list_before.data["prior_count"], 1);
    assert_eq!(list_before.data["unknown_version_count"], 1);
    assert_eq!(list_before.data["count"], 3);

    // 3. Import replacement take v2 for sh_01
    let v2_src = ws.join("incoming_sh_01_v2.mp4");
    synthesize_shot_mp4(
        &v2_src,
        &SynthVisualSpec::new(160, 90, 24, 48, 22, SynthTierStyle::Standard, "sh_01_v2"),
    )
    .expect("synth v2");
    let imported = import_take_for_shot(&ws, "sh_01", &v2_src, false).expect("import v2");
    assert_eq!(imported.remarks_marked_fixed, 0, "V16 #5: no auto fixed_watch_again");

    // Verify r_vid is now PriorVersion without fixed_watch_again, while r_voice & r_music stay Current!
    let list_after = dispatch("remarks", &json!({}), &opts);
    assert!(list_after.ok);
    assert_eq!(list_after.data["current_count"], 2, "only voice + music survive video take swap");
    assert_eq!(list_after.data["prior_count"], 2, "legacy unknown + v1 video remark");
    assert_eq!(list_after.data["count"], 2);

    let list_prior = dispatch("remarks", &json!({ "prior": true }), &opts);
    assert!(list_prior.ok);
    assert_eq!(list_prior.data["count"], 2);
    let prior_ids: Vec<&str> = list_prior.data["remarks"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|v| v["id"].as_str())
        .collect();
    assert!(prior_ids.contains(&"rem_0001"));
    assert!(prior_ids.contains(&r_vid.id.as_str()));

    let store_check = load_remarks(&ws).expect("load remarks");
    let old_vid = store_check.remarks.iter().find(|r| r.id == r_vid.id).unwrap();
    assert_eq!(old_vid.fixed_watch_again, None);

    // 4. Carry forward r_vid onto v2 ("Still Here")
    let carried = dispatch("remarks", &json!({ "carry_forward": r_vid.id }), &opts);
    assert!(carried.ok, "carry_forward failed: {}", carried.human_text);
    let new_id = carried.data["remark"]["id"].as_str().expect("new id").to_string();
    assert_eq!(carried.data["remark"]["text"], "Fix robe fold on v1");
    assert_eq!(carried.data["remark"]["parent_remark_id"], r_vid.id);
    assert_eq!(carried.data["remark"]["context"]["take_id"], imported.take_id);

    let list_carried = dispatch("remarks", &json!({}), &opts);
    assert_eq!(list_carried.data["current_count"], 3);
    assert_eq!(list_carried.data["prior_count"], 2);

    // 5. Resolve old video remark ("Resolved")
    let resolved = dispatch("remarks", &json!({ "resolve": r_vid.id }), &opts);
    assert!(resolved.ok);
    assert_eq!(resolved.data["remark"]["status"], "done");
    assert!(resolved.data["remark"]["fixed_watch_again"].is_null());

    // 6. Reclassify legacy remark via `--reply --about voice`
    let rep = dispatch(
        "remarks",
        &json!({
            "reply": "rem_0001",
            "text": "Actually a voice timing note",
            "status": "open",
            "about": "voice",
        }),
        &opts,
    );
    assert!(rep.ok);
    assert_eq!(rep.data["remark"]["about"], "voice");

    // 7. Restore sh_01 selected_take_id back to tk_v1 -> r_vid returns to Current, carried goes Prior!
    let (mut proj, hist) = load_v4_workspace(&ws).expect("reload");
    proj.shot_mut("sh_01").unwrap().selected_take_id = Some(v1_take_id.clone());
    save_v4_workspace_pair(&ws, &proj, &hist).expect("save restored");

    let store_final = load_remarks(&ws).expect("reload remarks");
    let orig = store_final.remarks.iter().find(|r| r.id == r_vid.id).unwrap();
    let child = store_final.remarks.iter().find(|r| r.id == new_id).unwrap();
    assert_eq!(remark_version_state(&proj, orig), RemarkVersionState::Current);
    assert_eq!(remark_version_state(&proj, child), RemarkVersionState::PriorVersion);
    let counts = count_remark_board_statuses_for_project(&proj, &store_final.remarks);
    assert_eq!(counts.all, 4, "orig video + voice + music + reclassified voice (no audio_paths) are current");
    assert_eq!(counts.prior, 1, "carried v2 remark is prior when v1 is restored");
}
