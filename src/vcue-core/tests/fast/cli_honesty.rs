use serde_json::json;
use std::fs;
use std::path::PathBuf;
use vcue_audio::{write_wav_file, WavAudio, WavFormat};
use vcue_check::CheckVerdict;
use vcue_core::{dispatch, DispatchOptions};
use vcue_model::{
    save_json_atomic, AudioCue, CanonicalAngle, ColorSpace, LatentGrid, MicroSegment,
    SegmentStatus, Timeline, SCHEMA_TIMELINE,
};

fn fresh_workspace(name: &str) -> PathBuf {
    let base = std::env::var_os("TMPDIR")
        .map(PathBuf::from)
        .unwrap_or_else(std::env::temp_dir);
    let dir = base.join("vcue_cli_honesty").join(name);
    if dir.exists() {
        let _ = fs::remove_dir_all(&dir);
    }
    fs::create_dir_all(&dir).expect("create test workspace dir under TMPDIR");
    dir
}

fn opts_for(root: PathBuf) -> DispatchOptions {
    DispatchOptions {
        json: true,
        dry_run: false,
        root: Some(root),
    }
}

fn make_segment(
    id: &str,
    order: u32,
    start_frame: u32,
    duration_frames: u32,
    render_frames: u32,
) -> MicroSegment {
    MicroSegment {
        id: id.into(),
        scene_id: "sc_01".into(),
        shot_id: format!("sh_{order:02}"),
        order,
        start_frame,
        duration_frames,
        render_frames,
        head_trim_frames: 9,
        grid: LatentGrid::H3,
        audio_cue_ids: vec![],
        character_ids: vec![],
        active_views: vec![CanonicalAngle::Front0],
        color_space: ColorSpace::Bt709,
        png_ledger_dir: Some(format!("ledger/{id}")),
        png_ledger: vec![],
        must_review: false,
        status: SegmentStatus::Planned,
        repairs: vec![],
    }
}

fn write_two_segment_timeline(root: &PathBuf, seg2_start: u32) {
    // seg_01: [0..90), render 107 (17*6+5 >= 99)
    // seg_02: [seg2_start..seg2_start+107), render 124 (17*7+5 >= 116)
    let tl = Timeline {
        schema: SCHEMA_TIMELINE.into(),
        id: "tl_multi".into(),
        fps: 24,
        width: 1344,
        height: 768,
        color_space: ColorSpace::Bt709,
        audio_cues: vec![],
        segments: vec![
            make_segment("seg_01", 0, 0, 90, 107),
            make_segment("seg_02", 1, seg2_start, 107, 124),
        ],
        bgm_cue_id: None,
    };
    save_json_atomic(root.join("vcue_timeline.json"), &tl).expect("write vcue_timeline.json");
}

fn write_test_wav(path: &PathBuf) {
    let sr = 16_000u32;
    let total = sr as usize * 2;
    let samples: Vec<f32> = (0..total)
        .map(|i| {
            let t = i as f32 / sr as f32;
            if (0.3..1.1).contains(&t) {
                0.25 * (2.0 * std::f32::consts::PI * 240.0 * t).sin()
            } else {
                0.002 * (2.0 * std::f32::consts::PI * 60.0 * t).sin()
            }
        })
        .collect();
    let wav = WavAudio {
        sample_rate: sr,
        channels: 1,
        samples,
    };
    write_wav_file(path, &wav, WavFormat::Pcm16).expect("write real test WAV");
}

#[test]
fn missing_project_files_fail_honestly_without_demo() {
    let dir = fresh_workspace("missing_files");
    let opts = opts_for(dir);

    for cmd in ["check", "timeline", "splice", "assets", "job", "audio"] {
        let out = dispatch(cmd, &json!({}), &opts);
        assert!(
            !out.ok && out.exit_code != 0,
            "command '{cmd}' must fail on empty workspace, got ok={} code={} text={}",
            out.ok,
            out.exit_code,
            out.human_text
        );
    }

    // Explicit --demo / --self-test opt-in still works when requested.
    let tl_demo = dispatch("timeline", &json!({"demo": true}), &opts);
    assert!(tl_demo.ok && tl_demo.exit_code == 0);
    let sp_demo = dispatch("splice", &json!({"demo": true}), &opts);
    assert!(sp_demo.ok && sp_demo.exit_code == 0);
    let jb_demo = dispatch("job", &json!({"demo": true}), &opts);
    assert!(jb_demo.ok && jb_demo.exit_code == 0);
}

#[test]
fn corrupt_project_json_fails_check_and_loaders() {
    let dir = fresh_workspace("corrupt_timeline");
    fs::write(dir.join("vcue_timeline.json"), "{ not valid json").expect("write corrupt timeline");
    let opts = opts_for(dir);

    let chk = dispatch("check", &json!({}), &opts);
    assert!(!chk.ok);
    assert_ne!(chk.exit_code, 0);

    let tl = dispatch("timeline", &json!({}), &opts);
    assert!(!tl.ok);
    assert_ne!(tl.exit_code, 0);

    let sp = dispatch("splice", &json!({}), &opts);
    assert!(!sp.ok);
    assert_ne!(sp.exit_code, 0);

    // Valid timeline + corrupt vcue_assets.json must fail `check` and `assets`.
    let dir2 = fresh_workspace("corrupt_assets_and_cluster");
    write_two_segment_timeline(&dir2, 90);
    fs::write(dir2.join("vcue_assets.json"), "{ broken assets").expect("write corrupt assets");
    let opts2 = opts_for(dir2.clone());
    let chk2 = dispatch("check", &json!({}), &opts2);
    assert!(!chk2.ok && chk2.exit_code != 0);
    let ast2 = dispatch("assets", &json!({}), &opts2);
    assert!(!ast2.ok && ast2.exit_code != 0);

    // Remove corrupt assets, add corrupt vcue_cluster.json -> `check` must fail.
    fs::remove_file(dir2.join("vcue_assets.json")).expect("remove corrupt assets");
    fs::write(dir2.join("vcue_cluster.json"), "{ broken cluster").expect("write corrupt cluster");
    let chk3 = dispatch("check", &json!({}), &opts2);
    assert!(!chk3.ok && chk3.exit_code != 0);

    // Cluster JSON with bad schema passes serde but fails ClusterDispatcher::new -> `check` fails.
    fs::write(
        dir2.join("vcue_cluster.json"),
        serde_json::to_string_pretty(&json!({
            "schema": "vcue.cluster/invalid",
            "default_node": "reserved-llm",
            "nodes": [{
                "id": "reserved-llm",
                "host": "reserved-llm.local",
                "via": "ssh_tunnel",
                "allow": true,
                "gpus": [{"index": 7, "name": "RTX 3090", "vram_gb": 24, "role": "reserved_llm", "allow": false, "port": null}]
            }],
            "never_gpus": ["reserved-llm:gpu7"]
        }))
        .unwrap(),
    )
    .expect("write invalid-schema cluster");
    let chk4 = dispatch("check", &json!({}), &opts2);
    assert!(!chk4.ok && chk4.exit_code != 0);
}

#[test]
fn ripple_gap_fails_check_with_fail_verdict() {
    let dir = fresh_workspace("ripple_gap");
    // seg_01 ends at 90, but seg_02 starts at 105 -> 15-frame ripple gap!
    write_two_segment_timeline(&dir, 105);
    let opts = opts_for(dir);

    let chk = dispatch("check", &json!({}), &opts);
    assert!(!chk.ok, "check must fail on ripple gap");
    assert_ne!(chk.exit_code, 0);

    let verdict: CheckVerdict =
        serde_json::from_value(chk.data["ripple_verdict"].clone()).expect("valid CheckVerdict");
    assert_eq!(verdict, CheckVerdict::Fail);
    let issues = chk.data["ripple_issues"]
        .as_array()
        .expect("ripple_issues array");
    assert!(!issues.is_empty());
    assert!(chk.human_text.contains("FAIL"));
    assert!(chk.human_text.contains("seg_02"));
}

#[test]
fn audio_rejects_missing_wav_and_reports_honest_silence_floor_metrics() {
    let dir = fresh_workspace("audio_honesty");
    let opts = opts_for(dir.clone());

    // 1. Non-existent WAV fails loudly.
    let bad = dispatch("audio", &json!({"wav": "/nonexistent/file.wav"}), &opts);
    assert!(!bad.ok);
    assert_ne!(bad.exit_code, 0);

    // 2. Real WAV file succeeds with honest audio_silence_floor wording (no visual mouth claim).
    let wav_path = dir.join("real_voice.wav");
    write_test_wav(&wav_path);
    let good = dispatch(
        "audio",
        &json!({"wav": wav_path.display().to_string()}),
        &opts,
    );
    assert!(good.ok, "audio --wav failed: {}", good.human_text);
    assert_eq!(good.exit_code, 0);
    assert_eq!(good.data["metric"], "audio_silence_floor");
    assert!(good.data["audio_silence_floor"]["silence_peak_abs"].is_number());
    assert!(good.human_text.contains("audio_silence_floor"));
    assert!(!good.human_text.to_ascii_lowercase().contains("lip chatter"));

    // 3. Explicit --self-test labels synthetic probe clearly.
    let self_test = dispatch("audio", &json!({"self_test": true}), &opts);
    assert!(self_test.ok && self_test.exit_code == 0);
    assert_eq!(
        self_test.data["label"],
        "audio_silence_floor (synthetic self-test; WAV amplitude only, not visual mouth ROI)"
    );
    assert!(self_test
        .human_text
        .contains("audio_silence_floor (synthetic self-test; WAV amplitude only, not visual mouth ROI)"));

    // 4. Timeline without WAV cues fails.
    write_two_segment_timeline(&dir, 90);
    let no_cues = dispatch("audio", &json!({}), &opts);
    assert!(!no_cues.ok && no_cues.exit_code != 0);

    // 5. Timeline referencing a missing WAV fails; referencing the real WAV succeeds.
    let mut tl = Timeline {
        schema: SCHEMA_TIMELINE.into(),
        id: "tl_audio".into(),
        fps: 24,
        width: 1344,
        height: 768,
        color_space: ColorSpace::Bt709,
        audio_cues: vec![AudioCue {
            id: "cue_missing".into(),
            speaker: "narrator".into(),
            text: "missing".into(),
            tts_text: None,
            wav_path: Some("does_not_exist.wav".into()),
            start_ms: 0,
            end_ms: 1500,
            speech_spans_ms: vec![[300, 1100]],
            silence_clamped: true,
            fade_ms: 120,
        }],
        segments: vec![make_segment("seg_01", 0, 0, 90, 107)],
        bgm_cue_id: None,
    };
    save_json_atomic(dir.join("vcue_timeline.json"), &tl).expect("write missing-wav timeline");
    let miss_cue = dispatch("audio", &json!({}), &opts);
    assert!(!miss_cue.ok && miss_cue.exit_code != 0);

    tl.audio_cues[0].wav_path = Some("real_voice.wav".into());
    save_json_atomic(dir.join("vcue_timeline.json"), &tl).expect("write real-wav timeline");
    let ok_cue = dispatch("audio", &json!({}), &opts);
    assert!(ok_cue.ok, "audio from real timeline cue failed: {}", ok_cue.human_text);
    assert_eq!(ok_cue.data["cues_verified"], 1);
    assert!(ok_cue.human_text.contains("audio_silence_floor"));
}

#[test]
fn splice_rejects_missing_segment_and_empty_timeline() {
    let dir = fresh_workspace("splice_missing_seg");
    write_two_segment_timeline(&dir, 90);
    let opts = opts_for(dir.clone());

    let missing = dispatch("splice", &json!({"segment": "missing_seg"}), &opts);
    assert!(!missing.ok, "splice must not silently fall back to first segment");
    assert_ne!(missing.exit_code, 0);
    assert!(missing.human_text.contains("missing_seg"));

    // Empty timeline must fail cleanly.
    let empty_tl = Timeline {
        schema: SCHEMA_TIMELINE.into(),
        id: "tl_empty".into(),
        fps: 24,
        width: 1344,
        height: 768,
        color_space: ColorSpace::Bt709,
        audio_cues: vec![],
        segments: vec![],
        bgm_cue_id: None,
    };
    save_json_atomic(dir.join("vcue_timeline.json"), &empty_tl).expect("write empty timeline");
    let empty_res = dispatch("splice", &json!({}), &opts);
    assert!(!empty_res.ok && empty_res.exit_code != 0);
}

#[test]
fn splice_unifies_timeline_absolute_and_segment_local_coordinates_on_segment_2() {
    let dir = fresh_workspace("splice_coords");
    // seg_01: start 0, dur 90; seg_02: start 90, dur 107 -> timeline bounds [90..197]
    write_two_segment_timeline(&dir, 90);
    let opts = opts_for(dir);

    // 1. Default range on seg_02 succeeds without out-of-bounds crash.
    let def = dispatch("splice", &json!({"segment": "seg_02"}), &opts);
    assert!(def.ok, "default splice on seg_02 failed: {}", def.human_text);
    assert_eq!(def.exit_code, 0);
    let def_local = def.data["segment_local_span"].as_array().unwrap();
    let def_abs = def.data["timeline_absolute_span"].as_array().unwrap();
    let ls = def_local[0].as_u64().unwrap();
    let le = def_local[1].as_u64().unwrap();
    assert!(ls < le && le <= 107);
    assert_eq!(def_abs[0].as_u64().unwrap(), 90 + ls);
    assert_eq!(def_abs[1].as_u64().unwrap(), 90 + le);

    // 2. Timeline-absolute [110..130] converts cleanly to segment-local [20..40].
    let abs_ok = dispatch(
        "splice",
        &json!({"segment": "seg_02", "defect_start": 110, "defect_end": 130}),
        &opts,
    );
    assert!(abs_ok.ok, "timeline-absolute splice failed: {}", abs_ok.human_text);
    assert_eq!(abs_ok.data["segment_local_span"], json!([20, 40]));
    assert_eq!(abs_ok.data["timeline_absolute_span"], json!([110, 130]));
    assert!(abs_ok.human_text.contains("[20..40]"));
    assert!(abs_ok.human_text.contains("[110..130]"));

    // 3. Timeline-absolute [10..30] is outside seg_02 [90..197] -> explicit error!
    let abs_oob = dispatch(
        "splice",
        &json!({"segment": "seg_02", "defect_start": 10, "defect_end": 30}),
        &opts,
    );
    assert!(!abs_oob.ok, "out-of-bounds timeline-absolute range must error");
    assert_ne!(abs_oob.exit_code, 0);

    // 4. Direct segment-local [20..40] succeeds and maps to timeline-absolute [110..130].
    let loc_ok = dispatch(
        "splice",
        &json!({"segment": "seg_02", "local_start": 20, "local_end": 40}),
        &opts,
    );
    assert!(loc_ok.ok, "segment-local splice failed: {}", loc_ok.human_text);
    assert_eq!(loc_ok.data["segment_local_span"], json!([20, 40]));
    assert_eq!(loc_ok.data["timeline_absolute_span"], json!([110, 130]));

    // 5. Mixing timeline-absolute and segment-local args returns explicit error.
    let mixed = dispatch(
        "splice",
        &json!({"segment": "seg_02", "defect_start": 110, "local_end": 40}),
        &opts,
    );
    assert!(!mixed.ok && mixed.exit_code != 0);
}
