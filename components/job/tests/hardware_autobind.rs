use serde_json::json;
use std::fs;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Mutex;
use vcue_job::*;
use vcue_model::*;

static DIR_SEQ: AtomicU64 = AtomicU64::new(1);
static ENV_LOCK: Mutex<()> = Mutex::new(());

struct EnvPolicyGuard {
    _guard: std::sync::MutexGuard<'static, ()>,
    prev_reserved: Option<std::ffi::OsString>,
    prev_policy_path: Option<std::ffi::OsString>,
}

impl EnvPolicyGuard {
    fn lock() -> Self {
        let g = ENV_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let prev_reserved = std::env::var_os(ENV_VCUE_RESERVED_GPUS);
        let prev_policy_path = std::env::var_os(ENV_VCUE_GPU_POLICY_PATH);
        Self {
            _guard: g,
            prev_reserved,
            prev_policy_path,
        }
    }
}

impl Drop for EnvPolicyGuard {
    fn drop(&mut self) {
        if let Some(ref v) = self.prev_reserved {
            std::env::set_var(ENV_VCUE_RESERVED_GPUS, v);
        } else {
            std::env::remove_var(ENV_VCUE_RESERVED_GPUS);
        }
        if let Some(ref v) = self.prev_policy_path {
            std::env::set_var(ENV_VCUE_GPU_POLICY_PATH, v);
        } else {
            std::env::remove_var(ENV_VCUE_GPU_POLICY_PATH);
        }
    }
}

fn temp_dir(prefix: &str) -> PathBuf {
    let base = std::env::var("TMPDIR")
        .map(PathBuf::from)
        .unwrap_or_else(|_| std::env::temp_dir());
    let seq = DIR_SEQ.fetch_add(1, Ordering::Relaxed);
    let d = base.join(format!("vcue_hw_autobind_{prefix}_{}_{}", std::process::id(), seq));
    let _ = fs::remove_dir_all(&d);
    fs::create_dir_all(&d).expect("mkdir");
    d
}

fn sample_single_slot(
    node: &str,
    idx: u32,
    vram_gib: u32,
    transport: ClusterTransportKind,
) -> ProbedGpuSlot {
    ProbedGpuSlot {
        node_id: node.to_string(),
        gpu_index: idx,
        name: format!("GPU-{vram_gib}G"),
        total_vram_gib: vram_gib,
        free_vram_gib: vram_gib,
        hardware_tier: classify_vram_gib(vram_gib),
        transport,
        endpoint: Some(format!("http://192.0.2.10:{}", 18200 + idx)),
        reserved: false,
        reserved_reason: None,
        util_pct: None,
        host_load_1_milli: None,
        probe_source: PROBE_SOURCE_CLUSTER_CONFIG.to_string(),
    }
}

fn multi_transport_cluster() -> ClusterTransportConfig {
    let raw = json!({
        "schema": SCHEMA_CLUSTER,
        "default_node": "workstation-a",
        "never_gpus": ["reserved-llm:gpu7", "retired-node:gpu0"],
        "nodes": [
            {
                "id": "workstation-a",
                "host": "192.0.2.10",
                "via": "direct",
                "allow": true,
                "transport": "http",
                "endpoint": "http://192.0.2.10:18200",
                "reserved_gpus": [7],
                "gpu_endpoints": {
                    "0": "http://192.0.2.10:18200",
                    "1": "http://192.0.2.10:18201"
                },
                "gpu_profiles": [
                    { "index": 0, "label": "worker-0", "probed_vram_gib": 24, "hardware_tier": "24gb" },
                    { "index": 1, "label": "worker-1", "probed_vram_gib": 24, "hardware_tier": "24gb" },
                    { "index": 7, "label": "local-llm", "reserved": true }
                ],
                "gpus": [
                    { "index": 0, "name": "RTX 3090", "vram_gb": 24, "role": "audio_lipsync", "allow": true, "port": 18200 },
                    { "index": 1, "name": "RTX 3090", "vram_gb": 24, "role": "video_segment", "allow": true, "port": 18201 },
                    { "index": 2, "name": "RTX 3090", "vram_gb": 24, "role": "video_segment", "allow": false, "port": 18202 },
                    { "index": 7, "name": "RTX 3090", "vram_gb": 24, "role": "reserved_llm", "allow": false, "port": 18207 }
                ]
            },
            {
                "id": "tunnel-box",
                "host": "gpu-box.example",
                "via": "ssh_tunnel",
                "allow": true,
                "transport": "ssh-tunnel",
                "ssh_host": "gpu-box.example",
                "remote_endpoint": "http://127.0.0.1:8188",
                "local_forward_port": 28188,
                "gpus": [
                    { "index": 0, "name": "RTX 4060 Ti", "vram_gb": 16, "role": "general", "allow": true, "port": 8188 }
                ]
            },
            {
                "id": "slurm-a6000",
                "host": "slurm-head.example",
                "via": "slurm",
                "allow": true,
                "transport": "slurm-srun",
                "slurm_host": "slurm-head.example",
                "slurm_partition": "gpu",
                "slurm_gres": "gpu:a6000:1",
                "slurm_mem_gb": 64,
                "slurm_cpus": 8,
                "remote_work_dir": "/work/vcue",
                "endpoint": "http://127.0.0.1:28299",
                "probed_vram_gib": 48,
                "hardware_tier": "48gb+",
                "gpus": [
                    { "index": 0, "name": "RTX A6000", "vram_gb": 48, "role": "general", "allow": true, "port": 28299 }
                ]
            }
        ]
    });
    serde_json::from_value(raw).expect("valid multi-transport cluster")
}

#[test]
fn hardware_tier_classification_boundaries_and_serde() {
    assert_eq!(classify_vram_gib(0), HardwareTier::CpuOnly);
    assert_eq!(classify_vram_gib(1), HardwareTier::Gb12);
    assert_eq!(classify_vram_gib(8), HardwareTier::Gb12);
    assert_eq!(classify_vram_gib(12), HardwareTier::Gb12);
    assert_eq!(classify_vram_gib(13), HardwareTier::Gb12);
    assert_eq!(classify_vram_gib(14), HardwareTier::Gb16);
    assert_eq!(classify_vram_gib(16), HardwareTier::Gb16);
    assert_eq!(classify_vram_gib(20), HardwareTier::Gb16);
    assert_eq!(classify_vram_gib(21), HardwareTier::Gb24);
    assert_eq!(classify_vram_gib(24), HardwareTier::Gb24);
    assert_eq!(classify_vram_gib(36), HardwareTier::Gb24);
    assert_eq!(classify_vram_gib(37), HardwareTier::Gb48Plus);
    assert_eq!(classify_vram_gib(48), HardwareTier::Gb48Plus);
    assert_eq!(classify_vram_gib(80), HardwareTier::Gb48Plus);

    let expected = [
        (HardwareTier::CpuOnly, "cpu-only"),
        (HardwareTier::Gb12, "12gb"),
        (HardwareTier::Gb16, "16gb"),
        (HardwareTier::Gb24, "24gb"),
        (HardwareTier::Gb48Plus, "48gb+"),
    ];
    for (tier, text) in expected {
        assert_eq!(tier.as_str(), text);
        assert_eq!(HardwareTier::from_str_lossy(text), tier);
        let ser = serde_json::to_string(&tier).expect("serialize tier");
        assert_eq!(ser, format!("\"{text}\""));
        let de: HardwareTier = serde_json::from_str(&ser).expect("deserialize tier");
        assert_eq!(de, tier);
    }

    assert_eq!(HardwareTier::from_str_lossy("CPU_ONLY"), HardwareTier::CpuOnly);
    assert_eq!(HardwareTier::from_str_lossy("48GB"), HardwareTier::Gb48Plus);
    assert_eq!(HardwareTier::from_str_lossy("32gib"), HardwareTier::Gb24);
    assert_eq!(HardwareTier::from_str_lossy("unknown-junk"), HardwareTier::CpuOnly);
}

#[test]
fn parse_nvidia_smi_csv_handles_single_8gpu_windows_crlf_and_garbage() {
    let single = "0, NVIDIA RTX A6000, 49140, 48200\n";
    let parsed_single = parse_nvidia_smi_csv(single);
    assert_eq!(parsed_single.len(), 1);
    assert_eq!(parsed_single[0].gpu_index, 0);
    assert_eq!(parsed_single[0].name, "NVIDIA RTX A6000");
    assert_eq!(parsed_single[0].total_vram_mib, 49140);
    assert_eq!(parsed_single[0].free_vram_mib, 48200);
    assert_eq!(parsed_single[0].total_vram_gib, 48);
    assert_eq!(parsed_single[0].free_vram_gib, 47);
    assert_eq!(parsed_single[0].probe_source, PROBE_SOURCE_NVIDIA_SMI);
    assert_eq!(classify_vram_gib(parsed_single[0].total_vram_gib), HardwareTier::Gb48Plus);

    let mut eight_gpu = String::new();
    for i in 0..8u32 {
        eight_gpu.push_str(&format!("{i}, NVIDIA GeForce RTX 3090, 24576, 23900\r\n"));
    }
    let parsed_8 = parse_nvidia_smi_csv(&eight_gpu);
    assert_eq!(parsed_8.len(), 8);
    for (idx, sample) in parsed_8.iter().enumerate() {
        assert_eq!(sample.gpu_index, idx as u32);
        assert_eq!(sample.total_vram_gib, 24);
        assert_eq!(sample.free_vram_gib, 23);
    }

    let messy = concat!(
        "\r\n",
        "not a valid line\r\n",
        "abc, Bad GPU, 12288, 10000\r\n",
        "0, \"NVIDIA RTX 4060 Ti, 16GB\", 16380 MiB, 17000.0 MiB\r\n",
        "1, RTX 3060, 12288, 11800\n",
        "2, MissingField, 8192\n",
        "   \t  \n"
    );
    let parsed_messy = parse_nvidia_smi_csv(messy);
    assert_eq!(parsed_messy.len(), 2);
    assert_eq!(parsed_messy[0].name, "NVIDIA RTX 4060 Ti, 16GB");
    assert_eq!(parsed_messy[0].total_vram_gib, 16);
    assert_eq!(parsed_messy[0].free_vram_gib, 15);
    assert_eq!(parsed_messy[1].total_vram_gib, 12);
    assert_eq!(parsed_messy[1].free_vram_gib, 11);

    assert!(parse_nvidia_smi_csv("").is_empty());
    assert!(parse_nvidia_smi_csv("NVIDIA-SMI has failed\n").is_empty());

    let outcome = probe_local_gpus();
    if outcome.samples.is_empty() {
        assert!(!outcome.available);
        assert_eq!(outcome.best_tier, HardwareTier::CpuOnly);
        assert_eq!(outcome.probe_source, PROBE_SOURCE_CPU_FALLBACK);
    } else {
        assert!(outcome.available);
        assert!(
            outcome.probe_source == PROBE_SOURCE_NCUE_JSON
                || outcome.probe_source == PROBE_SOURCE_NVIDIA_SMI
        );
    }
}

#[test]
fn parse_ncue_json_snapshot_skips_blocked_nodes_and_preserves_telemetry() {
    let raw = json!({
        "local": { "hostname": "workstation-local", "load_1": 7.56, "cpu_total_pct": 34.7 },
        "gpus": [
            { "index": 0, "name": "NVIDIA RTX A6000", "util_pct": 18, "mem_used_mib": 38734, "mem_total_mib": 49140 }
        ],
        "nodes": [
            {
                "alias": "farm-a",
                "status": "online",
                "load_1": 2.40,
                "cpu_pct": 12.0,
                "gpus": [
                    { "index": 0, "name": "RTX 3090", "util_pct": 75, "mem_used_mib": 14336, "mem_total_mib": 24576 },
                    { "index": 1, "name": "RTX 3090", "util_pct": 3, "mem_used_mib": 512, "mem_total_mib": 24576 },
                    { "index": 7, "name": "RTX 3090", "util_pct": 5, "mem_used_mib": 20000, "mem_total_mib": 24576 }
                ]
            },
            {
                "alias": "farm-idle",
                "status": "idle",
                "load_1": 0.45,
                "cpu_pct": 1.2,
                "gpus": [
                    { "index": 0, "name": "RTX 3090", "util_pct": 3, "mem_used_mib": 512, "mem_total_mib": 24576 }
                ]
            },
            {
                "alias": "blocked-node",
                "status": "blocked",
                "load_1": 0.01,
                "cpu_pct": 0.5,
                "gpus": [
                    { "index": 0, "name": "RTX A6000", "util_pct": 0, "mem_used_mib": 0, "mem_total_mib": 49140 }
                ]
            },
            {
                "alias": "offline-node",
                "status": "offline",
                "load_1": 0.00,
                "cpu_pct": 0.0,
                "gpus": [
                    { "index": 0, "name": "RTX A6000", "util_pct": 0, "mem_used_mib": 0, "mem_total_mib": 49140 }
                ]
            }
        ]
    });

    let samples = parse_ncue_json_snapshot(&raw.to_string()).expect("parse ncue json");
    // blocked-node and offline-node MUST be skipped (fail-closed)
    assert!(!samples.iter().any(|s| s.node_id.as_deref() == Some("blocked-node")));
    assert!(!samples.iter().any(|s| s.node_id.as_deref() == Some("offline-node")));
    assert_eq!(samples.len(), 5);

    let local_gpu = samples.iter().find(|s| s.node_id.is_none()).expect("local gpu");
    assert_eq!(local_gpu.total_vram_gib, 48);
    assert_eq!(local_gpu.free_vram_gib, 10);
    assert_eq!(local_gpu.util_pct, Some(18));
    assert_eq!(local_gpu.host_load_1_milli, Some(7560));
    assert_eq!(local_gpu.probe_source, PROBE_SOURCE_NCUE_JSON);

    // Malformed JSON fails closed
    assert!(parse_ncue_json_snapshot("{ invalid").is_err());
    assert!(parse_ncue_json_snapshot("[1, 2, 3]").is_err());

    // End-to-end probe + load-balanced binding with farm-a:gpu7 reserved
    let policy = HardwareProbePolicy::offline_with_reserved(["farm-a:gpu7"]);
    let catalog = ModelCatalog::default_pre_gpu();
    let report = probe_and_bind_pipeline(None, &catalog, &samples, &policy).expect("ncue bind");
    assert_eq!(report.probe_source, PROBE_SOURCE_NCUE_JSON);
    assert!(!report.allow_live_gpu);
    assert!(report
        .excluded_reserved_slots
        .iter()
        .any(|s| s.node_id == "farm-a" && s.gpu_index == 7 && s.reserved));
    assert!(!report
        .probed_slots
        .iter()
        .any(|s| s.node_id == "farm-a" && s.gpu_index == 7));

    // farm-idle:gpu0 and farm-a:gpu1 both have 23 GiB free and 3% util,
    // while local:gpu0 only has 10 GiB free (busy) and farm-a:gpu0 has 10 GiB free + 75% util!
    // Between farm-idle:gpu0 (load_1=0.45) and farm-a:gpu1 (load_1=2.40), farm-idle:gpu0 MUST win!
    let vid = report
        .stage_bindings
        .iter()
        .find(|b| b.stage == ModelStage::VideoShot)
        .expect("video shot binding");
    assert_eq!(vid.node_id.as_deref(), Some("farm-idle"));
    assert_eq!(vid.gpu_index, Some(0));
    assert_eq!(vid.tier, QualityTier::Highlight);

    // Verify full load-balanced ranking order for 22 GiB jobs:
    // 1) farm-idle:gpu0 (free 23G, util 3%, load 0.45)
    // 2) farm-a:gpu1 (free 23G, util 3%, load 2.40)
    // 3) local:gpu0 (free 10G, util 18%, load 7.56)
    // 4) farm-a:gpu0 (free 10G, util 75%, load 2.40)
    let ranked = rank_slots_load_balanced(&report.probed_slots, 22);
    let keys: Vec<(&str, u32)> = ranked.iter().map(|s| (s.node_id.as_str(), s.gpu_index)).collect();
    assert_eq!(
        keys,
        vec![
            ("farm-idle", 0),
            ("farm-a", 1),
            ("local", 0),
            ("farm-a", 0),
        ]
    );
}

#[test]
fn fail_closed_reserved_gpu_filtering_and_malformed_policy_rejection() {
    let _env_guard = EnvPolicyGuard::lock();
    let dir = temp_dir("policy");

    let raw = vec![
        sample_single_slot("reserved-llm", 0, 24, ClusterTransportKind::Http),
        sample_single_slot("reserved-llm", 7, 24, ClusterTransportKind::Http),
        sample_single_slot("workstation-b", 0, 48, ClusterTransportKind::Http),
        sample_single_slot("workstation-b", 3, 48, ClusterTransportKind::Http),
    ];
    let policy = HardwareProbePolicy::offline_with_reserved(["workstation-b:gpu3"]);
    let res = filter_and_classify_slots(raw.clone(), None, &policy).expect("filter ok");

    assert_eq!(res.probed_slots.len(), 2);
    assert_eq!(res.excluded_reserved_slots.len(), 2);
    assert!(!res
        .probed_slots
        .iter()
        .any(|s| s.node_id == "reserved-llm" && s.gpu_index == 7));
    assert!(!res
        .probed_slots
        .iter()
        .any(|s| s.node_id == "workstation-b" && s.gpu_index == 3));
    assert!(res
        .excluded_reserved_slots
        .iter()
        .all(|s| s.reserved && s.reserved_reason.as_deref().unwrap_or("").contains("ReservedGpuBlocked")));
    assert_eq!(res.best_hardware_tier, HardwareTier::Gb48Plus);
    assert_eq!(res.max_allocatable_vram_gib, 48);

    let bad_policy = dir.join("bad_gpu_policy.json");
    fs::write(&bad_policy, "{ not valid json").expect("write bad policy");
    let err = filter_and_classify_slots(
        raw.clone(),
        None,
        &HardwareProbePolicy::from_policy_path(&bad_policy),
    )
    .expect_err("malformed policy file must fail closed");
    assert!(err.contains("fail-closed"), "expected fail-closed error, got: {err}");

    let unknown_field_policy = dir.join("unknown_field_policy.json");
    fs::write(
        &unknown_field_policy,
        r#"{"reserved_gpus": ["workstation-b:gpu0"], "bogus_key": true}"#,
    )
    .expect("write unknown field policy");
    let err_unknown = filter_and_classify_slots(
        raw.clone(),
        None,
        &HardwareProbePolicy::from_policy_path(&unknown_field_policy),
    )
    .expect_err("unknown field in policy must fail closed");
    assert!(err_unknown.contains("fail-closed"));

    let good_policy = dir.join("good_gpu_policy.json");
    fs::write(&good_policy, r#"{"reserved_gpus": ["workstation-b:gpu0"]}"#).expect("write good policy");
    std::env::set_var(ENV_VCUE_GPU_POLICY_PATH, &good_policy);
    std::env::set_var(ENV_VCUE_RESERVED_GPUS, "workstation-b:gpu3");

    let env_res = filter_and_classify_slots(raw, None, &HardwareProbePolicy::from_env())
        .expect("valid env policy");
    assert_eq!(env_res.probed_slots.len(), 1);
    assert_eq!(env_res.probed_slots[0].node_id, "reserved-llm");
    assert_eq!(env_res.probed_slots[0].gpu_index, 0);
    assert_eq!(env_res.excluded_reserved_slots.len(), 3);
    assert_eq!(env_res.best_hardware_tier, HardwareTier::Gb24);

    std::env::set_var(ENV_VCUE_GPU_POLICY_PATH, &bad_policy);
    let err_env = filter_and_classify_slots(
        vec![sample_single_slot("local", 0, 24, ClusterTransportKind::Http)],
        None,
        &HardwareProbePolicy::from_env(),
    )
    .expect_err("corrupt env policy must fail closed");
    assert!(err_env.contains("fail-closed"));

    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn probe_cluster_slots_combines_all_three_transports_offline_without_leaking_reserved() {
    let _env_guard = EnvPolicyGuard::lock();
    let cluster = multi_transport_cluster();
    let local_samples = parse_nvidia_smi_csv("0, RTX 3060, 12288, 11800\n");
    let policy = HardwareProbePolicy::offline_with_reserved(Vec::<String>::new());

    let res = probe_cluster_slots(Some(&cluster), &local_samples, &policy).expect("cluster probe");
    assert_eq!(res.best_hardware_tier, HardwareTier::Gb48Plus);
    assert_eq!(res.max_allocatable_vram_gib, 48);
    assert_eq!(res.probed_slots.len(), 5);
    assert_eq!(res.probed_slots[0].node_id, "slurm-a6000");
    assert_eq!(res.probed_slots[0].transport, ClusterTransportKind::SlurmSrun);
    assert!(res
        .probed_slots
        .iter()
        .any(|s| s.node_id == "tunnel-box"
            && s.transport == ClusterTransportKind::SshTunnel
            && s.endpoint.as_deref() == Some("http://127.0.0.1:28188")));
    assert!(res
        .probed_slots
        .iter()
        .any(|s| s.node_id == "workstation-a" && s.gpu_index == 0 && s.transport == ClusterTransportKind::Http));
    assert!(res
        .probed_slots
        .iter()
        .any(|s| s.node_id == "local" && s.total_vram_gib == 12));

    assert_eq!(res.excluded_reserved_slots.len(), 2);
    assert!(res
        .excluded_reserved_slots
        .iter()
        .any(|s| s.node_id == "workstation-a" && s.gpu_index == 7 && s.reserved));
    assert!(res
        .excluded_reserved_slots
        .iter()
        .any(|s| s.node_id == "workstation-a" && s.gpu_index == 2 && s.reserved));
}

#[test]
fn bind_pipeline_for_hardware_covers_all_five_vram_tiers_deterministically() {
    let mut catalog = ModelCatalog::default_pre_gpu();
    catalog.allow_live_gpu = true;

    let policy = HardwareProbePolicy::offline_with_reserved(Vec::<String>::new());

    // 1. cpu-only (0 GiB)
    let report_cpu = probe_and_bind_pipeline(None, &catalog, &[], &policy).expect("cpu bind");
    assert_eq!(report_cpu.schema, SCHEMA_HARDWARE_BINDING);
    assert_eq!(report_cpu.best_hardware_tier, HardwareTier::CpuOnly);
    assert_eq!(report_cpu.max_allocatable_vram_gib, 0);
    assert_eq!(report_cpu.probe_source, PROBE_SOURCE_CPU_FALLBACK);
    assert!(!report_cpu.allow_live_gpu);
    assert_eq!(report_cpu.stage_bindings.len(), ModelStage::ALL.len());
    for sb in &report_cpu.stage_bindings {
        assert_eq!(sb.tier, QualityTier::Draft);
        assert!(sb.node_id.is_none());
        assert!(sb.gpu_index.is_none());
        assert_eq!(sb.transport, "mock_synthetic");
        assert!(sb.fallback_reason.is_some());
    }
    assert_eq!(report_cpu.recommended_still_provider.provider, "ideogram-4.6");
    assert!(report_cpu.recommended_still_provider.fallback_reason.is_some());
    assert_eq!(report_cpu.recommended_tts_provider.provider, "mock");
    assert!(report_cpu.recommended_tts_provider.fallback_reason.is_some());

    let report_cpu_2 = probe_and_bind_pipeline(None, &catalog, &[], &policy).expect("cpu bind 2");
    assert_eq!(report_cpu, report_cpu_2);

    // 2. 12gb tier
    let samples_12 = parse_nvidia_smi_csv("0, RTX 3060, 12288, 11800\n");
    let report_12 = probe_and_bind_pipeline(None, &catalog, &samples_12, &policy).expect("12gb bind");
    assert_eq!(report_12.best_hardware_tier, HardwareTier::Gb12);
    assert_eq!(report_12.probe_source, PROBE_SOURCE_NVIDIA_SMI);
    assert!(!report_12.allow_live_gpu);
    let vid_12 = report_12.stage_bindings.iter().find(|b| b.stage == ModelStage::VideoShot).unwrap();
    assert_eq!(vid_12.tier, QualityTier::Draft);
    assert_eq!(vid_12.node_id.as_deref(), Some("local"));
    assert!(vid_12.fallback_reason.is_some());
    let kf_12 = report_12.stage_bindings.iter().find(|b| b.stage == ModelStage::ShotKeyframe).unwrap();
    assert_eq!(kf_12.tier, QualityTier::Standard);
    assert_eq!(report_12.recommended_still_provider.provider, "ideogram-4.6");
    assert!(report_12.recommended_still_provider.fallback_reason.is_some());
    assert_eq!(report_12.recommended_tts_provider.provider, "supertonic-3");
    assert!(report_12.recommended_tts_provider.fallback_reason.is_none());

    // 3. 16gb tier
    let samples_16 = parse_nvidia_smi_csv("0, RTX 4060 Ti, 16384, 15900\n");
    let report_16 = probe_and_bind_pipeline(None, &catalog, &samples_16, &policy).expect("16gb bind");
    assert_eq!(report_16.best_hardware_tier, HardwareTier::Gb16);
    let vid_16 = report_16.stage_bindings.iter().find(|b| b.stage == ModelStage::VideoShot).unwrap();
    assert_eq!(vid_16.tier, QualityTier::Standard);
    assert!(vid_16.fallback_reason.is_some());
    let repair_16 = report_16
        .stage_bindings
        .iter()
        .find(|b| b.stage == ModelStage::VideoRepairBridge)
        .unwrap();
    assert_eq!(repair_16.tier, QualityTier::Standard);
    assert_eq!(report_16.recommended_still_provider.provider, "qwen-edit");
    assert_eq!(report_16.recommended_still_provider.quant.as_deref(), Some("fp8"));
    assert_eq!(report_16.recommended_tts_provider.provider, "supertonic-3");

    // 4. 24gb tier
    let samples_24 = parse_nvidia_smi_csv("0, RTX 3090, 24576, 24000\n");
    let report_24 = probe_and_bind_pipeline(None, &catalog, &samples_24, &policy).expect("24gb bind");
    assert_eq!(report_24.best_hardware_tier, HardwareTier::Gb24);
    for sb in &report_24.stage_bindings {
        assert_eq!(sb.tier, QualityTier::Highlight);
        assert!(sb.fallback_reason.is_none());
    }
    assert_eq!(report_24.recommended_still_provider.provider, "p-image-oss");
    assert_eq!(report_24.recommended_still_provider.quant.as_deref(), Some("w4a8"));
    assert_eq!(report_24.recommended_tts_provider.provider, "supertonic-3");

    // 5. 48gb+ tier + high-resolution int8 still provider ranking vs 24gb
    let mut upgraded_catalog = ModelCatalog::default_pre_gpu();
    upgraded_catalog.still_providers.push(StillProviderEntry {
        id: "p-image-oss-hq".to_string(),
        display_name: "P-Image OSS 8MP INT8".to_string(),
        mode: Some("txt2img".to_string()),
        endpoint: None,
        default: false,
        min_vram_gib: Some(32),
        quant: Some("int8".to_string()),
        preferred_resolution: Some("3840x2176".to_string()),
        source_provenance: Some("p-image-oss-int8-verified".to_string()),
    });

    let samples_48 = parse_nvidia_smi_csv("0, RTX A6000, 49140, 48500\n");
    let report_48 =
        probe_and_bind_pipeline(None, &upgraded_catalog, &samples_48, &policy).expect("48gb+ bind");
    assert_eq!(report_48.best_hardware_tier, HardwareTier::Gb48Plus);
    assert_eq!(report_48.max_allocatable_vram_gib, 48);
    assert!(!report_48.allow_live_gpu);
    assert_eq!(report_48.recommended_still_provider.provider, "p-image-oss-hq");
    assert_eq!(
        report_48.recommended_still_provider.preferred_resolution.as_deref(),
        Some("3840x2176")
    );
    assert_eq!(report_48.recommended_still_provider.quant.as_deref(), Some("int8"));

    let report_24_upg =
        probe_and_bind_pipeline(None, &upgraded_catalog, &samples_24, &policy).expect("24gb upg");
    assert_eq!(report_24_upg.recommended_still_provider.provider, "p-image-oss");
    assert_eq!(report_24_upg.recommended_still_provider.quant.as_deref(), Some("w4a8"));
}

#[test]
fn apply_probe_to_cluster_config_updates_vram_and_never_mutates_reserved_gpus() {
    let _env_guard = EnvPolicyGuard::lock();
    let mut cluster = multi_transport_cluster();
    let original_never = cluster.never_gpus.clone();
    let original_ws_reserved = cluster.node("workstation-a").unwrap().reserved_gpus.clone();
    let original_ws_gpu7 = cluster
        .node("workstation-a")
        .unwrap()
        .gpus
        .iter()
        .find(|g| g.index == 7)
        .unwrap()
        .clone();
    let original_ws_prof7 = cluster
        .node("workstation-a")
        .unwrap()
        .slot_profile(7)
        .unwrap()
        .clone();

    let probe = HardwareProbeResult {
        best_hardware_tier: HardwareTier::Gb48Plus,
        max_allocatable_vram_gib: 48,
        probe_source: PROBE_SOURCE_NCUE_JSON.to_string(),
        probed_slots: vec![
            sample_single_slot("workstation-a", 0, 48, ClusterTransportKind::Http),
            sample_single_slot("workstation-a", 1, 24, ClusterTransportKind::Http),
            sample_single_slot("workstation-a", 7, 24, ClusterTransportKind::Http),
            sample_single_slot("tunnel-box", 0, 16, ClusterTransportKind::SshTunnel),
        ],
        excluded_reserved_slots: vec![ProbedGpuSlot {
            node_id: "workstation-a".to_string(),
            gpu_index: 7,
            name: "RTX 3090".to_string(),
            total_vram_gib: 24,
            free_vram_gib: 24,
            hardware_tier: HardwareTier::Gb24,
            transport: ClusterTransportKind::Http,
            endpoint: None,
            reserved: true,
            reserved_reason: Some("ReservedGpuBlocked: reserved_gpus".to_string()),
            util_pct: Some(5),
            host_load_1_milli: Some(1200),
            probe_source: PROBE_SOURCE_NCUE_JSON.to_string(),
        }],
        policy_reserved_entries: Vec::new(),
        warnings: Vec::new(),
    };

    apply_probe_to_cluster_config(&mut cluster, &probe);

    assert_eq!(cluster.never_gpus, original_never);
    let ws = cluster.node("workstation-a").unwrap();
    assert_eq!(ws.reserved_gpus, original_ws_reserved);
    assert_eq!(ws.gpus.iter().find(|g| g.index == 7).unwrap(), &original_ws_gpu7);
    assert_eq!(ws.slot_profile(7).unwrap(), &original_ws_prof7);
    assert!(ws.slot_profile(7).unwrap().probed_vram_gib.is_none());

    assert_eq!(ws.probed_vram_gib, Some(48));
    assert_eq!(ws.hardware_tier.as_deref(), Some("48gb+"));
    assert_eq!(ws.slot_profile(0).unwrap().probed_vram_gib, Some(48));
    assert_eq!(ws.slot_profile(0).unwrap().hardware_tier.as_deref(), Some("48gb+"));
    assert_eq!(ws.slot_profile(1).unwrap().probed_vram_gib, Some(24));
    assert_eq!(ws.slot_profile(1).unwrap().hardware_tier.as_deref(), Some("24gb"));

    let tunnel = cluster.node("tunnel-box").unwrap();
    assert_eq!(tunnel.probed_vram_gib, Some(16));
    assert_eq!(tunnel.hardware_tier.as_deref(), Some("16gb"));
    assert_eq!(tunnel.slot_profile(0).unwrap().probed_vram_gib, Some(16));
    assert_eq!(tunnel.slot_profile(0).unwrap().hardware_tier.as_deref(), Some("16gb"));

    let json_text = serde_json::to_string_pretty(&cluster).expect("serialize cluster");
    let reloaded: ClusterTransportConfig =
        serde_json::from_str(&json_text).expect("reload cluster after probe apply");
    assert_eq!(reloaded, cluster);
    assert!(reloaded.validate_gpu_allowed("workstation-a", 7).is_err());
}
