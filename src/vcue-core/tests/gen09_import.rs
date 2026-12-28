use serde_json::json;
use std::fs;
use std::path::{Path, PathBuf};
use vcue_core::{dispatch, import_director_episode, DispatchOptions};
use vcue_grid::is_valid_grid;
use vcue_model::{
    load_json, AssetBible, CanonicalAngle, ColorSpace, ComputeClusterConfig, GpuRole, Timeline,
};

fn director_root_from_env() -> Option<PathBuf> {
    std::env::var("VCUE_DIRECTOR_ROOT")
        .ok()
        .filter(|s| !s.trim().is_empty())
        .map(PathBuf::from)
}

fn fresh_out_dir(sub: &str) -> PathBuf {
    let base = std::env::var_os("TMPDIR")
        .map(PathBuf::from)
        .unwrap_or_else(std::env::temp_dir);
    let dir = base.join("gen09_test_out").join(sub);
    if dir.exists() {
        let _ = fs::remove_dir_all(&dir);
    }
    fs::create_dir_all(&dir).expect("create test scratch dir under TMPDIR");
    dir
}

#[test]
fn rejects_gen08_and_path_traversal() {
    let out_dir = fresh_out_dir("guard_check");
    let src_buf = director_root_from_env().unwrap_or_else(|| out_dir.join("director_fixture"));
    let src: &Path = &src_buf;

    for bad in ["gen_08", "GEN_08", "gen08", "../gen_08", "gen_09/../gen_08", ""] {
        let err = import_director_episode(src, bad, &out_dir)
            .expect_err(&format!("expected error for unsafe episode_id '{bad}'"));
        assert!(
            err.to_ascii_lowercase().contains("gen_08")
                || err.to_ascii_lowercase().contains("forbidden"),
            "unexpected error for '{bad}': {err}"
        );
    }

    let opts = DispatchOptions {
        json: true,
        dry_run: false,
        root: Some(out_dir.clone()),
    };
    let cli_res = dispatch(
        "import-director",
        &json!({
            "source": src.display().to_string(),
            "episode": "gen_08",
            "out": out_dir.display().to_string(),
        }),
        &opts,
    );
    assert!(!cli_res.ok);
    assert_ne!(cli_res.exit_code, 0);
}

#[test]
fn imports_real_gen09_and_passes_all_vcue_commands() {
    let Some(src) = director_root_from_env() else {
        return;
    };
    if !src.join("episodes/gen_09/story.json").is_file() {
        return;
    }

    let out_dir = fresh_out_dir("gen09_direct");
    let report = import_director_episode(&src, "gen_09", &out_dir)
        .expect("import_director_episode should succeed for gen_09");

    assert_eq!(report.episode_id, "gen_09");
    assert!(report.reserved_gpu_forbidden);
    assert_eq!(report.segments_count, 6);
    assert_eq!(report.must_review_count, 2);
    assert_eq!(report.places_count, 4);
    assert_eq!(report.props_count, 14);
    assert_eq!(report.bgm_cues_count, 1);

    // 1. Verify vcue_assets.json
    let assets: AssetBible =
        load_json(out_dir.join("vcue_assets.json")).expect("load vcue_assets.json");
    assert_eq!(assets.meta.book, "GEN");
    assert_eq!(assets.meta.chapter, 9);
    assert_eq!(assets.meta.era_ko, "신석기 후기 한국");
    assert_eq!(assets.meta.canon_ko, "KRV-1961");
    assert_eq!(assets.meta.canon_en, "WEB-Yahweh");
    assert!(assets.meta.v3_source.is_some());

    for cid in [
        "chr_era1_noah",
        "chr_era1_shem",
        "chr_era1_ham",
        "chr_era1_japheth",
    ] {
        let ch = assets
            .character(cid)
            .unwrap_or_else(|| panic!("missing character '{cid}'"));
        assert_eq!(ch.views.len(), 4, "{cid} must have 4 canonical views");
        for ang in CanonicalAngle::ALL {
            let v = ch.view(ang).expect("canonical angle present");
            assert!(v.locked);
        }
        assert!(!ch.stages.is_empty(), "{cid} should preserve age stages");
    }
    let noah = assets.character("chr_era1_noah").unwrap();
    assert!(noah.stage("young33").is_some());
    assert!(noah.stage("graying").is_some());

    assert!(assets.places.iter().any(|p| p.id == "set_era1_E_stone_altar"));
    assert!(assets.places.iter().any(|p| p.id == "set_era1_F_noah_vineyard"));
    assert!(assets.props.iter().any(|p| p.id == "prop_pit_house"));
    assert!(assets.props.iter().any(|p| p.id == "prop_hemp_cloak"));
    assert!(assets.props.iter().any(|p| p.id == "prop_stone_altar"));

    let god_v = assets
        .voices
        .iter()
        .find(|v| v.speaker == "god")
        .expect("god voice");
    let nar_v = assets
        .voices
        .iter()
        .find(|v| v.speaker == "narrator")
        .expect("narrator voice");
    assert!(god_v.f0_target_hz.unwrap() < nar_v.f0_target_hz.unwrap() * 0.90);
    assert!(god_v.tail_target_ms.unwrap() > nar_v.tail_target_ms.unwrap() * 1.30);
    assert!(assets.voices.iter().any(|v| v.speaker == "chr_era1_noah"));

    let bgm = assets.bgm_cues.first().expect("BGM cue present");
    assert_eq!(bgm.title_ko, "구름 속의 약속");
    assert!(bgm.instruments.contains(&"daegeum".to_string()));
    assert!(bgm.instruments.contains(&"haegeum".to_string()));
    assert!(bgm.instruments.contains(&"strings".to_string()));
    assert!((bgm.duck_db - (-10.5)).abs() < 1e-3);
    assert!(bgm.license.contains("ACE-Step 1.5"));

    // 2. Verify vcue_timeline.json
    let timeline: Timeline =
        load_json(out_dir.join("vcue_timeline.json")).expect("load vcue_timeline.json");
    assert_eq!(timeline.fps, 24);
    assert_eq!(timeline.width, 1344);
    assert_eq!(timeline.height, 768);
    assert_eq!(timeline.color_space, ColorSpace::Bt709);
    assert_eq!(timeline.bgm_cue_id.as_deref(), Some(bgm.id.as_str()));

    let shot_ids: Vec<&str> = timeline.segments.iter().map(|s| s.shot_id.as_str()).collect();
    assert_eq!(
        shot_ids,
        vec![
            "gen09.a2.07b",
            "gen09.a4.01",
            "gen09.a4.03a",
            "gen09.a4.03b",
            "gen09.a4.06",
            "gen09.a5.03",
        ]
    );

    let mut cursor = 0u32;
    for (idx, seg) in timeline.segments.iter().enumerate() {
        assert_eq!(seg.order, idx as u32);
        assert_eq!(seg.start_frame, cursor, "ripple continuity for {}", seg.id);
        cursor += seg.duration_frames;
        assert!(
            is_valid_grid(seg.render_frames, seg.grid),
            "invalid grid render_frames for {}",
            seg.id
        );
        assert!(seg.render_frames >= seg.duration_frames + seg.head_trim_frames);
        assert_eq!(seg.color_space, ColorSpace::Bt709);
        assert!(!seg.active_views.is_empty());
    }

    // Verify blocking-routed active_views & must_review flags
    let s_a2_07b = timeline
        .segments
        .iter()
        .find(|s| s.shot_id == "gen09.a2.07b")
        .unwrap();
    assert!(!s_a2_07b.must_review);
    assert!(s_a2_07b.active_views.contains(&CanonicalAngle::Back180));

    let s_a4_03a = timeline
        .segments
        .iter()
        .find(|s| s.shot_id == "gen09.a4.03a")
        .unwrap();
    assert!(s_a4_03a.must_review);
    assert!(s_a4_03a.active_views.contains(&CanonicalAngle::Front0));

    let s_a4_03b = timeline
        .segments
        .iter()
        .find(|s| s.shot_id == "gen09.a4.03b")
        .unwrap();
    assert!(s_a4_03b.must_review);
    assert!(s_a4_03b.active_views.contains(&CanonicalAngle::Back180));

    // Verify AudioCue silence clamping & fade
    assert_eq!(timeline.audio_cues.len(), 3);
    for cue in &timeline.audio_cues {
        assert!(cue.silence_clamped);
        assert_eq!(cue.fade_ms, 120);
        assert!(cue.end_ms > cue.start_ms);
        assert!(!cue.speech_spans_ms.is_empty());
    }

    // 3. Verify vcue_cluster.json
    let cluster: ComputeClusterConfig =
        load_json(out_dir.join("vcue_cluster.json")).expect("load vcue_cluster.json");
    assert!(cluster.is_forbidden_gpu("reserved-llm", 7));
    assert!(cluster.never_gpus.iter().any(|g| g == "reserved-llm:gpu7"));
    let local = cluster.node("local_a6000").expect("local_a6000 node");
    assert!(!local.allow);
    let worker = cluster.node("reserved-llm").expect("reserved-llm node");
    let gpu7 = worker.gpus.iter().find(|g| g.index == 7).expect("gpu7 slot");
    assert_eq!(gpu7.role, GpuRole::ReservedLlm);
    assert!(!gpu7.allow);

    // 4. Verify VCUE CLI commands succeed against the imported directory
    let opts = DispatchOptions {
        json: true,
        dry_run: false,
        root: Some(out_dir.clone()),
    };

    let chk = dispatch("check", &json!({}), &opts);
    assert!(chk.ok, "vcue check failed: {}", chk.human_text);
    assert_eq!(chk.data["ripple_verdict"], "pass");
    assert_eq!(chk.data["ripple_issues"].as_array().unwrap().len(), 0);

    let ast = dispatch("assets", &json!({}), &opts);
    assert!(ast.ok, "vcue assets failed: {}", ast.human_text);
    assert_eq!(ast.data["characters"], 4);
    assert_eq!(ast.data["bgm_cues"], 1);

    let tl = dispatch("timeline", &json!({}), &opts);
    assert!(tl.ok, "vcue timeline failed: {}", tl.human_text);
    assert_eq!(tl.data["segments"], 6);
    assert_eq!(tl.data["shifted_count"], 0);

    let st = dispatch("status", &json!({}), &opts);
    assert!(st.ok, "vcue status failed: {}", st.human_text);
    assert_eq!(st.data["assets_present"], true);
    assert_eq!(st.data["timeline_present"], true);
    assert_eq!(st.data["cluster_present"], true);
    assert_eq!(st.data["segments_count"], 6);

    let jb = dispatch("job", &json!({"workload": "video"}), &opts);
    assert!(jb.ok, "vcue job failed: {}", jb.human_text);
    assert_eq!(jb.data["reserved_gpu_forbidden"], true);

    // 5. Verify CLI `import-director` command itself (including --root fallback for --out)
    let cli_out = fresh_out_dir("gen09_cli");
    let cli_opts = DispatchOptions {
        json: true,
        dry_run: false,
        root: Some(cli_out.clone()),
    };
    let imp = dispatch(
        "import-director",
        &json!({
            "source": src.display().to_string(),
            "episode": "gen_09",
        }),
        &cli_opts,
    );
    assert!(imp.ok, "vcue import-director failed: {}", imp.human_text);
    assert!(cli_out.join("vcue_assets.json").is_file());
    assert!(cli_out.join("vcue_timeline.json").is_file());
    assert!(cli_out.join("vcue_cluster.json").is_file());
}
