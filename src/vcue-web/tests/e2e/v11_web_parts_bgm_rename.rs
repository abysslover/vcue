//! V11 Wave 2 Web Studio E2E tests:
//! 1. `GET /api/v0/watch` returns `parts: ["1부", "2부"]`, `waveform.part_borders`, per-shot
//!    & per-script `part_label`, and cleaned `direction` without `[silent_person_20step]`.
//! 2. `POST /api/audio/bgm-candidates/rename` updates the candidate `label`, returns updated
//!    state, and persists atomically on disk (`vcue_project.json`).
//! 3. `POST /api/export` with `{ "mode": "draft", "part": "1부" }` exports ONLY Part 1's exact
//!    frame count (`48f`), and `{ "mode": "draft", "part": "2부" }` exports ONLY Part 2 (`36f`).

#[allow(dead_code)]
use crate::common::{get_json, post_json, scratch_dir, serial_guard, write_test_wav};
use serde_json::json;
use std::fs;
use std::path::Path;
use vcue_core::{load_v4_workspace_recovering_history, save_v4_workspace_pair};
use vcue_model::{
    BgmCandidate, Chapter, FileRef, Line, ProjectHistoryV4, ProjectV4, QualityTier, ScriptEntry,
    Shot, ShotLineRef, Take, TakeOrigin, SCHEMA_PROJECT_V4,
};
use vcue_splice::{synthesize_shot_mp4, SynthTierStyle, SynthVisualSpec};
use vcue_web::{start_web_server, WebServerConfig};

fn setup_v11_web_workspace(ws: &Path) {
    fs::create_dir_all(ws.join("media/takes")).unwrap();
    fs::create_dir_all(ws.join("media/audio")).unwrap();

    // Part 1: sh_p1_a (24f) + sh_p1_b (24f) = 48 frames total
    // Part 2: sh_p2_a (36f) = 36 frames total
    let specs = [
        ("sh_p1_a", 24u32, 11u64),
        ("sh_p1_b", 24u32, 22u64),
        ("sh_p2_a", 36u32, 33u64),
    ];
    let mut takes = Vec::new();
    for (sid, frames, seed) in specs {
        let rel = format!("media/takes/{sid}.mp4");
        let abs = ws.join(&rel);
        synthesize_shot_mp4(
            &abs,
            &SynthVisualSpec::new(320, 180, 24, frames, seed, SynthTierStyle::Draft, sid),
        )
        .expect("synth shot mp4");
        let fref = FileRef::from_file(&abs, &rel).unwrap();
        takes.push(Take {
            id: format!("tk_{sid}"),
            shot_id: sid.to_string(),
            origin: TakeOrigin::Imported,
            video: fref,
            in_frame: 0,
            frame_count: frames,
            parent_take_id: None,
            repair_id: None,
            recipe: None,
            quality_tier: Some(QualityTier::Draft),
            first_frame_sha256: None,
        });
    }

    let bgm_rel = "media/audio/bgm_01.wav";
    let bgm_abs = ws.join(bgm_rel);
    write_test_wav(&bgm_abs, 220.0);
    let bgm_ref = FileRef::from_file(&bgm_abs, bgm_rel).unwrap();

    let voice_rel = "media/audio/line_01.wav";
    let voice_abs = ws.join(voice_rel);
    write_test_wav(&voice_abs, 440.0);
    let voice_ref = FileRef::from_file(&voice_abs, voice_rel).unwrap();

    let proj = ProjectV4 {
        schema: SCHEMA_PROJECT_V4.to_string(),
        chapter: Chapter {
            schema: SCHEMA_PROJECT_V4.to_string(),
            id: "ch_v11_web".to_string(),
            title: "V11 Web Parts & BGM Rename".to_string(),
            fps: 24,
            width: 320,
            height: 180,
            shot_ids: vec![
                "sh_p1_a".to_string(),
                "sh_p1_b".to_string(),
                "sh_p2_a".to_string(),
            ],
            bgm_regions: Vec::new(),
            bgm_candidates: vec![BgmCandidate {
                id: "bgm_cand_0001".to_string(),
                label: "Original Draft BGM".to_string(),
                audio: bgm_ref,
                seed: 7,
                prompt: "Warm strings".to_string(),
                structure: "intro-outro".to_string(),
                duration_sec: 4,
                recipe: None,
            }],
            selected_bgm_candidate_id: Some("bgm_cand_0001".to_string()),
            script: vec![
                ScriptEntry {
                    id: "sc_1".to_string(),
                    verse: Some("1".to_string()),
                    speaker: "Narrator".to_string(),
                    say: "voice".to_string(),
                    shot_id: Some("sh_p1_a".to_string()),
                    text: "1부 시작 대사입니다.".to_string(),
                    part_label: None,
                    act_label: Some("1부 1막: 복과 명령".to_string()),
                    adapted: false,
                },
                ScriptEntry {
                    id: "sc_2".to_string(),
                    verse: Some("20".to_string()),
                    speaker: "Narrator".to_string(),
                    say: "voice".to_string(),
                    shot_id: Some("sh_p2_a".to_string()),
                    text: "2부 포도원 대사입니다.".to_string(),
                    part_label: Some("2부".to_string()),
                    act_label: Some("2부 3막: 포도원".to_string()),
                    adapted: false,
                },
            ],
            bgm_mix: None,
            bgm_dips: Vec::new(),
        },
        sheets: Vec::new(),
        lines: vec![Line {
            id: "ln_01".to_string(),
            speaker: "Narrator".to_string(),
            text: "1부 시작 대사입니다.".to_string(),
            tts_text: None,
            voice_id: "narrator".to_string(),
            audio: Some(voice_ref),
            audio_text_sha256: None,
            subtitle_only: false,
        }],
        shots: vec![
            Shot {
                id: "sh_p1_a".to_string(),
                title: "Part 1 Shot A".to_string(),
                direction: "[silent_person_20step] | 평온한 들판의 노아 | must_review: hand"
                    .to_string(),
                duration_frames: 24,
                lines: vec![ShotLineRef {
                    line_id: "ln_01".to_string(),
                    offset_frames: 0,
                }],
                sheet_ids: Vec::new(),
                selected_take_id: Some("tk_sh_p1_a".to_string()),
                approved_take_id: None,
                quality_tier: QualityTier::Draft,
                blocking: None,
                first_frames: Vec::new(),
                selected_first_frame_id: None,
                approved_first_frame_id: None,
                no_first_frame: false,
                part_label: Some("1부".to_string()),
                act_label: Some("1부 1막: 복과 명령".to_string()),
            },
            Shot {
                id: "sh_p1_b".to_string(),
                title: "Part 1 Shot B".to_string(),
                direction: "[lipsync_12step] | 하늘의 무지개".to_string(),
                duration_frames: 24,
                lines: Vec::new(),
                sheet_ids: Vec::new(),
                selected_take_id: Some("tk_sh_p1_b".to_string()),
                approved_take_id: None,
                quality_tier: QualityTier::Draft,
                blocking: None,
                first_frames: Vec::new(),
                selected_first_frame_id: None,
                approved_first_frame_id: None,
                no_first_frame: false,
                part_label: Some("1부".to_string()),
                act_label: Some("1부 2막: 언약".to_string()),
            },
            Shot {
                id: "sh_p2_a".to_string(),
                title: "Part 2 Shot A".to_string(),
                direction: "포도원을 가꾸는 장면".to_string(),
                duration_frames: 36,
                lines: Vec::new(),
                sheet_ids: Vec::new(),
                selected_take_id: Some("tk_sh_p2_a".to_string()),
                approved_take_id: None,
                quality_tier: QualityTier::Draft,
                blocking: None,
                first_frames: Vec::new(),
                selected_first_frame_id: None,
                approved_first_frame_id: None,
                no_first_frame: false,
                part_label: Some("2부".to_string()),
                act_label: Some("2부 3막: 포도원".to_string()),
            },
        ],
        takes,
        repairs: Vec::new(),
        sets: Vec::new(),
        objects: Vec::new(),
    };

    save_v4_workspace_pair(ws, &proj, &ProjectHistoryV4::new()).expect("save v11 web ws");
}

#[test]
fn v11_web_watch_parts_clean_direction_bgm_rename_and_part_export() {
    let _guard = serial_guard();
    let ws = scratch_dir("v11_web_parts_bgm");
    setup_v11_web_workspace(&ws);

    let mut srv = start_web_server(WebServerConfig {
        workspace_dir: ws.clone(),
        port: 0,
        auto_port_fallback: true,
        lang_override: Some("ko".to_string()),
        demo: false,
    })
    .expect("start v11 web server");
    let port = srv.port();

    // 1. GET /api/v0/watch returns parts, part_borders, part_label, and cleaned direction
    let (st, watch) = get_json(port, "/api/v0/watch");
    assert_eq!(st, 200, "GET /api/v0/watch failed: {watch}");
    assert_eq!(watch["parts"], json!(["1부", "2부"]));

    let part_borders = watch["waveform"]["part_borders"]
        .as_array()
        .expect("part_borders array");
    assert_eq!(part_borders.len(), 2);
    assert_eq!(part_borders[0][1], "1부");
    assert_eq!(part_borders[1][1], "2부");

    let shots = watch["shots_watch"].as_array().expect("shots_watch array");
    assert_eq!(shots.len(), 3);
    assert_eq!(shots[0]["part_label"], "1부");
    assert_eq!(shots[0]["direction"], "평온한 들판의 노아");
    assert!(!shots[0]["direction"]
        .as_str()
        .unwrap()
        .contains("silent_person_20step"));
    assert_eq!(shots[1]["direction"], "하늘의 무지개");
    assert_eq!(shots[2]["part_label"], "2부");

    let script = watch["script"].as_array().expect("script array");
    assert_eq!(script[0]["part_label"], "1부");
    assert_eq!(script[1]["part_label"], "2부");

    // GET /api/state exposes chapter_part_labels for Export tab Part selector
    let (st, state_json) = get_json(port, "/api/state");
    assert_eq!(st, 200);
    assert_eq!(state_json["chapter_part_labels"], json!(["1부", "2부"]));

    // 2. POST /api/audio/bgm-candidates/rename updates label and persists on disk
    let (st, ren) = post_json(
        port,
        "/api/audio/bgm-candidates/rename",
        &json!({
            "candidate_id": "bgm_cand_0001",
            "label": "A곡 평화의 서곡"
        }),
    );
    assert_eq!(st, 200, "rename failed: {ren}");
    assert_eq!(ren["ok"], true);
    assert_eq!(ren["label"], "A곡 평화의 서곡");
    assert_eq!(
        ren["state"]["project"]["chapter"]["bgm_candidates"][0]["label"],
        "A곡 평화의 서곡"
    );

    // Reload from disk to confirm atomic persistence
    let (reloaded, _, _) =
        load_v4_workspace_recovering_history(&ws).expect("reload after bgm rename");
    assert_eq!(
        reloaded.chapter.bgm_candidates[0].label,
        "A곡 평화의 서곡"
    );

    // Bad rename requests return HTTP 400
    let (st_bad, _) = post_json(
        port,
        "/api/audio/bgm-candidates/rename",
        &json!({ "candidate_id": "bgm_cand_0001", "label": "   " }),
    );
    assert_eq!(st_bad, 400);

    // 3. POST /api/export with { "mode": "draft", "part": "1부" } exports ONLY Part 1 (48f)
    let (st, exp1) = post_json(
        port,
        "/api/export",
        &json!({ "mode": "draft", "part": "1부" }),
    );
    assert_eq!(st, 200, "Part 1 draft export failed: {exp1}");
    assert_eq!(exp1["ok"], true);
    assert_eq!(exp1["report"]["total_frames"], 48);
    assert_eq!(exp1["report"]["probed_frames"], 48);
    assert_eq!(exp1["report"]["verified_ok"], true);

    // Part 2 draft export exports ONLY Part 2 (36f)
    let (st, exp2) = post_json(
        port,
        "/api/export",
        &json!({ "mode": "draft", "part": "2부" }),
    );
    assert_eq!(st, 200, "Part 2 draft export failed: {exp2}");
    assert_eq!(exp2["ok"], true);
    assert_eq!(exp2["report"]["total_frames"], 36);
    assert_eq!(exp2["report"]["probed_frames"], 36);
    assert_eq!(exp2["report"]["verified_ok"], true);

    srv.shutdown();
    let _ = fs::remove_dir_all(&ws);
}
