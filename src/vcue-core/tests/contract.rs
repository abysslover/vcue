use serde_json::json;
use std::fs;
use std::path::PathBuf;
use vcue_audio::{write_wav_file, WavAudio, WavFormat};
use vcue_core::{all_commands, dispatch, DispatchOptions};
use vcue_model::{
    save_json_atomic, AssetBible, AudioCue, CanonicalAngle, ColorSpace, ComputeClusterConfig,
    GenesisDraftMeta, LatentGrid, MicroSegment, SegmentStatus, Timeline, SCHEMA_ASSETS,
    SCHEMA_CLUSTER, SCHEMA_TIMELINE,
};

fn scratch_dir(name: &str) -> PathBuf {
    let base = std::env::var_os("TMPDIR")
        .map(PathBuf::from)
        .unwrap_or_else(std::env::temp_dir);
    let dir = base.join("vcue_core_contract").join(name);
    if dir.exists() {
        let _ = fs::remove_dir_all(&dir);
    }
    fs::create_dir_all(&dir).expect("create contract scratch dir");
    dir
}

fn seed_valid_workspace(name: &str) -> PathBuf {
    let dir = scratch_dir(name);

    let sr = 16_000u32;
    let samples: Vec<f32> = (0..(sr as usize))
        .map(|i| {
            let t = i as f32 / sr as f32;
            if (0.2..0.7).contains(&t) {
                0.25 * (2.0 * std::f32::consts::PI * 220.0 * t).sin()
            } else {
                0.0
            }
        })
        .collect();
    let wav = WavAudio {
        sample_rate: sr,
        channels: 1,
        samples,
    };
    write_wav_file(dir.join("cue_01.wav"), &wav, WavFormat::Pcm16).expect("write cue_01.wav");

    let assets = AssetBible {
        schema: SCHEMA_ASSETS.into(),
        id: "ab_contract".into(),
        meta: GenesisDraftMeta {
            book: "GEN".into(),
            chapter: 9,
            title_ko: "contract".into(),
            era_ko: "신석기 후기 한국".into(),
            canon_ko: "KRV-1961".into(),
            canon_en: "WEB-Yahweh".into(),
            v3_source: None,
        },
        characters: vec![],
        props: vec![],
        places: vec![],
        voices: vec![],
        bgm_cues: vec![],
    };
    save_json_atomic(dir.join("vcue_assets.json"), &assets).expect("write vcue_assets.json");

    let tl = Timeline {
        schema: SCHEMA_TIMELINE.into(),
        id: "tl_contract".into(),
        fps: 24,
        width: 1344,
        height: 768,
        color_space: ColorSpace::Bt709,
        audio_cues: vec![AudioCue {
            id: "cue_01".into(),
            speaker: "narrator".into(),
            text: "test".into(),
            tts_text: None,
            wav_path: Some("cue_01.wav".into()),
            start_ms: 0,
            end_ms: 1000,
            speech_spans_ms: vec![[200, 700]],
            silence_clamped: true,
            fade_ms: 120,
        }],
        segments: vec![MicroSegment {
            id: "seg_01".into(),
            scene_id: "sc_01".into(),
            shot_id: "sh_01".into(),
            order: 0,
            start_frame: 0,
            duration_frames: 90,
            render_frames: 107,
            head_trim_frames: 9,
            grid: LatentGrid::H3,
            audio_cue_ids: vec!["cue_01".into()],
            character_ids: vec![],
            active_views: vec![CanonicalAngle::Front0],
            color_space: ColorSpace::Bt709,
            png_ledger_dir: Some("ledger/seg_01".into()),
            png_ledger: vec![],
            must_review: false,
            status: SegmentStatus::Planned,
            repairs: vec![],
        }],
        bgm_cue_id: None,
    };
    save_json_atomic(dir.join("vcue_timeline.json"), &tl).expect("write vcue_timeline.json");

    let cluster: ComputeClusterConfig = serde_json::from_value(json!({
        "schema": SCHEMA_CLUSTER,
        "default_node": "local_a6000",
        "nodes": [
            {
                "id": "local_a6000",
                "host": "127.0.0.1",
                "via": "direct",
                "allow": false,
                "gpus": [
                    {"index": 0, "name": "RTX A6000", "vram_gb": 48, "role": "general", "allow": false, "port": 18191}
                ]
            },
            {
                "id": "reserved-llm",
                "host": "reserved-llm.local",
                "via": "ssh_tunnel",
                "allow": true,
                "gpus": [
                    {"index": 0, "name": "RTX 3090", "vram_gb": 24, "role": "audio_lipsync", "allow": true, "port": 18200},
                    {"index": 1, "name": "RTX 3090", "vram_gb": 24, "role": "video_segment", "allow": true, "port": 18201},
                    {"index": 7, "name": "RTX 3090", "vram_gb": 24, "role": "reserved_llm", "allow": false, "port": null}
                ]
            }
        ],
        "never_gpus": ["reserved-llm:gpu7"]
    }))
    .expect("valid cluster config");
    save_json_atomic(dir.join("vcue_cluster.json"), &cluster).expect("write vcue_cluster.json");

    dir
}

#[test]
fn all_vcue_commands_registered_and_dispatch_cleanly() {
    let cmds = all_commands();
    assert_eq!(cmds.len(), 36);
    let root = seed_valid_workspace("all_commands");
    let opts = DispatchOptions {
        json: true,
        dry_run: true,
        root: Some(root),
    };
    for spec in &cmds {
        let out = dispatch(&spec.id, &json!({}), &opts);
        if spec.id == "live-gpu-shot" || spec.id == "live-gpu-still" {
            // Security invariant: live GPU commands MUST strictly refuse without --confirm-single-click
            assert!(
                !out.ok,
                "{} must refuse without --confirm-single-click",
                spec.id
            );
            assert_eq!(out.exit_code, 2);
            continue;
        }
        if spec.id == "render-batch-queue"
            || spec.id == "rain-guide"
            || spec.id == "assemble-segments"
            || spec.id == "select-take"
            || spec.id == "add-set-ref"
        {
            // Requires explicit input/output/mode flags
            assert!(!out.ok, "{} must refuse empty args", spec.id);
            assert_eq!(out.exit_code, 2);
            continue;
        }
        if spec.id == "add-shot" {
            // Requires a v4 project workspace (vcue_project.json) even in --dry-run to plan timeline shifts
            assert!(!out.ok, "{} must fail on non-v4 workspace", spec.id);
            assert_eq!(out.exit_code, 1);
            continue;
        }
        assert!(out.ok, "command '{}' failed: {}", spec.id, out.human_text);
        assert_eq!(out.exit_code, 0);
    }
}

#[test]
fn doctor_block_splice_and_job_enforce_core_invariants() {
    let opts = DispatchOptions {
        json: true,
        dry_run: false,
        root: None,
    };

    let doc = dispatch("doctor", &json!({}), &opts);
    assert!(doc.ok);
    assert_eq!(doc.data["rss_under_100_mib"], true);
    assert_eq!(doc.data["blender_mcp_guard_ok"], true);
    assert_eq!(doc.data["reserved_gpu_guard_ok"], true);

    let blk = dispatch("block", &json!({"yaw": 0.0, "cam_x": 2.0, "cam_z": 2.0}), &opts);
    assert!(blk.ok);
    assert_eq!(blk.data["blender_mcp_allowlist_ok"], true);

    let spl = dispatch(
        "splice",
        &json!({"demo": true, "defect_start": 24, "defect_end": 42}),
        &opts,
    );
    assert!(spl.ok, "splice --demo failed: {}", spl.human_text);
    assert!(spl.data["plan"]["bridge_render_frames"].as_u64().unwrap() >= 5);

    let jb = dispatch("job", &json!({"demo": true, "workload": "video"}), &opts);
    assert!(jb.ok, "job --demo failed: {}", jb.human_text);
    assert_eq!(jb.data["reserved_gpu_forbidden"], true);
}
