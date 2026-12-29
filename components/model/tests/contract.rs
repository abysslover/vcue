use std::path::PathBuf;
use vcue_model::*;

fn temp_dir(name: &str) -> PathBuf {
    let base = std::env::var("TMPDIR")
        .map(PathBuf::from)
        .unwrap_or_else(|_| std::env::temp_dir());
    let dir = base.join(format!("vcue_model_{}_{}", name, std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).expect("create temp dir");
    dir
}

#[test]
fn assets_timeline_and_one_take_repair_round_trip() {
    let dir = temp_dir("round_trip");

    let bible = AssetBible {
        schema: SCHEMA_ASSETS.to_string(),
        id: "gen_09".to_string(),
        meta: GenesisDraftMeta {
            book: "GEN".to_string(),
            chapter: 9,
            title_ko: "무지개 언약".to_string(),
            era_ko: "신석기 후기 한국".to_string(),
            canon_ko: "KRV-1961".to_string(),
            canon_en: "WEB-Yahweh".to_string(),
            v3_source: Some("gen_ch09_video_plan_v3_1.md".to_string()),
        },
        characters: vec![CharacterAsset {
            id: "chr_noah".to_string(),
            name_ko: "노아".to_string(),
            name_en: "Noah".to_string(),
            height_cm: 183.0,
            face_height_m: 0.19,
            shoulder_width_m: 0.456,
            color_rgb: [166, 139, 109],
            views: CanonicalAngle::ALL
                .iter()
                .map(|&angle| ViewSheetRef {
                    angle,
                    image_path: format!("views/noah_{}.png", angle.as_str()),
                    sha256: None,
                    locked: true,
                })
                .collect(),
            stages: vec![AgeStage {
                id: "graying".to_string(),
                label_ko: "첫 흰 가닥".to_string(),
                apparent_age: "40s".to_string(),
                face_from: None,
                beard: "첫 흰 가닥".to_string(),
                hair: "검은 머리".to_string(),
                wardrobe_summary: "귀리색 생삼베".to_string(),
                color_hex: "#a68b6d".to_string(),
                forbid: vec!["저고리".to_string()],
            }],
            voice_profile_id: Some("vc_noah".to_string()),
            traits: vec!["calm".to_string()],
            forbid: vec!["유리".to_string()],
        }],
        props: vec![],
        places: vec![],
        voices: vec![VoiceProfile {
            id: "vc_noah".to_string(),
            speaker: "noah".to_string(),
            engine: "supertonic3".to_string(),
            preset: "M2".to_string(),
            speed: 0.93,
            effect: None,
            f0_target_hz: Some(90.7),
            tail_target_ms: None,
            ref_wav: None,
        }],
        bgm_cues: vec![BgmCue {
            id: "bgm_promise".to_string(),
            title_ko: "구름 속의 약속".to_string(),
            instruments: vec!["대금".to_string(), "해금".to_string()],
            file_path: None,
            sha256: None,
            duck_db: -12.0,
            license: "original".to_string(),
        }],
    };

    let assets_path = dir.join("vcue_assets.json");
    let rep1 = save_json_versioned(&assets_path, &bible).expect("save assets");
    assert!(rep1.backup_path.is_none());
    let loaded: AssetBible = load_json(&assets_path).expect("load assets");
    assert_eq!(loaded, bible);
    assert_eq!(loaded.character("chr_noah").unwrap().views.len(), 4);

    let rep2 = save_json_versioned(&assets_path, &bible).expect("overwrite assets");
    assert!(rep2.backup_path.expect("backup created").exists());

    let timeline = Timeline {
        schema: SCHEMA_TIMELINE.to_string(),
        id: "gen_09".to_string(),
        fps: 24,
        width: 1344,
        height: 768,
        color_space: ColorSpace::Bt709,
        audio_cues: vec![AudioCue {
            id: "cue_1".to_string(),
            speaker: "noah".to_string(),
            text: "가나안은 저주를 받아".to_string(),
            tts_text: None,
            wav_path: Some("audio/cue_1.wav".to_string()),
            start_ms: 0,
            end_ms: 4000,
            speech_spans_ms: vec![[200, 3600]],
            silence_clamped: true,
            fade_ms: 120,
        }],
        segments: vec![MicroSegment {
            id: "seg_01".to_string(),
            scene_id: "sc5a".to_string(),
            shot_id: "a5_03".to_string(),
            order: 0,
            start_frame: 0,
            duration_frames: 96,
            render_frames: 107,
            head_trim_frames: 9,
            grid: LatentGrid::H3,
            audio_cue_ids: vec!["cue_1".to_string()],
            character_ids: vec!["chr_noah".to_string()],
            active_views: vec![CanonicalAngle::Front0],
            color_space: ColorSpace::Bt709,
            png_ledger_dir: Some("ledger/seg_01".to_string()),
            png_ledger: vec![PngLedgerEntry {
                frame_index: 0,
                path: "ledger/seg_01/000000.png".to_string(),
                sha256: None,
                color_space: ColorSpace::Bt709,
            }],
            must_review: false,
            status: SegmentStatus::Rendered,
            repairs: vec![OneTakeRepair {
                id: "rep_01".to_string(),
                segment_id: "seg_01".to_string(),
                prior_clean_frame: 40,
                prior_clean_png: "ledger/seg_01/000040.png".to_string(),
                next_keyframe: 80,
                next_keyframe_png: "repairs/rep_01_next.png".to_string(),
                bridge_take: Some("takes/bridge_01.mp4".to_string()),
                splice_span: [40, 80],
                overlap_frames: 15,
                seam_psnr_db: Some(41.2),
                roi_crop: Some(RoiBox {
                    x: 400,
                    y: 120,
                    width: 256,
                    height: 256,
                }),
                reason: "hand artifact repair".to_string(),
            }],
        }],
        bgm_cue_id: Some("bgm_promise".to_string()),
    };

    let tl_path = dir.join("vcue_timeline.json");
    save_json_atomic(&tl_path, &timeline).expect("save timeline");
    let loaded_tl: Timeline = load_json(&tl_path).expect("load timeline");
    assert_eq!(loaded_tl, timeline);
    assert_eq!(loaded_tl.total_frames(), 96);

    let _ = std::fs::remove_dir_all(&dir);
}

static GPU_ENV_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

#[test]
fn compute_cluster_refuses_reserved_llm_gpu7_and_unknown_fields() {
    let _guard = GPU_ENV_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let bad_gpu7 = r#"{
      "schema": "vcue.cluster/v1",
      "default_node": "local_a6000",
      "nodes": [
        {
          "id": "reserved-llm",
          "host": "reserved-llm",
          "via": "ssh",
          "allow": true,
          "gpus": [
            {"index": 0, "name": "RTX 3090", "vram_gb": 24, "role": "audio_lipsync", "allow": true},
            {"index": 7, "name": "RTX 3090", "vram_gb": 24, "role": "reserved_llm", "allow": true}
          ]
        }
      ],
      "never_gpus": ["reserved-llm:gpu7"]
    }"#;
    let err = serde_json::from_str::<ComputeClusterConfig>(bad_gpu7).unwrap_err();
    assert!(err.to_string().contains("reserved_llm") || err.to_string().contains("never_gpus"));

    let good = r#"{
      "schema": "vcue.cluster/v1",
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
          "host": "reserved-llm",
          "via": "ssh",
          "allow": false,
          "gpus": [
            {"index": 0, "name": "RTX 3090", "vram_gb": 24, "role": "audio_lipsync", "allow": false},
            {"index": 7, "name": "RTX 3090", "vram_gb": 24, "role": "reserved_llm", "allow": false}
          ]
        }
      ],
      "never_gpus": ["reserved-llm:gpu7"]
    }"#;
    let cfg: ComputeClusterConfig = serde_json::from_str(good).expect("valid cluster config");
    assert!(cfg.is_forbidden_gpu("reserved-llm", 7));
    assert!(!cfg.is_forbidden_gpu("reserved-llm", 0));

    let bad_unknown = r#"{"schema":"vcue.cluster/v1","default_node":"x","nodes":[],"extra":1}"#;
    assert!(serde_json::from_str::<ComputeClusterConfig>(bad_unknown).is_err());
}

#[test]
fn vcue_reserved_gpus_env_blocks_configured_targets_case_insensitively() {
    let _guard = GPU_ENV_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    struct EnvRestore {
        reserved: Option<std::ffi::OsString>,
        policy_path: Option<std::ffi::OsString>,
    }
    impl Drop for EnvRestore {
        fn drop(&mut self) {
            match &self.reserved {
                Some(v) => std::env::set_var(vcue_model::ENV_VCUE_RESERVED_GPUS, v),
                None => std::env::remove_var(vcue_model::ENV_VCUE_RESERVED_GPUS),
            }
            match &self.policy_path {
                Some(v) => std::env::set_var(vcue_model::ENV_VCUE_GPU_POLICY_PATH, v),
                None => std::env::remove_var(vcue_model::ENV_VCUE_GPU_POLICY_PATH),
            }
        }
    }

    let _restore = EnvRestore {
        reserved: std::env::var_os(vcue_model::ENV_VCUE_RESERVED_GPUS),
        policy_path: std::env::var_os(vcue_model::ENV_VCUE_GPU_POLICY_PATH),
    };
    let dir = temp_dir("gpu_policy");
    let missing_policy = dir.join("missing_policy.json");

    // 1. Fail-closed when BOTH env and local policy file are unset/missing
    std::env::remove_var(vcue_model::ENV_VCUE_RESERVED_GPUS);
    std::env::set_var(vcue_model::ENV_VCUE_GPU_POLICY_PATH, &missing_policy);
    assert!(
        vcue_model::validate_reserved_gpu_policy_configured().is_err(),
        "must fail-closed when neither env nor policy file is configured"
    );
    let err_unconf =
        vcue_model::validate_live_gpu_target("local_a6000", 0, "local_a6000:gpu0", GpuRole::General)
            .expect_err("must refuse live target when no reserved policy exists");
    assert!(err_unconf.contains("fail-closed"));

    // 2. Empty policy file also fails closed
    let empty_policy = dir.join("empty_policy.json");
    std::fs::write(&empty_policy, r#"{"reserved_gpus":[]}"#).unwrap();
    std::env::set_var(vcue_model::ENV_VCUE_GPU_POLICY_PATH, &empty_policy);
    assert!(vcue_model::validate_reserved_gpu_policy_configured().is_err());

    // 3. Corrupt policy file fails closed
    let bad_policy = dir.join("bad_policy.json");
    std::fs::write(&bad_policy, r#"{"reserved_gpus": "not_an_array"}"#).unwrap();
    std::env::set_var(vcue_model::ENV_VCUE_GPU_POLICY_PATH, &bad_policy);
    assert!(vcue_model::validate_reserved_gpu_policy_configured().is_err());
    assert!(vcue_model::is_reserved_gpu_target("any-host", 0));

    // 4. Valid local policy file blocks listed hosts and allows non-reserved targets
    let good_policy = dir.join("gpu_policy.json");
    std::fs::write(&good_policy, r#"{"reserved_gpus":["Private-Node:GPU7"]}"#).unwrap();
    std::env::set_var(vcue_model::ENV_VCUE_GPU_POLICY_PATH, &good_policy);
    assert!(vcue_model::is_reserved_gpu_target("private-node", 7));
    assert!(vcue_model::is_reserved_gpu_key("PRIVATE-NODE:gpu7"));
    assert!(vcue_model::validate_live_gpu_target(
        "private-node",
        7,
        "private-node:gpu7",
        GpuRole::General
    )
    .is_err());
    assert!(vcue_model::validate_live_gpu_target(
        "local_a6000",
        0,
        "local_a6000:gpu0",
        GpuRole::General
    )
    .is_ok());

    // 5. Env var merges with local policy file
    std::env::set_var(
        vcue_model::ENV_VCUE_RESERVED_GPUS,
        "Custom-Host:GPU7, worker-b:gpu3 , ",
    );

    assert_eq!(
        vcue_model::parse_reserved_gpus_env("Custom-Host:GPU7, worker-b:gpu3 , "),
        vec!["custom-host:gpu7", "worker-b:gpu3"]
    );
    assert!(vcue_model::is_reserved_gpu_target("reserved-llm", 7));
    assert!(vcue_model::is_reserved_gpu_target("custom-host", 7));
    assert!(vcue_model::is_reserved_gpu_target("CUSTOM-HOST", 7));
    assert!(vcue_model::is_reserved_gpu_target("worker-b", 3));
    assert!(vcue_model::is_reserved_gpu_target("private-node", 7));
    assert!(!vcue_model::is_reserved_gpu_target("custom-host", 1));
    assert!(vcue_model::is_reserved_gpu_key("custom-host:gpu7"));

    let cfg: ComputeClusterConfig = serde_json::from_str(
        r#"{
          "schema": "vcue.cluster/v1",
          "default_node": "custom-host",
          "nodes": [
            {
              "id": "custom-host",
              "host": "custom-host.local",
              "via": "ssh",
              "allow": true,
              "gpus": [
                {"index": 1, "name": "RTX 3090", "vram_gb": 24, "role": "video_segment", "allow": true},
                {"index": 7, "name": "RTX 3090", "vram_gb": 24, "role": "video_segment", "allow": false}
              ]
            }
          ],
          "never_gpus": []
        }"#,
    )
    .expect("valid cluster config with env-blocked gpu disabled");
    assert!(cfg.is_forbidden_gpu("custom-host", 7));
    assert!(cfg.is_forbidden_gpu("reserved-llm", 7));
    assert!(!cfg.is_forbidden_gpu("custom-host", 1));

    // Attempting allow=true on an env-reserved GPU MUST fail deserialization
    let bad_env = r#"{
      "schema": "vcue.cluster/v1",
      "default_node": "custom-host",
      "nodes": [
        {
          "id": "custom-host",
          "host": "custom-host.local",
          "via": "ssh",
          "allow": true,
          "gpus": [
            {"index": 7, "name": "RTX 3090", "vram_gb": 24, "role": "video_segment", "allow": true}
          ]
        }
      ],
      "never_gpus": []
    }"#;
    let err = serde_json::from_str::<ComputeClusterConfig>(bad_env).unwrap_err();
    assert!(err.to_string().contains("VCUE_RESERVED_GPUS"));
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn approved_endpoint_policy_validates_loopback_and_permanently_blocks_18191() {
    let _guard = GPU_ENV_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    struct EnvRestore(Option<std::ffi::OsString>);
    impl Drop for EnvRestore {
        fn drop(&mut self) {
            match &self.0 {
                Some(v) => std::env::set_var(vcue_model::ENV_VCUE_GPU_POLICY_PATH, v),
                None => std::env::remove_var(vcue_model::ENV_VCUE_GPU_POLICY_PATH),
            }
        }
    }
    let _restore = EnvRestore(std::env::var_os(vcue_model::ENV_VCUE_GPU_POLICY_PATH));

    // 1. All :18191 loopback/unspecified aliases are permanently blocked
    for forbidden in [
        "http://127.0.0.1:18191",
        "http://127.0.0.2:18191",
        "http://127.255.255.1:18191",
        "http://localhost:18191",
        "http://LOCALHOST.:18191/prompt",
        "http://sub.localhost:18191",
        "http://[::1]:18191",
        "::1:18191",
        "http://0.0.0.0:18191",
        "http://[::]:18191",
        "http://[::ffff:127.0.0.1]:18191",
    ] {
        assert!(
            vcue_model::is_forbidden_local_18191_url(forbidden),
            "must permanently block {forbidden}"
        );
    }
    assert!(!vcue_model::is_forbidden_local_18191_url("http://127.0.0.1:18200"));
    assert!(!vcue_model::is_forbidden_local_18191_url("http://127.0.0.1:41234"));

    let dir = temp_dir("approved_endpoint_policy");

    // 2. Missing policy file -> fail-closed
    std::env::set_var(vcue_model::ENV_VCUE_GPU_POLICY_PATH, dir.join("missing.json"));
    assert!(vcue_model::load_approved_live_endpoint_from_policy().is_err());

    // 3. Corrupt JSON -> fail-closed
    let corrupt = dir.join("corrupt.json");
    std::fs::write(&corrupt, "{not valid json").unwrap();
    std::env::set_var(vcue_model::ENV_VCUE_GPU_POLICY_PATH, &corrupt);
    assert!(vcue_model::load_approved_live_endpoint_from_policy().is_err());

    // 4. Policy without approved_endpoint -> fail-closed
    let no_ep = dir.join("no_ep.json");
    std::fs::write(&no_ep, r#"{"reserved_gpus":["reserved-node:gpu7"]}"#).unwrap();
    std::env::set_var(vcue_model::ENV_VCUE_GPU_POLICY_PATH, &no_ep);
    assert!(vcue_model::load_approved_live_endpoint_from_policy().is_err());

    // 5. Policy with :18191 or invalid URLs -> unconditionally refused
    for bad in [
        "http://127.0.0.1:18191",
        "http://localhost:18191",
        "http://[::1]:18191",
        "http://0.0.0.0:18191",
        "http://localhost:18200",
        "https://127.0.0.1:18200",
        "http://127.0.0.1:18200/prompt",
        "http://127.0.0.1:18200?x=1",
        "http://user@127.0.0.1:18200",
        "http://127.0.0.1:0",
        "http://10.0.0.5:18200",
    ] {
        let p = dir.join("bad_ep.json");
        std::fs::write(
            &p,
            serde_json::json!({
                "reserved_gpus": ["reserved-node:gpu7"],
                "approved_endpoint": bad
            })
            .to_string(),
        )
        .unwrap();
        std::env::set_var(vcue_model::ENV_VCUE_GPU_POLICY_PATH, &p);
        assert!(
            vcue_model::load_approved_live_endpoint_from_policy().is_err(),
            "policy must reject invalid/forbidden approved_endpoint '{bad}'"
        );
    }

    // 6. Valid loopback non-18191 endpoint succeeds
    let good = dir.join("good_ep.json");
    std::fs::write(
        &good,
        r#"{"reserved_gpus":["reserved-node:gpu7"],"approved_endpoint":"http://127.0.0.1:18200"}"#,
    )
    .unwrap();
    std::env::set_var(vcue_model::ENV_VCUE_GPU_POLICY_PATH, &good);
    assert_eq!(
        vcue_model::load_approved_live_endpoint_from_policy().unwrap(),
        "http://127.0.0.1:18200"
    );
    assert!(vcue_model::is_blocked_local_18191_url("http://127.0.0.1:18191").unwrap());

    // 7. approved_local_endpoint opens ONLY exact http://127.0.0.1:18191; aliases & wrong fields stay blocked
    for bad_local in [
        "http://localhost:18191",
        "http://0.0.0.0:18191",
        "http://[::1]:18191",
        "http://127.0.0.2:18191",
        "http://127.0.0.1:18191/",
        "http://127.0.0.1:18200",
        "",
    ] {
        let p = dir.join("bad_local.json");
        std::fs::write(
            &p,
            serde_json::json!({
                "reserved_gpus": ["reserved-node:gpu7"],
                "approved_local_endpoint": bad_local
            })
            .to_string(),
        )
        .unwrap();
        std::env::set_var(vcue_model::ENV_VCUE_GPU_POLICY_PATH, &p);
        assert!(
            vcue_model::load_optional_approved_local_endpoint_from_policy().is_err(),
            "must reject non-canonical approved_local_endpoint '{bad_local}'"
        );
        assert!(vcue_model::is_blocked_local_18191_url("http://127.0.0.1:18191").is_err());
    }

    let ok_local = dir.join("ok_local.json");
    std::fs::write(
        &ok_local,
        r#"{"reserved_gpus":["reserved-node:gpu7"],"approved_endpoint":"http://127.0.0.1:28194","approved_local_endpoint":"http://127.0.0.1:18191"}"#,
    )
    .unwrap();
    std::env::set_var(vcue_model::ENV_VCUE_GPU_POLICY_PATH, &ok_local);
    assert_eq!(
        vcue_model::load_optional_approved_local_endpoint_from_policy().unwrap(),
        Some("http://127.0.0.1:18191".to_string())
    );
    assert!(!vcue_model::is_blocked_local_18191_url("http://127.0.0.1:18191").unwrap());
    for alias in [
        "http://localhost:18191",
        "http://0.0.0.0:18191",
        "http://[::1]:18191",
        "http://127.0.0.2:18191",
        "http://127.0.0.1:18191/",
    ] {
        assert!(
            vcue_model::is_blocked_local_18191_url(alias).unwrap(),
            "alias '{alias}' must remain blocked even when approved_local_endpoint is configured"
        );
    }
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn cluster_validate_gpu_allowed_enforces_node_and_slot_allow_flags() {
    let cfg: ComputeClusterConfig = serde_json::from_str(
        r#"{
          "schema": "vcue.cluster/v1",
          "default_node": "gpu1",
          "nodes": [
            {
              "id": "gpu1",
              "host": "127.0.0.1",
              "via": "ssh_tunnel",
              "allow": false,
              "why_not": "draining",
              "gpus": [
                {"index": 0, "name": "H100", "vram_gb": 80, "role": "general", "allow": true, "port": 28194}
              ]
            },
            {
              "id": "gpu2",
              "host": "127.0.0.1",
              "via": "ssh_tunnel",
              "allow": true,
              "gpus": [
                {"index": 0, "name": "H100", "vram_gb": 80, "role": "general", "allow": true, "port": 28195},
                {"index": 1, "name": "H100", "vram_gb": 80, "role": "general", "allow": false, "port": 28196}
              ]
            }
          ],
          "never_gpus": ["reserved-llm:gpu7"]
        }"#,
    )
    .expect("valid cluster config");

    assert!(cfg.validate_gpu_allowed("gpu1", 0).unwrap_err().contains("allow=false"));
    assert!(cfg.validate_gpu_allowed("gpu2", 1).unwrap_err().contains("allow=false"));
    assert!(cfg.validate_gpu_allowed("unknown", 0).is_err());
    assert!(cfg.validate_gpu_allowed("gpu2", 9).is_err());
    assert!(cfg.validate_gpu_allowed("reserved-llm", 7).is_err());
    assert!(cfg.validate_gpu_allowed("gpu2", 0).is_ok());
}

#[test]
fn policy_max_batch_jobs_fails_closed_when_missing_or_zero() {
    let _guard = GPU_ENV_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    struct EnvRestore(Option<std::ffi::OsString>);
    impl Drop for EnvRestore {
        fn drop(&mut self) {
            match &self.0 {
                Some(v) => std::env::set_var(vcue_model::ENV_VCUE_GPU_POLICY_PATH, v),
                None => std::env::remove_var(vcue_model::ENV_VCUE_GPU_POLICY_PATH),
            }
        }
    }
    let _restore = EnvRestore(std::env::var_os(vcue_model::ENV_VCUE_GPU_POLICY_PATH));
    let dir = temp_dir("max_batch_policy");

    // Missing file -> fail-closed
    std::env::set_var(vcue_model::ENV_VCUE_GPU_POLICY_PATH, dir.join("missing.json"));
    assert!(vcue_model::load_max_batch_jobs_from_policy().is_err());

    // Missing field -> fail-closed
    let p_no = dir.join("no_field.json");
    std::fs::write(&p_no, r#"{"reserved_gpus":["reserved-node:gpu7"]}"#).unwrap();
    std::env::set_var(vcue_model::ENV_VCUE_GPU_POLICY_PATH, &p_no);
    assert!(vcue_model::load_max_batch_jobs_from_policy().is_err());

    // Zero -> fail-closed
    let p_zero = dir.join("zero.json");
    std::fs::write(&p_zero, r#"{"reserved_gpus":["reserved-node:gpu7"],"max_batch_jobs":0}"#).unwrap();
    std::env::set_var(vcue_model::ENV_VCUE_GPU_POLICY_PATH, &p_zero);
    assert!(vcue_model::load_max_batch_jobs_from_policy().is_err());

    // Positive -> Ok
    let p_ok = dir.join("ok.json");
    std::fs::write(&p_ok, r#"{"reserved_gpus":["reserved-node:gpu7"],"max_batch_jobs":30}"#).unwrap();
    std::env::set_var(vcue_model::ENV_VCUE_GPU_POLICY_PATH, &p_ok);
    assert_eq!(vcue_model::load_max_batch_jobs_from_policy().unwrap(), 30);
    let _ = std::fs::remove_dir_all(&dir);
}
