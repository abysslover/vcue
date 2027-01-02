//! E2E tests for VCUE v0.0.65:
//! - `vcue probe-hardware` (`--json`, `--dry-run`, `--apply`, `ncue-json` load-balanced ranking,
//!   absent `vcue_cluster.json` bootstrap, `reserved_gpus` & `allow_live_gpu=false` preservation)
//! - `vcue cluster probe` delegation & unknown sub-action guard
//! - `vcue pipeline-advisor` (`--json`, `--refresh --dry-run`, `--refresh` writing
//!   `.vcue/catalog-proposals/_last_discovery_spec.json`, graceful warning when `lico` absent)
//! - `vcue catalog-update` full transactional lifecycle (`list` -> `review` -> `apply --dry-run`
//!   -> `apply` -> `rollback --dry-run` -> `rollback` -> stale SHA-256 fail-closed rejection)

use serde_json::{json, Value};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use vcue_core::commands::run_cli_outcome;
use vcue_core::{
    find_command, format_command_help_text, format_help_text, DISCOVERY_SPEC_FILENAME,
    ENV_VCUE_PROBE_MOCK_CSV, ENV_VCUE_PROBE_MOCK_NCUE_JSON, ENV_VCUE_PROBE_OFFLINE,
};
use vcue_job::{
    crypto::sha256_hex, read_catalog_history, CatalogChange, CatalogChangeOp,
    CatalogUpdateProposal, ModelCatalog, SourceProvenance, HISTORY_LEDGER_FILE, HISTORY_REL_DIR,
    MODELS_V1_FILENAME, PROPOSALS_REL_DIR, PROBE_SOURCE_NCUE_JSON, PROBE_SOURCE_NVIDIA_SMI,
    SCHEMA_CATALOG_PROPOSAL, SCHEMA_WORKER_DISCOVERY,
};
use vcue_model::{
    ClusterTransportConfig, ENV_VCUE_GPU_POLICY_PATH, ENV_VCUE_RESERVED_GPUS, SCHEMA_CLUSTER,
};

static WS_SEQ: AtomicU64 = AtomicU64::new(1);

fn temp_ws(label: &str) -> PathBuf {
    let seq = WS_SEQ.fetch_add(1, Ordering::Relaxed);
    let dir = crate::base_temp_dir().join(format!(
        "vcue_r81_advisor_{label}_{}_{}",
        std::process::id(),
        seq
    ));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).expect("create temp workspace");
    dir
}

fn run(args: &[&str]) -> vcue_core::CommandOutcome {
    let owned: Vec<String> = args.iter().map(|s| s.to_string()).collect();
    run_cli_outcome(&owned)
}

struct AdvisorEnvGuard {
    _lock: std::sync::MutexGuard<'static, ()>,
    saved: Vec<(&'static str, Option<std::ffi::OsString>)>,
}

impl AdvisorEnvGuard {
    const KEYS: &'static [&'static str] = &[
        ENV_VCUE_PROBE_MOCK_CSV,
        ENV_VCUE_PROBE_MOCK_NCUE_JSON,
        ENV_VCUE_PROBE_OFFLINE,
        ENV_VCUE_RESERVED_GPUS,
        ENV_VCUE_GPU_POLICY_PATH,
        "VCUE_LICO_BIN",
    ];

    fn new() -> Self {
        let lock = crate::env_lock().lock().unwrap_or_else(|e| e.into_inner());
        let mut saved = Vec::with_capacity(Self::KEYS.len());
        for &k in Self::KEYS {
            saved.push((k, std::env::var_os(k)));
            std::env::remove_var(k);
        }
        Self { _lock: lock, saved }
    }

    fn set(&self, key: &str, val: &str) {
        std::env::set_var(key, val);
    }
}

impl Drop for AdvisorEnvGuard {
    fn drop(&mut self) {
        for (k, prev) in &self.saved {
            match prev {
                Some(v) => std::env::set_var(k, v),
                None => std::env::remove_var(k),
            }
        }
    }
}

fn write_default_catalog(ws: &Path) -> (Vec<u8>, String) {
    let cat = ModelCatalog::default_pre_gpu();
    cat.save_atomic(ws.join(MODELS_V1_FILENAME))
        .expect("write vcue_models.json");
    let bytes = fs::read(ws.join(MODELS_V1_FILENAME)).expect("read vcue_models.json");
    let sha = sha256_hex(&bytes);
    (bytes, sha)
}

fn write_sample_cluster(ws: &Path) -> PathBuf {
    let path = ws.join("vcue_cluster.json");
    let cluster = json!({
        "schema": SCHEMA_CLUSTER,
        "default_node": "farm-a",
        "never_gpus": ["reserved-llm:gpu7"],
        "nodes": [
            {
                "id": "farm-a",
                "host": "192.0.2.90",
                "via": "direct",
                "allow": true,
                "transport": "http",
                "reserved_gpus": [7],
                "gpu_endpoints": {
                    "0": "http://192.0.2.90:18200",
                    "1": "http://192.0.2.90:18201"
                },
                "gpu_profiles": [
                    { "index": 7, "reserved": true, "label": "local-llm" }
                ],
                "gpus": [
                    { "index": 0, "name": "RTX 3090", "vram_gb": 24, "role": "general", "allow": true, "port": 18200 },
                    { "index": 1, "name": "RTX 3090", "vram_gb": 24, "role": "general", "allow": true, "port": 18201 },
                    { "index": 7, "name": "RTX 3090", "vram_gb": 24, "role": "reserved_llm", "allow": false }
                ]
            },
            {
                "id": "farm-idle",
                "host": "192.0.2.91",
                "via": "direct",
                "allow": true,
                "transport": "http",
                "gpus": [
                    { "index": 0, "name": "RTX 3090", "vram_gb": 24, "role": "general", "allow": true, "port": 18200 }
                ]
            }
        ]
    });
    fs::write(&path, serde_json::to_string_pretty(&cluster).unwrap()).expect("write cluster");
    path
}

fn sample_proposal(id: &str, ver: &str, base_sha: &str) -> CatalogUpdateProposal {
    CatalogUpdateProposal {
        schema: SCHEMA_CATALOG_PROPOSAL.to_string(),
        proposal_id: id.to_string(),
        catalog_version: ver.to_string(),
        base_catalog_sha256: base_sha.to_string(),
        created_at_utc: "2027-01-02T06:00:00Z".to_string(),
        worker_id: "vcue-worker/0.1".to_string(),
        changes: vec![CatalogChange {
            op: CatalogChangeOp::Update,
            stage_or_kind: "still_providers".to_string(),
            provider: "p-image-oss".to_string(),
            min_vram_gib: 24,
            quant: "w4a8".to_string(),
            preferred_resolution: "3840x2176".to_string(),
            license: "Apache-2.0".to_string(),
            benchmark_summary: "Peak VRAM reduced 32 -> 24 GiB at 8 steps with equivalent sharpness"
                .to_string(),
            source_provenance: vec![SourceProvenance {
                url: "https://example.org/models/p-image-oss-w4a8".to_string(),
                sha256: "a".repeat(64),
                retrieved_at_utc: "2027-01-02T05:55:00Z".to_string(),
                artifact_kind: "comfyui_workflow".to_string(),
            }],
            profile_id: None,
            tier: None,
            fx_chain: None,
            sample_rate: None,
            set_default: Some(true),
        }],
    }
}

fn write_proposal(ws: &Path, prop: &CatalogUpdateProposal) -> PathBuf {
    let dir = ws.join(PROPOSALS_REL_DIR);
    fs::create_dir_all(&dir).expect("mkdir proposals");
    let path = dir.join(format!("{}.json", prop.proposal_id));
    fs::write(&path, serde_json::to_string_pretty(prop).unwrap()).expect("write proposal");
    path
}

#[test]
fn v4_r81_probe_hardware_and_cluster_probe_apply_preserves_invariants() {
    let env = AdvisorEnvGuard::new();
    let ws = temp_ws("probe_apply");
    let root = ws.to_str().unwrap();
    let (_orig_cat, _) = write_default_catalog(&ws);
    let cluster_path = write_sample_cluster(&ws);

    let ncue_snapshot = json!({
        "local": { "hostname": "workstation-local", "load_1": 6.2, "cpu_total_pct": 40.0 },
        "gpus": [],
        "nodes": [
            {
                "alias": "farm-a",
                "status": "ok",
                "load_1": 2.40,
                "gpus": [
                    { "index": 0, "name": "RTX 3090", "util_pct": 75, "mem_used_mib": 14336, "mem_total_mib": 24576 },
                    { "index": 1, "name": "RTX 3090", "util_pct": 5, "mem_used_mib": 512, "mem_total_mib": 24576 },
                    { "index": 7, "name": "RTX 3090", "util_pct": 10, "mem_used_mib": 20000, "mem_total_mib": 24576 }
                ]
            },
            {
                "alias": "farm-idle",
                "status": "idle",
                "load_1": 0.35,
                "gpus": [
                    { "index": 0, "name": "RTX 3090", "util_pct": 2, "mem_used_mib": 512, "mem_total_mib": 24576 }
                ]
            }
        ]
    });
    env.set(ENV_VCUE_PROBE_MOCK_NCUE_JSON, &ncue_snapshot.to_string());

    // 1. Read-only probe-hardware --json verifies load-balanced ordering and reserved exclusion
    let probe_ro = run(&["probe-hardware", "--root", root, "--json"]);
    assert!(probe_ro.ok, "{}", probe_ro.human_text);
    assert_eq!(probe_ro.data["applied"], false);
    assert_eq!(
        probe_ro.data["hardware_binding"]["probe_source"],
        PROBE_SOURCE_NCUE_JSON
    );
    assert_eq!(probe_ro.data["hardware_binding"]["best_hardware_tier"], "24gb");
    assert_eq!(probe_ro.data["hardware_binding"]["max_allocatable_vram_gib"], 24);
    assert_eq!(probe_ro.data["hardware_binding"]["allow_live_gpu"], false);
    assert_eq!(
        probe_ro.data["hardware_binding"]["probed_slots"][0]["node_id"],
        "farm-idle"
    );
    assert_eq!(
        probe_ro.data["hardware_binding"]["recommended_still_provider"]["provider"],
        "p-image-oss"
    );
    assert_eq!(
        probe_ro.data["hardware_binding"]["recommended_tts_provider"]["provider"],
        "supertonic-3"
    );
    let excluded = probe_ro.data["hardware_binding"]["excluded_reserved_slots"]
        .as_array()
        .expect("excluded array");
    assert!(excluded
        .iter()
        .any(|s| s["node_id"] == "farm-a" && s["gpu_index"] == 7 && s["reserved"] == true));

    // 2. cluster probe --json delegates cleanly to the exact same handler
    let cluster_probe = run(&["cluster", "probe", "--root", root, "--json"]);
    assert!(cluster_probe.ok, "{}", cluster_probe.human_text);
    assert_eq!(
        cluster_probe.data["hardware_binding"],
        probe_ro.data["hardware_binding"]
    );
    assert!(cluster_probe.human_text.contains("vcue cluster probe:"));

    // Unknown cluster sub-action fails with exit 2
    let bad_cluster = run(&["cluster", "unknown-act", "--root", root]);
    assert!(!bad_cluster.ok);
    assert_eq!(bad_cluster.exit_code, 2);

    // 3. --apply --dry-run does not modify vcue_cluster.json
    let cluster_before = fs::read_to_string(&cluster_path).unwrap();
    let dry_apply = run(&["probe-hardware", "--root", root, "--apply", "--dry-run", "--json"]);
    assert!(dry_apply.ok, "{}", dry_apply.human_text);
    assert_eq!(dry_apply.data["status"], "dry_run");
    assert_eq!(dry_apply.data["applied"], false);
    assert_eq!(fs::read_to_string(&cluster_path).unwrap(), cluster_before);

    // 4. --apply persists probed_vram_gib / hardware_tier while preserving reserved_gpus & allow_live_gpu=false
    let apply_out = run(&["probe-hardware", "--root", root, "--apply", "--json"]);
    assert!(apply_out.ok, "{}", apply_out.human_text);
    assert_eq!(apply_out.data["applied"], true);
    assert_eq!(apply_out.data["cluster_created"], false);

    let reloaded = ClusterTransportConfig::load(&cluster_path).expect("reload cluster");
    assert_eq!(reloaded.never_gpus, vec!["reserved-llm:gpu7".to_string()]);
    let farm_a = reloaded.node("farm-a").expect("farm-a");
    assert_eq!(farm_a.reserved_gpus, vec![7]);
    assert_eq!(farm_a.probed_vram_gib, Some(24));
    assert_eq!(farm_a.hardware_tier.as_deref(), Some("24gb"));
    assert_eq!(farm_a.slot_profile(0).unwrap().probed_vram_gib, Some(24));
    assert_eq!(farm_a.slot_profile(1).unwrap().probed_vram_gib, Some(24));
    let prof7 = farm_a.slot_profile(7).unwrap();
    assert!(prof7.reserved);
    assert!(prof7.probed_vram_gib.is_none());
    assert!(reloaded.validate_gpu_allowed("farm-a", 7).is_err());

    let cat_after = ModelCatalog::load(ws.join(MODELS_V1_FILENAME)).expect("reload catalog");
    assert!(!cat_after.allow_live_gpu, "allow_live_gpu must remain false");

    // 5. Bootstrap new vcue_cluster.json when absent on fresh workspace
    let ws_fresh = temp_ws("probe_bootstrap");
    let fresh_root = ws_fresh.to_str().unwrap();
    env.set(ENV_VCUE_PROBE_MOCK_NCUE_JSON, "");
    env.set(
        ENV_VCUE_PROBE_MOCK_CSV,
        "0, NVIDIA RTX A6000, 49140, 48100\n",
    );
    let boot = run(&["probe-hardware", "--root", fresh_root, "--apply", "--json"]);
    assert!(boot.ok, "{}", boot.human_text);
    assert_eq!(boot.data["applied"], true);
    assert_eq!(boot.data["cluster_created"], true);
    assert_eq!(
        boot.data["hardware_binding"]["probe_source"],
        PROBE_SOURCE_NVIDIA_SMI
    );
    assert_eq!(boot.data["hardware_binding"]["best_hardware_tier"], "48gb+");
    let fresh_cluster =
        ClusterTransportConfig::load(ws_fresh.join("vcue_cluster.json")).expect("load bootstrap");
    assert!(fresh_cluster
        .never_gpus
        .iter()
        .any(|g| g == "reserved-llm:gpu7"));
    let local_node = fresh_cluster.node("local").expect("local node");
    assert_eq!(local_node.probed_vram_gib, Some(48));
    assert_eq!(local_node.hardware_tier.as_deref(), Some("48gb+"));

    let _ = fs::remove_dir_all(&ws);
    let _ = fs::remove_dir_all(&ws_fresh);
}

#[test]
fn v4_r81_pipeline_advisor_refresh_and_graceful_lico_warning() {
    let env = AdvisorEnvGuard::new();
    let ws = temp_ws("advisor_refresh");
    let root = ws.to_str().unwrap();
    let (_orig_cat, base_sha) = write_default_catalog(&ws);
    env.set(
        ENV_VCUE_PROBE_MOCK_CSV,
        "0, NVIDIA RTX 3090, 24576, 23900\n",
    );
    // Point VCUE_LICO_BIN at a non-existent binary so dispatch emits a graceful non-fatal warning.
    let missing_lico = ws.join("missing_lico_bin");
    env.set("VCUE_LICO_BIN", missing_lico.to_str().unwrap());

    // 1. Read-only pipeline-advisor --json
    let base_out = run(&["pipeline-advisor", "--root", root, "--json"]);
    assert!(base_out.ok, "{}", base_out.human_text);
    assert_eq!(base_out.data["catalog_sha256"], base_sha);
    assert_eq!(base_out.data["hardware_binding"]["best_hardware_tier"], "24gb");
    assert_eq!(base_out.data["pending_proposals"].as_array().unwrap().len(), 0);
    assert!(base_out.data["discovery_spec"].is_null());

    // 2. --refresh --dry-run builds discovery_spec without writing to disk
    let dry_ref = run(&[
        "pipeline-advisor",
        "--root",
        root,
        "--refresh",
        "--dry-run",
        "--json",
    ]);
    assert!(dry_ref.ok, "{}", dry_ref.human_text);
    assert_eq!(dry_ref.data["status"], "dry_run");
    assert_eq!(dry_ref.data["discovery_spec_written"], false);
    assert_eq!(
        dry_ref.data["discovery_spec"]["schema"],
        SCHEMA_WORKER_DISCOVERY
    );
    assert_eq!(
        dry_ref.data["discovery_spec"]["base_catalog_sha256"],
        base_sha
    );
    let spec_file = ws.join(PROPOSALS_REL_DIR).join(DISCOVERY_SPEC_FILENAME);
    assert!(!spec_file.exists(), "dry-run must not write discovery spec");

    // 3. --refresh with --lico-session writes _last_discovery_spec.json atomically and warns gracefully
    let real_ref = run(&[
        "pipeline-advisor",
        "--root",
        root,
        "--refresh",
        "--lico-session",
        "vcue-worker-test",
        "--json",
    ]);
    assert!(real_ref.ok, "{}", real_ref.human_text);
    assert_eq!(real_ref.data["discovery_spec_written"], true);
    assert!(spec_file.is_file(), "_last_discovery_spec.json must exist");
    let spec_disk: Value =
        serde_json::from_str(&fs::read_to_string(&spec_file).unwrap()).expect("parse spec json");
    assert_eq!(spec_disk["schema"], SCHEMA_WORKER_DISCOVERY);
    assert_eq!(spec_disk["base_catalog_sha256"], base_sha);
    assert_eq!(spec_disk["hardware_tier"], "24gb");
    assert_eq!(real_ref.data["lico_dispatch"]["session"], "vcue-worker-test");
    assert_eq!(real_ref.data["lico_dispatch"]["dispatched"], false);
    assert!(real_ref.data["warnings"]
        .as_array()
        .unwrap()
        .iter()
        .any(|w| w.as_str().unwrap_or("").contains("lico CLI not found")));

    // 4. Subsequent list / advisor calls must filter out _last_discovery_spec.json
    let list_after = run(&["catalog-update", "list", "--root", root, "--json"]);
    assert!(list_after.ok, "{}", list_after.human_text);
    assert_eq!(list_after.data["count"], 0);

    let _ = fs::remove_dir_all(&ws);
}

#[test]
fn v4_r81_catalog_update_full_lifecycle_and_stale_sha_rejection() {
    let env = AdvisorEnvGuard::new();
    let ws = temp_ws("catalog_lifecycle");
    let root = ws.to_str().unwrap();
    let (orig_bytes, orig_sha) = write_default_catalog(&ws);

    // Simulate a 16 GiB GPU so the 24 GiB proposal triggers a non-blocking VRAM warning in review
    env.set(
        ENV_VCUE_PROBE_MOCK_CSV,
        "0, NVIDIA RTX 4060 Ti, 16384, 15800\n",
    );

    let prop_id = "prop-2027-01-02-001";
    let prop = sample_proposal(prop_id, "2027.01.02.1", &orig_sha);
    write_proposal(&ws, &prop);

    // 1. list
    let list_out = run(&["catalog-update", "list", "--root", root, "--json"]);
    assert!(list_out.ok, "{}", list_out.human_text);
    assert_eq!(list_out.data["count"], 1);
    assert_eq!(list_out.data["proposals"][0]["proposal_id"], prop_id);

    // 2. review (both positional placements: `<action> <id> --root` and `<action> --root <dir> <id>`)
    let rev_a = run(&["catalog-update", "review", prop_id, "--root", root, "--json"]);
    assert!(rev_a.ok, "{}", rev_a.human_text);
    assert_eq!(rev_a.data["report"]["valid"], true);
    assert_eq!(rev_a.data["report"]["lico_decision_card"]["recommend"], "approve");
    assert_eq!(
        rev_a.data["report"]["vram_warnings"].as_array().unwrap().len(),
        1
    );
    assert!(!rev_a.data["report"]["diffs"].as_array().unwrap().is_empty());

    let rev_b = run(&["catalog-update", "review", "--root", root, prop_id, "--json"]);
    assert!(rev_b.ok, "{}", rev_b.human_text);
    assert_eq!(rev_b.data["report"], rev_a.data["report"]);

    // 3. apply --dry-run leaves disk untouched
    let apply_dry = run(&[
        "catalog-update",
        "apply",
        prop_id,
        "--root",
        root,
        "--dry-run",
        "--json",
    ]);
    assert!(apply_dry.ok, "{}", apply_dry.human_text);
    assert_eq!(apply_dry.data["status"], "dry_run");
    assert_eq!(apply_dry.data["report"]["applied"], false);
    assert_eq!(fs::read(ws.join(MODELS_V1_FILENAME)).unwrap(), orig_bytes);
    assert!(!ws.join(HISTORY_REL_DIR).exists());

    // 4. apply updates vcue_models.json, archives previous snapshot, and writes ledger.jsonl
    let apply_real = run(&["catalog-update", "apply", prop_id, "--root", root, "--json"]);
    assert!(apply_real.ok, "{}", apply_real.human_text);
    assert_eq!(apply_real.data["report"]["applied"], true);
    assert_eq!(apply_real.data["report"]["new_version"], "2027.01.02.1");
    let archive_rel = apply_real.data["report"]["archive_path"]
        .as_str()
        .expect("archive_path");
    assert!(ws.join(archive_rel).is_file());
    assert_eq!(fs::read(ws.join(archive_rel)).unwrap(), orig_bytes);
    assert!(ws.join(HISTORY_REL_DIR).join(HISTORY_LEDGER_FILE).is_file());

    let updated_cat = ModelCatalog::load(ws.join(MODELS_V1_FILENAME)).expect("load updated");
    assert_eq!(updated_cat.catalog_version.as_deref(), Some("2027.01.02.1"));
    assert!(!updated_cat.allow_live_gpu);
    assert_eq!(
        updated_cat
            .still_provider("p-image-oss")
            .and_then(|p| p.preferred_resolution.as_deref()),
        Some("3840x2176")
    );

    // 5. Re-applying the now-stale proposal MUST fail closed (base_catalog_sha256 mismatch)
    let stale_apply = run(&["catalog-update", "apply", prop_id, "--root", root, "--json"]);
    assert!(!stale_apply.ok, "stale proposal must be rejected fail-closed");
    assert_eq!(stale_apply.exit_code, 1);
    assert!(stale_apply.human_text.contains("stale base_catalog_sha256"));

    // Explicit stale proposal review recommends reject
    let stale_rev = run(&["catalog-update", "review", prop_id, "--root", root, "--json"]);
    assert!(stale_rev.ok, "{}", stale_rev.human_text);
    assert_eq!(stale_rev.data["report"]["valid"], false);
    assert_eq!(stale_rev.data["report"]["lico_decision_card"]["recommend"], "reject");

    // 6. rollback --dry-run leaves applied catalog intact
    let applied_bytes = fs::read(ws.join(MODELS_V1_FILENAME)).unwrap();
    let rb_dry = run(&["catalog-update", "rollback", "--root", root, "--dry-run", "--json"]);
    assert!(rb_dry.ok, "{}", rb_dry.human_text);
    assert_eq!(rb_dry.data["report"]["restored"], false);
    assert_eq!(fs::read(ws.join(MODELS_V1_FILENAME)).unwrap(), applied_bytes);

    // 7. rollback restores exact original vcue_models.json byte-for-byte + appends rollback ledger
    let rb_real = run(&["catalog-update", "rollback", "--root", root, "--json"]);
    assert!(rb_real.ok, "{}", rb_real.human_text);
    assert_eq!(rb_real.data["report"]["restored"], true);
    assert_eq!(rb_real.data["report"]["restored_sha256"], orig_sha);
    assert_eq!(fs::read(ws.join(MODELS_V1_FILENAME)).unwrap(), orig_bytes);

    let ledger = read_catalog_history(&ws).expect("read ledger");
    assert_eq!(ledger.len(), 2);
    assert_eq!(ledger[0].op, "apply");
    assert_eq!(ledger[1].op, "rollback");
    assert_eq!(ledger[1].new_sha256, orig_sha);

    // 8. Offline probe mode + help text sanity check
    env.set(ENV_VCUE_PROBE_MOCK_CSV, "");
    env.set(ENV_VCUE_PROBE_OFFLINE, "1");
    let offline = run(&["probe-hardware", "--root", root, "--json"]);
    assert!(offline.ok, "{}", offline.human_text);
    assert_eq!(offline.data["hardware_binding"]["best_hardware_tier"], "cpu-only");

    let global_help = format_help_text();
    for cmd in ["probe-hardware", "cluster", "pipeline-advisor", "catalog-update"] {
        assert!(global_help.contains(cmd), "global help missing {cmd}");
        let spec = find_command(cmd).expect("command registered");
        let cmd_help = format_command_help_text(&spec);
        assert!(cmd_help.contains(cmd), "command help missing {cmd}");
        assert!(!cmd_help.contains('\u{00B7}'));
    }

    let _ = fs::remove_dir_all(&ws);
}
