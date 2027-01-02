use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use vcue_job::*;
use vcue_model::QualityTier;

static TEST_DIR_SEQ: AtomicU64 = AtomicU64::new(1);

fn temp_workspace(tag: &str) -> PathBuf {
    let base = std::env::var("TMPDIR")
        .map(PathBuf::from)
        .unwrap_or_else(|_| std::env::temp_dir());
    let seq = TEST_DIR_SEQ.fetch_add(1, Ordering::Relaxed);
    let dir = base.join(format!("vcue_catupd_{tag}_{}_{}", std::process::id(), seq));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).expect("create temp workspace");
    dir
}

fn sample_sha(hex_ch: char) -> String {
    std::iter::repeat(hex_ch).take(64).collect()
}

fn sample_provenance(url: &str, hex_ch: char) -> SourceProvenance {
    SourceProvenance {
        url: url.to_string(),
        sha256: sample_sha(hex_ch),
        retrieved_at_utc: "2027-01-02T05:00:00Z".to_string(),
        artifact_kind: "comfyui_workflow".to_string(),
    }
}

fn write_default_catalog(root: &Path) -> (Vec<u8>, String) {
    let cat = ModelCatalog::default_pre_gpu();
    cat.save_atomic(root.join(MODELS_V1_FILENAME))
        .expect("save default catalog");
    let raw = fs::read(root.join(MODELS_V1_FILENAME)).expect("read default catalog");
    let sha = crypto::sha256_hex(&raw);
    (raw, sha)
}

fn write_proposal(root: &Path, proposal: &CatalogUpdateProposal) -> PathBuf {
    let dir = root.join(PROPOSALS_REL_DIR);
    fs::create_dir_all(&dir).expect("mkdir proposals");
    let path = dir.join(format!("{}.json", proposal.proposal_id));
    let json = serde_json::to_string_pretty(proposal).expect("serialize proposal");
    fs::write(&path, json).expect("write proposal");
    path
}

fn base_proposal(id: &str, ver: &str, base_sha: &str, changes: Vec<CatalogChange>) -> CatalogUpdateProposal {
    CatalogUpdateProposal {
        schema: SCHEMA_CATALOG_PROPOSAL.to_string(),
        proposal_id: id.to_string(),
        catalog_version: ver.to_string(),
        base_catalog_sha256: base_sha.to_string(),
        created_at_utc: "2027-01-02T06:00:00Z".to_string(),
        worker_id: "vcue-worker/0.1".to_string(),
        changes,
    }
}

fn sample_still_update() -> CatalogChange {
    CatalogChange {
        op: CatalogChangeOp::Update,
        stage_or_kind: "still_providers".to_string(),
        provider: "p-image-oss".to_string(),
        min_vram_gib: 24,
        quant: "w4a8".to_string(),
        preferred_resolution: "3840x2176".to_string(),
        license: "Apache-2.0".to_string(),
        benchmark_summary: "Peak VRAM 32 -> 24 GiB at 8 steps with equal sharpness".to_string(),
        source_provenance: vec![sample_provenance(
            "https://example.org/models/p-image-oss-w4a8",
            'a',
        )],
        profile_id: None,
        tier: None,
        fx_chain: None,
        sample_rate: None,
        set_default: Some(true),
    }
}

#[test]
fn valid_add_update_deprecate_across_still_tts_and_profiles() {
    let ws = temp_workspace("all_ops");
    let (_orig_bytes, base_sha) = write_default_catalog(&ws);

    let prop = base_proposal(
        "prop-2027-01-02-all",
        "2027.01.02.1",
        &base_sha,
        vec![
            // still_providers: update, add, deprecate
            sample_still_update(),
            CatalogChange {
                op: CatalogChangeOp::Add,
                stage_or_kind: "still_providers".to_string(),
                provider: "flux-open-2".to_string(),
                min_vram_gib: 16,
                quant: "fp8".to_string(),
                preferred_resolution: "2048x1152".to_string(),
                license: "Apache-2.0".to_string(),
                benchmark_summary: "Fast 16 GiB still candidate".to_string(),
                source_provenance: vec![sample_provenance("https://example.org/flux2", 'b')],
                profile_id: Some("Flux Open 2".to_string()),
                tier: None,
                fx_chain: None,
                sample_rate: None,
                set_default: Some(false),
            },
            CatalogChange {
                op: CatalogChangeOp::Deprecate,
                stage_or_kind: "still_providers".to_string(),
                provider: "ideogram-4.6".to_string(),
                min_vram_gib: 0,
                quant: String::new(),
                preferred_resolution: String::new(),
                license: "Proprietary-Deprecated".to_string(),
                benchmark_summary: "Replaced by local open-weight models".to_string(),
                source_provenance: vec![sample_provenance("https://example.org/deprecate", 'c')],
                profile_id: None,
                tier: None,
                fx_chain: None,
                sample_rate: None,
                set_default: None,
            },
            // tts_providers: update, add, deprecate
            CatalogChange {
                op: CatalogChangeOp::Update,
                stage_or_kind: "tts_providers".to_string(),
                provider: "supertonic-3".to_string(),
                min_vram_gib: 4,
                quant: "fp16".to_string(),
                preferred_resolution: String::new(),
                license: "MIT".to_string(),
                benchmark_summary: "Lower latency at 48kHz with cathedral chain".to_string(),
                source_provenance: vec![sample_provenance("https://example.org/st3", 'd')],
                profile_id: Some("narrator_warm_v2".to_string()),
                tier: None,
                fx_chain: Some("god_cathedral_v1".to_string()),
                sample_rate: Some(48_000),
                set_default: Some(true),
            },
            CatalogChange {
                op: CatalogChangeOp::Add,
                stage_or_kind: "tts_providers".to_string(),
                provider: "kokoro-open".to_string(),
                min_vram_gib: 2,
                quant: "fp16".to_string(),
                preferred_resolution: String::new(),
                license: "Apache-2.0".to_string(),
                benchmark_summary: "Ultra-light 2 GiB voice model".to_string(),
                source_provenance: vec![sample_provenance("https://example.org/kokoro", 'e')],
                profile_id: Some("clear_v1".to_string()),
                tier: None,
                fx_chain: Some("none".to_string()),
                sample_rate: Some(24_000),
                set_default: Some(false),
            },
            CatalogChange {
                op: CatalogChangeOp::Deprecate,
                stage_or_kind: "tts_providers".to_string(),
                provider: "drop".to_string(),
                min_vram_gib: 0,
                quant: String::new(),
                preferred_resolution: String::new(),
                license: "MIT".to_string(),
                benchmark_summary: "Drop TTS superseded by native providers".to_string(),
                source_provenance: vec![sample_provenance("https://example.org/drop-dep", 'f')],
                profile_id: None,
                tier: None,
                fx_chain: None,
                sample_rate: None,
                set_default: None,
            },
            // profiles: update, add, deprecate
            CatalogChange {
                op: CatalogChangeOp::Update,
                stage_or_kind: "video_shot".to_string(),
                provider: "minimax-h3-v2".to_string(),
                min_vram_gib: 24,
                quant: "w4a8".to_string(),
                preferred_resolution: "1280x720".to_string(),
                license: "Apache-2.0".to_string(),
                benchmark_summary: "Standard video shot upgraded to H3 w4a8".to_string(),
                source_provenance: vec![sample_provenance("https://example.org/h3-w4a8", '1')],
                profile_id: Some("video_std_h3_w4a8_v2".to_string()),
                tier: Some("standard".to_string()),
                fx_chain: None,
                sample_rate: None,
                set_default: None,
            },
            CatalogChange {
                op: CatalogChangeOp::Add,
                stage_or_kind: "shot_keyframe".to_string(),
                provider: "qwen-kf-v2".to_string(),
                min_vram_gib: 16,
                quant: "fp8".to_string(),
                preferred_resolution: "1344x768".to_string(),
                license: "Apache-2.0".to_string(),
                benchmark_summary: "Sharper 16:9 keyframe candidate".to_string(),
                source_provenance: vec![sample_provenance("https://example.org/qwen-kf", '2')],
                profile_id: Some("keyframe_hero_1344_v2".to_string()),
                tier: Some("highlight".to_string()),
                fx_chain: None,
                sample_rate: None,
                set_default: None,
            },
            CatalogChange {
                op: CatalogChangeOp::Deprecate,
                stage_or_kind: "video_repair_bridge".to_string(),
                provider: "repair_draft_480p_v1".to_string(),
                min_vram_gib: 8,
                quant: String::new(),
                preferred_resolution: "480x272".to_string(),
                license: "Apache-2.0".to_string(),
                benchmark_summary: "Legacy draft bridge retired".to_string(),
                source_provenance: vec![sample_provenance("https://example.org/bridge-dep", '3')],
                profile_id: None,
                tier: Some("draft".to_string()),
                fx_chain: None,
                sample_rate: None,
                set_default: None,
            },
        ],
    );
    write_proposal(&ws, &prop);

    let report = apply_catalog_proposal(&ws, "prop-2027-01-02-all", false, Some(24))
        .expect("apply all ops");
    assert!(report.applied);
    assert!(!report.dry_run);
    assert!(report.vram_warnings.is_empty());

    let updated = ModelCatalog::load(ws.join(MODELS_V1_FILENAME)).expect("reload updated catalog");
    assert!(!updated.allow_live_gpu, "allow_live_gpu must remain false");
    assert_eq!(updated.catalog_version.as_deref(), Some("2027.01.02.1"));
    assert!(updated.still_provider("ideogram-4.6").is_none());
    assert_eq!(
        updated
            .still_provider("p-image-oss")
            .and_then(|p| p.preferred_resolution.as_deref()),
        Some("3840x2176")
    );
    assert_eq!(
        updated
            .still_provider("flux-open-2")
            .and_then(|p| p.min_vram_gib),
        Some(16)
    );
    assert!(updated.tts_provider("drop").is_none());
    assert_eq!(
        updated.default_tts_provider().map(|p| p.id.as_str()),
        Some("supertonic-3")
    );
    assert_eq!(
        updated.tts_provider("supertonic-3").map(|p| p.voice_profile.as_str()),
        Some("narrator_warm_v2")
    );
    assert_eq!(
        updated.tts_provider("kokoro-open").map(|p| p.sample_rate),
        Some(24_000)
    );
    let vs = updated
        .profile(ModelStage::VideoShot, QualityTier::Standard)
        .expect("video_shot standard");
    assert_eq!(vs.model_id, "video_std_h3_w4a8_v2");
    assert_eq!(vs.width, 1280);
    assert_eq!(vs.height, 720);
    assert_eq!(vs.quant.as_deref(), Some("w4a8"));
    let kf = updated
        .profile(ModelStage::ShotKeyframe, QualityTier::Highlight)
        .expect("keyframe highlight");
    assert_eq!(kf.model_id, "keyframe_hero_1344_v2");
    assert_eq!(kf.width, 1344);
    assert_eq!(kf.height, 768);
    let br = updated
        .profile(ModelStage::VideoRepairBridge, QualityTier::Draft)
        .expect("bridge draft");
    assert_ne!(br.model_id, "repair_draft_480p_v1");
    assert!(br
        .source_provenance
        .as_deref()
        .unwrap_or("")
        .contains("deprecated:repair_draft_480p_v1"));

    let _ = fs::remove_dir_all(&ws);
}

#[test]
fn deny_unknown_fields_rejects_extra_keys_at_every_level() {
    let sha = sample_sha('a');
    let bad_top = format!(
        r#"{{
            "schema": "{SCHEMA_CATALOG_PROPOSAL}",
            "proposal_id": "p1",
            "catalog_version": "2027.01.02.1",
            "base_catalog_sha256": "{sha}",
            "created_at_utc": "2027-01-02T06:00:00Z",
            "worker_id": "vcue-worker/0.1",
            "changes": [],
            "unexpected_top_field": true
        }}"#
    );
    assert!(serde_json::from_str::<CatalogUpdateProposal>(&bad_top).is_err());

    let bad_change = format!(
        r#"{{
            "schema": "{SCHEMA_CATALOG_PROPOSAL}",
            "proposal_id": "p1",
            "catalog_version": "2027.01.02.1",
            "base_catalog_sha256": "{sha}",
            "created_at_utc": "2027-01-02T06:00:00Z",
            "worker_id": "vcue-worker/0.1",
            "changes": [{{
                "op": "update",
                "stage_or_kind": "still_providers",
                "provider": "p-image-oss",
                "min_vram_gib": 24,
                "quant": "w4a8",
                "preferred_resolution": "3840x2176",
                "license": "Apache-2.0",
                "benchmark_summary": "ok",
                "source_provenance": [],
                "allow_live_gpu": true
            }}]
        }}"#
    );
    assert!(serde_json::from_str::<CatalogUpdateProposal>(&bad_change).is_err());

    let bad_prov = format!(
        r#"{{
            "url": "https://example.org/m",
            "sha256": "{sha}",
            "retrieved_at_utc": "2027-01-02T05:00:00Z",
            "artifact_kind": "model_card",
            "extra_provenance_field": 1
        }}"#
    );
    assert!(serde_json::from_str::<SourceProvenance>(&bad_prov).is_err());
}

#[test]
fn fail_closed_validation_rejects_stale_hash_hygiene_and_policy_injections() {
    let ws = temp_workspace("validation_rejects");
    let (_orig, base_sha) = write_default_catalog(&ws);

    // 1. Stale base_catalog_sha256
    let stale = base_proposal("p-stale", "2027.01.02.1", &sample_sha('9'), vec![sample_still_update()]);
    let err = validate_catalog_proposal(&ws, &stale, Some(24)).unwrap_err();
    assert!(err.contains("stale base_catalog_sha256"), "err={err}");

    // 2. Wrong schema
    let mut wrong_schema = base_proposal("p-schema", "2027.01.02.1", &base_sha, vec![sample_still_update()]);
    wrong_schema.schema = "vcue.catalog_proposal/v99".to_string();
    assert!(validate_catalog_proposal(&ws, &wrong_schema, None).is_err());

    // 3. Path traversal in proposal_id
    for bad_id in ["../escape", "sub/id", "sub\\id", ""] {
        let mut p = base_proposal(bad_id, "2027.01.02.1", &base_sha, vec![sample_still_update()]);
        p.proposal_id = bad_id.to_string();
        assert!(
            validate_catalog_proposal(&ws, &p, None).is_err(),
            "expected rejection for proposal_id={bad_id:?}"
        );
    }

    // 4. Empty license
    let mut no_lic = sample_still_update();
    no_lic.license = "   ".to_string();
    let p_lic = base_proposal("p-nolic", "2027.01.02.1", &base_sha, vec![no_lic]);
    let err = validate_catalog_proposal(&ws, &p_lic, None).unwrap_err();
    assert!(err.contains("license"), "err={err}");

    // 5. Empty source_provenance
    let mut no_prov = sample_still_update();
    no_prov.source_provenance.clear();
    let p_prov = base_proposal("p-noprov", "2027.01.02.1", &base_sha, vec![no_prov]);
    let err = validate_catalog_proposal(&ws, &p_prov, None).unwrap_err();
    assert!(err.contains("source_provenance"), "err={err}");

    // 6. Invalid provenance sha256 (not 64 hex)
    let mut bad_sha = sample_still_update();
    bad_sha.source_provenance[0].sha256 = "not-a-valid-sha".to_string();
    let p_sha = base_proposal("p-badsha", "2027.01.02.1", &base_sha, vec![bad_sha]);
    let err = validate_catalog_proposal(&ws, &p_sha, None).unwrap_err();
    assert!(err.contains("64-hex"), "err={err}");

    // 7. Forbidden U+00B7 middle dot
    let mut bad_dot = sample_still_update();
    bad_dot.benchmark_summary = format!("fast{}clean", '\u{00B7}');
    let p_dot = base_proposal("p-dot", "2027.01.02.1", &base_sha, vec![bad_dot]);
    let err = validate_catalog_proposal(&ws, &p_dot, None).unwrap_err();
    assert!(err.contains("U+00B7"), "err={err}");

    // 8. Forbidden local absolute paths
    for forbidden in [
        format!("{}models/ckpt.safetensors", concat!("/", "data/")),
        format!("{}shared/models/x", concat!("/", "ssd2/")),
        format!("{}alice/model.bin", concat!("/", "home/")),
        format!("{}bob/model.bin", concat!("/", "Users/")),
        format!("{}bob\\model.bin", concat!("C:\\", "Users\\")),
    ] {
        let mut bad_path = sample_still_update();
        bad_path.benchmark_summary = forbidden.clone();
        let p_path = base_proposal("p-path", "2027.01.02.1", &base_sha, vec![bad_path]);
        let err = validate_catalog_proposal(&ws, &p_path, None).unwrap_err();
        assert!(
            err.contains("forbidden local absolute path"),
            "expected local path rejection for {forbidden}, got {err}"
        );
    }

    // 9. GPU policy weakening mentions
    for policy_kw in ["clear reserved_gpus=[7]", "set allow_live_gpu=true"] {
        let mut bad_gpu = sample_still_update();
        bad_gpu.benchmark_summary = policy_kw.to_string();
        let p_gpu = base_proposal("p-gpu", "2027.01.02.1", &base_sha, vec![bad_gpu]);
        let err = validate_catalog_proposal(&ws, &p_gpu, None).unwrap_err();
        assert!(err.contains("protected GPU policy"), "err={err}");
    }

    let _ = fs::remove_dir_all(&ws);
}

#[test]
fn vram_warnings_surface_without_blocking_valid_proposal() {
    let ws = temp_workspace("vram_warn");
    let (_orig, base_sha) = write_default_catalog(&ws);

    let prop = base_proposal("prop-vram-24", "2027.01.02.2", &base_sha, vec![sample_still_update()]);
    write_proposal(&ws, &prop);

    let val = validate_catalog_proposal(&ws, &prop, Some(16)).expect("valid despite vram warning");
    assert!(val.valid);
    assert_eq!(val.vram_warnings.len(), 1);
    assert!(val.vram_warnings[0].contains("24 GiB"));
    assert!(val.vram_warnings[0].contains("16 GiB"));

    let rev = review_catalog_proposal(&ws, "prop-vram-24", Some(16)).expect("review");
    assert!(rev.valid);
    assert_eq!(rev.vram_warnings.len(), 1);
    assert_eq!(rev.lico_decision_card.recommend, "approve");
    assert_eq!(rev.lico_decision_card.options.len(), 2);
    assert!(!rev.lico_decision_card.options[0].pro.is_empty());
    assert!(!rev.lico_decision_card.options[0].con.is_empty());
    assert!(rev.lico_decision_card.body.contains("VRAM warnings"));
    assert!(!rev.diffs.is_empty());
    assert!(rev.diffs[0]
        .field_diffs
        .iter()
        .any(|d| d.field == "preferred_resolution" && d.after.as_deref() == Some("3840x2176")));

    let _ = fs::remove_dir_all(&ws);
}

#[test]
fn dry_run_apply_and_rollback_guarantee_zero_disk_mutation() {
    let ws = temp_workspace("dry_run");
    let (orig_bytes, base_sha) = write_default_catalog(&ws);

    let prop = base_proposal("prop-dry", "2027.01.02.3", &base_sha, vec![sample_still_update()]);
    write_proposal(&ws, &prop);

    let preview = apply_catalog_proposal(&ws, "prop-dry", true, Some(24)).expect("dry run apply");
    assert!(preview.dry_run);
    assert!(!preview.applied);
    assert_ne!(preview.new_catalog_sha256, base_sha);

    // Zero disk mutation: vcue_models.json byte-identical and no history directory created
    let after_dry = fs::read(ws.join(MODELS_V1_FILENAME)).expect("read after dry run");
    assert_eq!(after_dry, orig_bytes);
    assert!(!ws.join(HISTORY_REL_DIR).exists());

    // Actual apply produces the exact projected SHA-256
    let real = apply_catalog_proposal(&ws, "prop-dry", false, Some(24)).expect("real apply");
    assert_eq!(real.new_catalog_sha256, preview.new_catalog_sha256);

    // Dry-run rollback also mutates nothing
    let cur_bytes = fs::read(ws.join(MODELS_V1_FILENAME)).expect("read applied");
    let ledger_before = read_catalog_history(&ws).expect("ledger before");
    let rb_preview = rollback_catalog(&ws, None, true).expect("dry run rollback");
    assert!(rb_preview.dry_run);
    assert!(!rb_preview.restored);
    assert_eq!(rb_preview.restored_sha256, base_sha);
    assert_eq!(fs::read(ws.join(MODELS_V1_FILENAME)).unwrap(), cur_bytes);
    assert_eq!(read_catalog_history(&ws).unwrap().len(), ledger_before.len());

    let _ = fs::remove_dir_all(&ws);
}

#[test]
fn full_apply_rollback_roundtrip_and_tampered_archive_rejection() {
    let ws = temp_workspace("roundtrip");
    let (orig_bytes, orig_sha) = write_default_catalog(&ws);

    // Step 1: Apply v1 proposal
    let p1 = base_proposal("prop-001", "2027.01.02.1", &orig_sha, vec![sample_still_update()]);
    write_proposal(&ws, &p1);
    let r1 = apply_catalog_proposal(&ws, "prop-001", false, Some(48)).expect("apply p1");
    assert!(r1.applied);
    let archive1_rel = r1.archive_path.clone().expect("archive1");
    assert!(ws.join(&archive1_rel).is_file());
    assert_eq!(fs::read(ws.join(&archive1_rel)).unwrap(), orig_bytes);

    let ledger1 = read_catalog_history(&ws).expect("ledger1");
    assert_eq!(ledger1.len(), 1);
    assert_eq!(ledger1[0].op, "apply");
    assert_eq!(ledger1[0].proposal_id, "prop-001");
    assert_eq!(ledger1[0].prev_sha256, orig_sha);
    assert_eq!(ledger1[0].new_sha256, r1.new_catalog_sha256);

    // Step 2: Apply v2 proposal on top of v1
    let mut c2 = sample_still_update();
    c2.preferred_resolution = "4096x2160".to_string();
    let p2 = base_proposal("prop-002", "2027.01.02.2", &r1.new_catalog_sha256, vec![c2]);
    write_proposal(&ws, &p2);
    let r2 = apply_catalog_proposal(&ws, "prop-002", false, Some(48)).expect("apply p2");
    assert!(r2.applied);

    // Step 3: Rollback specifically to original version via SHA-256 prefix
    let rb = rollback_catalog(&ws, Some(&orig_sha[..10]), false).expect("rollback to orig");
    assert!(rb.restored);
    assert_eq!(rb.restored_sha256, orig_sha);
    assert_eq!(rb.restored_version, "0.0.62");

    // Exact original bytes restored byte-for-byte!
    let restored_bytes = fs::read(ws.join(MODELS_V1_FILENAME)).expect("read restored");
    assert_eq!(restored_bytes, orig_bytes);

    // Ledger now has 2 applies + 1 rollback
    let ledger2 = read_catalog_history(&ws).expect("ledger2");
    assert_eq!(ledger2.len(), 3);
    assert_eq!(ledger2[2].op, "rollback");
    assert_eq!(ledger2[2].new_sha256, orig_sha);

    // Step 4: Tamper with archived snapshot and confirm fail-closed SHA-256 rejection
    let archive1_abs = ws.join(&archive1_rel);
    let mut tampered = fs::read(&archive1_abs).expect("read archive1");
    tampered.push(b' ');
    fs::write(&archive1_abs, tampered).expect("tamper archive1");

    let err = rollback_catalog(&ws, Some("0.0.62"), false).unwrap_err();
    assert!(err.contains("archive SHA-256 mismatch"), "err={err}");

    let _ = fs::remove_dir_all(&ws);
}

#[test]
fn list_proposals_sorting_and_worker_discovery_spec_without_disk_catalog() {
    let ws = temp_workspace("list_and_discovery");
    // No vcue_models.json on disk yet -> canonical default SHA-256 used and reported cleanly
    let (default_sha, existed) = workspace_catalog_sha256(&ws).expect("default sha");
    assert!(!existed);
    assert_eq!(default_sha.len(), 64);

    let spec_a = build_vcue_worker_discovery_spec(&ws, "24gb", Some(24)).expect("spec a");
    let spec_b = build_vcue_worker_discovery_spec(&ws, "24gb", Some(24)).expect("spec b");
    assert_eq!(spec_a, spec_b, "discovery spec must be deterministic");
    assert_eq!(spec_a.schema, SCHEMA_WORKER_DISCOVERY);
    assert_eq!(spec_a.current_catalog_version, "0.0.62");
    assert_eq!(spec_a.base_catalog_sha256, default_sha);
    assert_eq!(spec_a.hardware_tier, "24gb");
    assert_eq!(spec_a.probed_vram_gib, Some(24));
    assert_eq!(spec_a.proposal_output_dir, PROPOSALS_REL_DIR);
    assert!(spec_a.prompt_text.contains(SCHEMA_CATALOG_PROPOSAL));
    assert!(spec_a.prompt_text.contains(&default_sha));
    assert!(spec_a.prompt_text.contains("NEVER mutate vcue_models.json"));
    assert!(!spec_a.prompt_text.contains('\u{00B7}'));

    // Deterministic sorted listing + malformed JSON surfacing + skipping internal helper files
    write_proposal(&ws, &base_proposal("prop-b", "2027.01.02.2", &default_sha, vec![sample_still_update()]));
    write_proposal(&ws, &base_proposal("prop-a", "2027.01.02.1", &default_sha, vec![sample_still_update()]));
    fs::write(ws.join(PROPOSALS_REL_DIR).join("prop-c-broken.json"), "{ not valid json")
        .expect("write broken");
    fs::write(
        ws.join(PROPOSALS_REL_DIR).join("_last_discovery_spec.json"),
        serde_json::to_string_pretty(&spec_a).expect("serialize discovery spec"),
    )
    .expect("write _last_discovery_spec.json");
    fs::write(
        ws.join(PROPOSALS_REL_DIR).join(".hidden_tmp.json"),
        "{ not a proposal }",
    )
    .expect("write hidden helper");

    let list = list_catalog_proposals(&ws).expect("list");
    let ids: Vec<&str> = list.iter().map(|s| s.proposal_id.as_str()).collect();
    assert_eq!(ids, vec!["prop-a", "prop-b", "prop-c-broken"]);
    assert!(!ids.contains(&"_last_discovery_spec"));
    assert!(!ids.contains(&".hidden_tmp"));
    assert!(list[0].parse_error.is_none());
    assert!(list[1].parse_error.is_none());
    assert!(list[2].parse_error.is_some());

    // Review on invalid proposal recommends "reject" while apply fails closed
    let stale_prop = base_proposal("prop-stale-rev", "2027.01.02.9", &sample_sha('0'), vec![sample_still_update()]);
    write_proposal(&ws, &stale_prop);
    let rev = review_catalog_proposal(&ws, "prop-stale-rev", Some(24)).expect("review stale");
    assert!(!rev.valid);
    assert!(!rev.validation_errors.is_empty());
    assert_eq!(rev.lico_decision_card.recommend, "reject");
    assert!(apply_catalog_proposal(&ws, "prop-stale-rev", false, Some(24)).is_err());

    // Apply on absent vcue_models.json bootstraps from canonical default and rolls back cleanly
    let applied = apply_catalog_proposal(&ws, "prop-a", false, Some(24)).expect("apply from default");
    assert!(applied.applied);
    assert_eq!(applied.prev_sha256, default_sha);
    let rb = rollback_catalog(&ws, None, false).expect("rollback to default");
    assert_eq!(rb.restored_sha256, default_sha);

    let _ = fs::remove_dir_all(&ws);
}
