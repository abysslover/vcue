use std::fs;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Mutex;
use vcue_job::*;
use vcue_model::*;

static DIR_SEQ: AtomicU64 = AtomicU64::new(1);
static POLICY_LOCK: Mutex<()> = Mutex::new(());

#[allow(dead_code)]
struct PolicyGuard(std::sync::MutexGuard<'static, ()>, Option<std::ffi::OsString>, Option<std::ffi::OsString>);
impl PolicyGuard {
    fn lock() -> Self {
        let g = POLICY_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let (r, p) = (std::env::var_os(vcue_model::ENV_VCUE_RESERVED_GPUS), std::env::var_os(vcue_model::ENV_VCUE_GPU_POLICY_PATH));
        Self(g, r, p)
    }
}
impl Drop for PolicyGuard {
    fn drop(&mut self) {
        if let Some(v) = &self.1 { std::env::set_var(vcue_model::ENV_VCUE_RESERVED_GPUS, v); } else { std::env::remove_var(vcue_model::ENV_VCUE_RESERVED_GPUS); }
        if let Some(v) = &self.2 { std::env::set_var(vcue_model::ENV_VCUE_GPU_POLICY_PATH, v); } else { std::env::remove_var(vcue_model::ENV_VCUE_GPU_POLICY_PATH); }
    }
}

fn temp_dir(prefix: &str) -> PathBuf {
    let base = std::env::var("TMPDIR")
        .map(PathBuf::from)
        .unwrap_or_else(|_| std::env::temp_dir());
    let seq = DIR_SEQ.fetch_add(1, Ordering::Relaxed);
    let d = base.join(format!("vcue_tiers_{prefix}_{}_{}", std::process::id(), seq));
    let _ = fs::remove_dir_all(&d);
    fs::create_dir_all(&d).expect("mkdir");
    d
}

fn fref(path: &str, sha: &str) -> FileRef {
    FileRef {
        path: path.to_string(),
        sha256: sha.to_string(),
    }
}

fn sample_cluster() -> ClusterDispatcher {
    let cfg = ComputeClusterConfig {
        schema: SCHEMA_CLUSTER.to_string(),
        default_node: "reserved-llm".to_string(),
        never_gpus: vec!["reserved-llm:gpu7".to_string()],
        nodes: vec![
            ComputeNode {
                id: "reserved-llm".to_string(),
                host: "10.0.0.10".to_string(),
                via: "ssh_tunnel".to_string(),
                allow: true,
                why_not: None,
                gpus: vec![
                    GpuSlot {
                        index: 0,
                        name: "RTX 3090".to_string(),
                        vram_gb: 24,
                        role: GpuRole::AudioLipsync,
                        allow: true,
                        port: Some(8188),
                    },
                    GpuSlot {
                        index: 1,
                        name: "RTX 3090".to_string(),
                        vram_gb: 24,
                        role: GpuRole::VideoSegment,
                        allow: true,
                        port: Some(8189),
                    },
                    GpuSlot {
                        index: 2,
                        name: "RTX 3090".to_string(),
                        vram_gb: 24,
                        role: GpuRole::VideoSegment,
                        allow: false,
                        port: Some(8190),
                    },
                    GpuSlot {
                        index: 7,
                        name: "RTX 3090".to_string(),
                        vram_gb: 24,
                        role: GpuRole::ReservedLlm,
                        allow: false,
                        port: Some(8195),
                    },
                ],
            },
            ComputeNode {
                id: "local_a6000".to_string(),
                host: "127.0.0.1".to_string(),
                via: "direct".to_string(),
                allow: true,
                why_not: None,
                gpus: vec![GpuSlot {
                    index: 0,
                    name: "RTX A6000".to_string(),
                    vram_gb: 48,
                    role: GpuRole::General,
                    allow: true,
                    port: Some(8200),
                }],
            },
        ],
    };
    ClusterDispatcher::new(cfg).expect("valid cluster")
}

fn sample_project_multi_tier() -> ProjectV4 {
    ProjectV4 {
        schema: SCHEMA_PROJECT_V4.to_string(),
        chapter: Chapter {
            schema: SCHEMA_PROJECT_V4.to_string(),
            id: "gen_09".to_string(),
            title: "무지개 언약".to_string(),
            fps: 24,
            width: 1280,
            height: 720,
            shot_ids: vec!["s1".to_string(), "s2".to_string(), "s3".to_string()],
            bgm_regions: vec![],
            bgm_candidates: Vec::new(),
            selected_bgm_candidate_id: None,
            script: Vec::new(),
            bgm_mix: None,
            bgm_dips: Vec::new(),
        },
        lines: vec![
            Line {
                id: "l1".to_string(),
                speaker: "noah".to_string(),
                text: "무지개가 구름 속에 있나니".to_string(),
                tts_text: None,
                voice_id: "vc_noah".to_string(),
                audio: None,
                audio_text_sha256: None,
                subtitle_only: false,
            },
            Line {
                id: "l2".to_string(),
                speaker: "narrator".to_string(),
                text: "언약을 세우시니라".to_string(),
                tts_text: None,
                voice_id: "vc_narrator".to_string(),
                audio: Some(fref("audio/l2.wav", "sha_l2")),
                audio_text_sha256: None,
                subtitle_only: false,
            },
        ],
        shots: vec![
            Shot {
                id: "s1".to_string(),
                title: "노아의 클로즈업".to_string(),
                direction: "Close-up hero emotion".to_string(),
                duration_frames: 96,
                lines: vec![ShotLineRef {
                    line_id: "l1".to_string(),
                    offset_frames: 0,
                }],
                sheet_ids: vec!["sheet_noah".to_string()],
                selected_take_id: Some("t1_draft".to_string()),
                approved_take_id: None,
                quality_tier: QualityTier::Highlight,
                blocking: None,
                first_frames: Vec::new(),
                selected_first_frame_id: None,
                approved_first_frame_id: None,
                no_first_frame: false,
                part_label: None, act_label: None,
            },
            Shot {
                id: "s2".to_string(),
                title: "언약의 전경".to_string(),
                direction: "Wide establishing shot".to_string(),
                duration_frames: 72,
                lines: vec![ShotLineRef {
                    line_id: "l2".to_string(),
                    offset_frames: 0,
                }],
                sheet_ids: vec![],
                selected_take_id: None,
                approved_take_id: None,
                quality_tier: QualityTier::Standard,
                blocking: None,
                first_frames: Vec::new(),
                selected_first_frame_id: None,
                approved_first_frame_id: None,
                no_first_frame: false,
                part_label: None, act_label: None,
            },
            Shot {
                id: "s3".to_string(),
                title: "초안 컷".to_string(),
                direction: "rough placeholder".to_string(),
                duration_frames: 48,
                lines: vec![],
                sheet_ids: vec![],
                selected_take_id: Some("t3_draft".to_string()),
                approved_take_id: Some("t3_draft".to_string()),
                quality_tier: QualityTier::Draft,
                blocking: None,
                first_frames: Vec::new(),
                selected_first_frame_id: None,
                approved_first_frame_id: None,
                no_first_frame: false,
                part_label: None, act_label: None,
            },
        ],
        takes: vec![
            Take {
                id: "t1_draft".to_string(),
                shot_id: "s1".to_string(),
                origin: TakeOrigin::Generated,
                video: fref("takes/t1_draft.mp4", "sha_t1_draft"),
                in_frame: 0,
                frame_count: 96,
                parent_take_id: None,
                repair_id: None,
                recipe: None,
                quality_tier: Some(QualityTier::Draft),
                first_frame_sha256: None,
            },
            Take {
                id: "t3_draft".to_string(),
                shot_id: "s3".to_string(),
                origin: TakeOrigin::Generated,
                video: fref("takes/t3_draft.mp4", "sha_t3_draft"),
                in_frame: 0,
                frame_count: 48,
                parent_take_id: None,
                repair_id: None,
                recipe: None,
                quality_tier: Some(QualityTier::Draft),
                first_frame_sha256: None,
            },
        ],
        repairs: vec![Repair {
            id: "rep_1".to_string(),
            base_take_id: "t1_draft".to_string(),
            defect: [20, 40],
            before_frame: 12,
            after: RepairAfter::KeepAfter { frame: 50 },
            instruction: "fix sleeve seam".to_string(),
            candidate_take_ids: vec![],
            chosen_take_id: None,
        }],
        sheets: vec![Sheet {
            id: "sheet_noah".to_string(),
            character_id: "chr_noah".to_string(),
            age: "40s".to_string(),
            display_name: None,
            age_label: None,
            outfit: "raw hemp robe".to_string(),
            views: FourViews { face: None, front: Some(fref("sheets/noah_front.png", "sha_nf")), left: Some(fref("sheets/noah_left.png", "sha_nl")), right: None, back: None },
            forbid: vec!["저고리".to_string(), "금속 단추".to_string()],
            locked: false,
        }],
        sets: vec![],
        objects: Vec::new(),
    }
}

#[test]
fn model_catalog_default_pre_gpu_roundtrip_and_validation() {
    let dir = temp_dir("catalog");
    let catalog = ModelCatalog::default_pre_gpu();
    assert_eq!(catalog.schema, SCHEMA_MODELS_V1);
    assert!(!catalog.allow_live_gpu);
    assert_eq!(catalog.active_backend, ModelBackendKind::MockSynthetic);
    assert_eq!(catalog.profiles.len(), 21);
    catalog.validate().expect("default catalog valid");

    // Verify Draft / Standard / Highlight VideoShot specs
    let draft_vid = catalog
        .profile(ModelStage::VideoShot, QualityTier::Draft)
        .expect("draft video");
    assert_eq!((draft_vid.width, draft_vid.height), (480, 272));
    assert_eq!(draft_vid.overlap_frames, 15);
    assert_eq!(draft_vid.candidates_per_run, 1);

    let std_vid = catalog
        .profile(ModelStage::VideoShot, QualityTier::Standard)
        .expect("standard video");
    assert_eq!((std_vid.width, std_vid.height), (672, 384));
    assert_eq!(std_vid.overlap_frames, 17);
    assert!(std_vid.requires_4view_sheet);

    let hero_vid = catalog
        .profile(ModelStage::VideoShot, QualityTier::Highlight)
        .expect("highlight video");
    assert_eq!((hero_vid.width, hero_vid.height), (1280, 720));
    assert_eq!(hero_vid.overlap_frames, 22);
    assert_eq!(hero_vid.candidates_per_run, 3);
    assert!(hero_vid.requires_4view_sheet);
    assert!(hero_vid.requires_keyframe_approval);
    assert!(hero_vid.require_prefilter_pass);
    assert_eq!(hero_vid.workload_kind, WorkloadKind::VideoSegment);

    // Atomic save/load round-trip
    let path = dir.join(MODELS_V1_FILENAME);
    catalog.save_atomic(&path).expect("save catalog");
    let loaded = ModelCatalog::load(&path).expect("load catalog");
    assert_eq!(loaded, catalog);

    // Validation rejects missing profile, duplicate profile, wrong schema
    let mut missing = catalog.clone();
    missing.profiles.pop();
    assert!(missing.validate().is_err());

    let mut bad_schema = catalog.clone();
    bad_schema.schema = "vcue.models/v0".to_string();
    assert!(bad_schema.validate().is_err());

    let mut dup = catalog;
    dup.profiles.push(dup.profiles[0].clone());
    assert!(dup.validate().is_err());

    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn catalog_tts_and_still_providers_defaults_and_legacy_deser() {
    let cat = ModelCatalog::default_pre_gpu();
    assert_eq!((cat.catalog_version.as_deref(), cat.source_provenance.as_deref()), (Some("0.0.62"), Some("vcue-builtin-defaults")));
    let st3 = cat.tts_provider("supertonic-3").expect("supertonic-3");
    assert_eq!((st3.fx_chain.as_str(), st3.sample_rate, st3.min_vram_gib), ("god_cathedral_v1", 48_000, Some(4)));
    assert_eq!((cat.still_provider("p-image-oss").unwrap().min_vram_gib, cat.still_provider("qwen-edit").unwrap().min_vram_gib), (Some(24), Some(16)));
    assert!(cat.still_provider("ideogram-4.6").is_some() && cat.profile(ModelStage::VideoShot, QualityTier::Highlight).unwrap().preferred_resolution.as_deref() == Some("1280x720"));
    let mut legacy = serde_json::to_value(&cat).unwrap();
    for k in ["tts_providers", "still_providers", "catalog_version", "source_provenance"] { legacy.as_object_mut().unwrap().remove(k); }
    for p in legacy["profiles"].as_array_mut().unwrap() { for k in ["min_vram_gib", "quant", "preferred_resolution", "source_provenance"] { p.as_object_mut().unwrap().remove(k); } }
    let loaded: ModelCatalog = serde_json::from_value(legacy).expect("legacy deser");
    assert!(loaded.catalog_version.is_none() && loaded.tts_provider("supertonic-3").is_some() && loaded.still_provider("p-image-oss").is_some());
    assert_eq!(serde_json::from_value::<ModelCatalog>(serde_json::to_value(&cat).unwrap()).unwrap(), cat);
    assert!(VoiceFxPreset::GodCathedralV1.ffmpeg_filtergraph(48_000).unwrap().contains("aecho=") && TtsProviderKind::parse("supertonic-3").unwrap() == TtsProviderKind::Supertonic3);
}

#[test]
fn phased_batch_production_planner_and_gpu_lock() {
    let project = sample_project_multi_tier();
    let mut catalog = ModelCatalog::default_pre_gpu();

    // Phase 1: DraftPass -> l1 TTS + s2 Draft video (s1 and s3 already have takes)
    let p1 = plan_production_phase(&project, &catalog, ProductionPhase::DraftPass);
    assert!(!p1.blocked_by_gpu_lock);
    assert_eq!(p1.jobs.len(), 2);
    assert_eq!(p1.jobs[0].stage, ModelStage::TtsVoice);
    assert_eq!(p1.jobs[0].line_id.as_deref(), Some("l1"));
    assert_eq!(p1.jobs[1].stage, ModelStage::VideoShot);
    assert_eq!(p1.jobs[1].shot_id.as_deref(), Some("s2"));
    assert_eq!(p1.jobs[1].tier, QualityTier::Draft);

    // Phase 2: StandardFillPass -> l1 TTS + AudioPrefilter + sheet_noah 4-view + s1 & s2 video
    let p2 = plan_production_phase(&project, &catalog, ProductionPhase::StandardFillPass);
    assert!(!p2.blocked_by_gpu_lock);
    assert!(p2
        .jobs
        .iter()
        .any(|j| j.stage == ModelStage::TtsVoice && j.line_id.as_deref() == Some("l1")));
    assert!(p2
        .jobs
        .iter()
        .any(|j| j.stage == ModelStage::AudioPrefilter && j.line_id.as_deref() == Some("l1")));
    assert!(p2
        .jobs
        .iter()
        .any(|j| j.stage == ModelStage::CharacterSheet4View
            && j.sheet_id.as_deref() == Some("sheet_noah")));
    let std_video_shots: Vec<&str> = p2
        .jobs
        .iter()
        .filter(|j| j.stage == ModelStage::VideoShot)
        .filter_map(|j| j.shot_id.as_deref())
        .collect();
    assert_eq!(std_video_shots, vec!["s1", "s2"]);

    // Phase 3: HighlightHeroPass -> s1 only, includes 4-view sheet, keyframe gate, and 3-candidate H3 video
    let p3 = plan_production_phase(&project, &catalog, ProductionPhase::HighlightHeroPass);
    assert!(p3
        .jobs
        .iter()
        .any(|j| j.stage == ModelStage::ShotKeyframe && j.shot_id.as_deref() == Some("s1")));
    let hero_video = p3
        .jobs
        .iter()
        .find(|j| j.stage == ModelStage::VideoShot && j.shot_id.as_deref() == Some("s1"))
        .expect("highlight video job");
    assert_eq!(hero_video.tier, QualityTier::Highlight);
    assert_eq!(hero_video.candidates, 3);
    assert_eq!(p3.estimated_peak_vram_gb, 22);
    assert!(p3.warnings.iter().any(|w| w.contains("sheet_noah")));

    // Phase 4: RepairPass -> rep_1 targets s1 at Highlight tier
    let p4 = plan_production_phase(&project, &catalog, ProductionPhase::RepairPass);
    assert_eq!(p4.jobs.len(), 1);
    assert_eq!(p4.jobs[0].stage, ModelStage::VideoRepairBridge);
    assert_eq!(p4.jobs[0].shot_id.as_deref(), Some("s1"));
    assert_eq!(p4.jobs[0].tier, QualityTier::Highlight);

    // Phase 5: FinalMasterExport -> warns on missing/below-target/unapproved shots & missing audio
    let p5 = plan_production_phase(&project, &catalog, ProductionPhase::FinalMasterExport);
    assert!(p5.jobs.is_empty());
    assert!(p5.warnings.len() >= 3);

    // Enabling ComfyUiWorkflow backend while allow_live_gpu=false sets blocked_by_gpu_lock=true
    catalog.active_backend = ModelBackendKind::ComfyUiWorkflow;
    let p3_locked = plan_production_phase(&project, &catalog, ProductionPhase::HighlightHeroPass);
    assert!(p3_locked.blocked_by_gpu_lock);
    assert!(p3_locked
        .warnings
        .iter()
        .any(|w| w.contains("allow_live_gpu=false")));
}

#[test]
fn comfy_payload_builder_is_deterministic_and_gpu_ticket_enforces_safety_guards() {
    let _policy_guard = PolicyGuard::lock();
    let mut catalog = ModelCatalog::default_pre_gpu();
    let dispatcher = sample_cluster();
    let profile = catalog
        .profile(ModelStage::VideoShot, QualityTier::Highlight)
        .expect("highlight profile");

    let req = ComfyUiPayloadRequest {
        shot_id: Some("s1".to_string()),
        prompt: "Noah looking up at clearing sky, photorealistic".to_string(),
        negative_prompt: vec!["저고리".to_string(), "modern clothing".to_string()],
        seed: 777,
        frame_count: 96,
        inputs: vec![fref("sheets/noah_front.png", "sha_nf")],
    };

    let p_a = ComfyUiPayloadBuilder::build_payload(profile, &req).expect("payload A");
    let p_b = ComfyUiPayloadBuilder::build_payload(profile, &req).expect("payload B");
    assert_eq!(p_a, p_b);
    assert_eq!(p_a["1"]["class_type"], "CheckpointLoaderSimple");
    assert_eq!(p_a["1"]["inputs"]["ckpt_name"], profile.model_id);
    assert_eq!(p_a["2"]["inputs"]["text"], req.prompt);
    assert_eq!(p_a["3"]["inputs"]["text"], "저고리, modern clothing");
    assert_eq!(p_a["4"]["inputs"]["width"], 1280);
    assert_eq!(p_a["4"]["inputs"]["height"], 720);
    assert_eq!(p_a["4"]["inputs"]["batch_size"], 96);
    assert_eq!(p_a["6"]["inputs"]["seed"], 777);
    assert_eq!(p_a["6"]["inputs"]["steps"], 36);
    assert_eq!(p_a["8"]["class_type"], "CreateVideo");
    assert_eq!(p_a["8"]["inputs"]["fps"], 24);
    assert_eq!(p_a["9"]["class_type"], "SaveVideo");

    // Ticket in pre-GPU mode (allow_live_gpu == false):
    // 1) Dry-run ticket succeeds and resolves an allowed video GPU (never gpu7, never allow=false)
    let dry_ticket = prepare_gpu_job_ticket(
        &catalog,
        &dispatcher,
        ModelStage::VideoShot,
        QualityTier::Highlight,
        &req,
        None,
        None,
        false,
    )
    .expect("dry-run ticket");
    assert_eq!(dry_ticket.mode, GpuTicketMode::DryRunQueued);
    assert!(!dry_ticket.live_submission_allowed);
    assert_eq!(dry_ticket.target_endpoint.gpu_key, "reserved-llm:gpu1");
    assert_eq!(dry_ticket.payload_sha256.len(), 64);

    // 2) Live submit request is STRICTLY REFUSED when allow_live_gpu == false
    let err_live = prepare_gpu_job_ticket(
        &catalog,
        &dispatcher,
        ModelStage::VideoShot,
        QualityTier::Highlight,
        &req,
        None,
        None,
        true,
    )
    .expect_err("must refuse live submit while allow_live_gpu=false");
    assert!(matches!(err_live, JobError::ServerRefused(_)));

    // 3) Explicitly requesting reserved-llm:gpu7 is ALWAYS REFUSED (even if allow_live_gpu=true)
    catalog.allow_live_gpu = true;
    let err_gpu7 = prepare_gpu_job_ticket(
        &catalog,
        &dispatcher,
        ModelStage::VideoShot,
        QualityTier::Highlight,
        &req,
        Some("reserved-llm"),
        Some(7),
        true,
    )
    .expect_err("must refuse reserved-llm:gpu7");
    assert!(matches!(err_gpu7, JobError::ServerRefused(_)));

    // 4) Explicitly requesting allow=false slot reserved-llm:gpu2 is REFUSED
    let err_gpu2 = prepare_gpu_job_ticket(
        &catalog,
        &dispatcher,
        ModelStage::VideoShot,
        QualityTier::Highlight,
        &req,
        Some("reserved-llm"),
        Some(2),
        true,
    )
    .expect_err("must refuse allow=false slot");
    assert!(matches!(err_gpu2, JobError::ServerRefused(_)));

    // 5) Without local reserved GPU policy, live ticket MUST fail-closed; with policy, ReadyForLiveSubmit
    let tmp_pol = temp_dir("ticket_policy");
    std::env::remove_var(vcue_model::ENV_VCUE_RESERVED_GPUS);
    std::env::set_var(vcue_model::ENV_VCUE_GPU_POLICY_PATH, tmp_pol.join("none.json"));
    let err_fc = prepare_gpu_job_ticket(
        &catalog, &dispatcher, ModelStage::TtsVoice, QualityTier::Standard, &req, None, None, true,
    ).expect_err("unconfigured policy must fail-closed on live ticket");
    assert!(matches!(err_fc, JobError::ServerRefused(ref m) if m.contains("fail-closed")));

    let policy_file = tmp_pol.join("gpu_policy.json");
    fs::write(&policy_file, r#"{"reserved_gpus":["private-llm:gpu7"]}"#).unwrap();
    std::env::set_var(vcue_model::ENV_VCUE_GPU_POLICY_PATH, &policy_file);
    let ready_ticket = prepare_gpu_job_ticket(
        &catalog, &dispatcher, ModelStage::TtsVoice, QualityTier::Standard, &req, None, None, true,
    ).expect("ready audio ticket");
    assert_eq!(ready_ticket.mode, GpuTicketMode::ReadyForLiveSubmit);
    assert!(ready_ticket.live_submission_allowed);
    assert_eq!(ready_ticket.target_endpoint.gpu_key, "reserved-llm:gpu0");
    let _ = fs::remove_dir_all(&tmp_pol);
}

#[test]
fn local_file_drop_resolver_scans_exact_shot_stage_tier_prefix() {
    let dir = temp_dir("drop");
    let resolver = LocalFileDropResolver::new(&dir);

    fs::write(dir.join("s1_video_shot_draft.mp4"), b"draft-v1").unwrap();
    fs::write(dir.join("s1_video_shot_draft_cand2.mp4"), b"draft-v2").unwrap();
    fs::write(dir.join("s1_video_shot_highlight.mp4"), b"hero-v1").unwrap();
    fs::write(dir.join("s10_video_shot_draft.mp4"), b"other-shot").unwrap();
    fs::write(dir.join(".s1_video_shot_draft.tmp"), b"hidden").unwrap();

    let matches = resolver
        .find_matches("s1", ModelStage::VideoShot, QualityTier::Draft)
        .expect("find matches");
    assert_eq!(matches.len(), 2);
    assert_eq!(matches[0].file_name, "s1_video_shot_draft.mp4");
    assert_eq!(matches[0].sha256, sha256_bytes(b"draft-v1"));
    assert_eq!(matches[1].file_name, "s1_video_shot_draft_cand2.mp4");
    assert_eq!(matches[1].sha256, sha256_bytes(b"draft-v2"));

    let latest = resolver
        .resolve_latest("s1", ModelStage::VideoShot, QualityTier::Draft)
        .expect("resolve latest")
        .expect("some latest");
    assert_eq!(latest.file_name, "s1_video_shot_draft_cand2.mp4");

    let all_s1 = resolver.scan_all_for_shot("s1").expect("scan all");
    assert_eq!(all_s1.len(), 3);

    // Non-existent drop dir returns empty cleanly
    let empty_resolver = LocalFileDropResolver::new(dir.join("nonexistent"));
    assert!(empty_resolver
        .find_matches("s1", ModelStage::VideoShot, QualityTier::Draft)
        .unwrap()
        .is_empty());

    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn p1_7_job_manager_live_gpu_double_lock_and_forbidden_endpoint_guards() {
    let _policy_guard = PolicyGuard::lock();
    use serde_json::json;

    let sample_req = || {
        JobRequest::new(
            JobWant {
                kind: "still".to_string(),
                segment_id: "seg_guard_01".to_string(),
                size: [512, 288],
                frames: 1,
                mode: "keyframe".to_string(),
                seed: 42,
            },
            json!({"node": "guard_test", "seed": 42}),
        )
    };

    let safe_ep = ResolvedEndpoint {
        node_id: "reserved-llm".to_string(),
        gpu_index: 1,
        gpu_key: "reserved-llm:gpu1".to_string(),
        role: GpuRole::VideoSegment,
        url: "http://127.0.0.1:19999".to_string(),
        via: "ssh_tunnel".to_string(),
    };

    // 1. Default JobManager::new has allow_live_gpu == false and REFUSES submit_all!
    let dir_default = temp_dir("p1_7_default");
    let mgr_default = JobManager::new(&dir_default, safe_ep.clone()).expect("new manager");
    assert!(!mgr_default.allow_live_gpu());
    let err_default = mgr_default
        .submit_all(&[sample_req()])
        .expect_err("default JobManager must refuse submit_all");
    assert!(
        matches!(err_default, JobError::ServerRefused(ref msg) if msg.contains("allow_live_gpu=false")),
        "expected ServerRefused with allow_live_gpu=false, got {err_default:?}"
    );
    assert!(
        !dir_default.join("jobs").exists(),
        "blocked submission must not write job files"
    );

    // 2. Even with with_allow_live_gpu(true), <store_root>/vcue_models.json with allow_live_gpu=false REFUSES!
    let dir_catalog = temp_dir("p1_7_catalog_lock");
    let locked_catalog = ModelCatalog::default_pre_gpu();
    assert!(!locked_catalog.allow_live_gpu);
    locked_catalog
        .save_atomic(dir_catalog.join(MODELS_V1_FILENAME))
        .expect("save locked vcue_models.json");
    let mgr_toggled = JobManager::new(&dir_catalog, safe_ep.clone())
        .expect("new manager")
        .with_allow_live_gpu(true);
    assert!(mgr_toggled.allow_live_gpu());
    let err_catalog = mgr_toggled
        .submit_all(&[sample_req()])
        .expect_err("vcue_models.json allow_live_gpu=false must override toggle");
    assert!(
        matches!(err_catalog, JobError::ServerRefused(ref msg) if msg.contains("allow_live_gpu=false")),
        "expected ServerRefused from vcue_models.json lock, got {err_catalog:?}"
    );

    // 3. Even with with_allow_live_gpu(true) and NO lock file (or unlocked catalog), 127.0.0.1:18191 is ALWAYS refused!
    let dir_18191 = temp_dir("p1_7_18191");
    let mut unlocked_catalog = ModelCatalog::default_pre_gpu();
    unlocked_catalog.allow_live_gpu = true;
    unlocked_catalog
        .save_atomic(dir_18191.join(MODELS_V1_FILENAME))
        .expect("save unlocked catalog");
    for forbidden_url in [
        "http://127.0.0.1:18191",
        "http://localhost:18191",
        "http://127.0.0.1:18191/prompt",
    ] {
        let ep_18191 = ResolvedEndpoint {
            node_id: "local_a6000".to_string(),
            gpu_index: 0,
            gpu_key: "local_a6000:gpu0".to_string(),
            role: GpuRole::General,
            url: forbidden_url.to_string(),
            via: "direct".to_string(),
        };
        let mgr_18191 = JobManager::new(&dir_18191, ep_18191)
            .expect("new 18191 manager")
            .with_allow_live_gpu(true);
        let err = mgr_18191
            .submit_all(&[sample_req()])
            .expect_err("127.0.0.1:18191 must ALWAYS be refused");
        assert!(
            matches!(err, JobError::ServerRefused(ref msg) if msg.contains("18191")),
            "expected ServerRefused for {forbidden_url}, got {err:?}"
        );
    }

    // 4. Even with with_allow_live_gpu(true) and unlocked catalog, reserved-llm:gpu7 and ReservedLlm are ALWAYS refused!
    let ep_gpu7 = ResolvedEndpoint {
        node_id: "reserved-llm".to_string(),
        gpu_index: 7,
        gpu_key: "reserved-llm:gpu7".to_string(),
        role: GpuRole::VideoSegment,
        url: "http://127.0.0.1:19997".to_string(),
        via: "ssh_tunnel".to_string(),
    };
    let mgr_gpu7 = JobManager::new(&dir_18191, ep_gpu7)
        .expect("new gpu7 manager")
        .with_allow_live_gpu(true);
    let err_gpu7 = mgr_gpu7
        .submit_all(&[sample_req()])
        .expect_err("reserved-llm:gpu7 must ALWAYS be refused");
    assert!(
        matches!(err_gpu7, JobError::ServerRefused(ref msg) if msg.contains("reserved-llm:gpu7")),
        "expected ServerRefused for reserved-llm:gpu7, got {err_gpu7:?}"
    );

    let ep_reserved_role = ResolvedEndpoint {
        node_id: "other-node".to_string(),
        gpu_index: 0,
        gpu_key: "other-node:gpu0".to_string(),
        role: GpuRole::ReservedLlm,
        url: "http://127.0.0.1:19996".to_string(),
        via: "ssh_tunnel".to_string(),
    };
    let mgr_reserved = JobManager::new(&dir_18191, ep_reserved_role)
        .expect("new reserved role manager")
        .with_allow_live_gpu(true);
    let err_reserved = mgr_reserved
        .submit_all(&[sample_req()])
        .expect_err("ReservedLlm role must ALWAYS be refused");
    assert!(matches!(err_reserved, JobError::ServerRefused(_)));

    let _ = fs::remove_dir_all(&dir_default);
    let _ = fs::remove_dir_all(&dir_catalog);
    let _ = fs::remove_dir_all(&dir_18191);
}

#[test]
fn p1_6_all_loopback_and_local_addresses_on_18191_unconditionally_refused() {
    let _policy_guard = PolicyGuard::lock();
    use serde_json::json;

    let sample_req = || {
        JobRequest::new(
            JobWant {
                kind: "still".to_string(),
                segment_id: "seg_r5_guard".to_string(),
                size: [512, 288],
                frames: 1,
                mode: "keyframe".to_string(),
                seed: 7,
            },
            json!({"node": "r5_guard_test", "seed": 7}),
        )
    };

    // Direct URL helper assertions (including scheme-less, https, trailing dot, subdomain, shorthand)
    for forbidden in [
        "127.0.0.1:18191",
        "127.0.0.2:18191",
        "127.255.255.1:18191",
        "0.0.0.0:18191",
        "0:18191",
        "localhost:18191",
        "localhost.:18191",
        "sub.localhost:18191",
        "[::1]:18191",
        "[::]:18191",
        "[::ffff:127.0.0.1]:18191",
        "[::ffff:127.42.0.1]:18191",
        "[::ffff:0.0.0.0]:18191",
        "https://127.0.0.2:18191/prompt?x=1#frag",
        "http://LOCALHOST.:18191/queue",
    ] {
        assert!(
            is_forbidden_local_comfyui_url(forbidden),
            "expected forbidden URL: {forbidden}"
        );
    }

    // Non-18191 local ports and non-local hosts on 18191 are NOT blocked by the :18191 local guard
    for allowed in [
        "http://127.0.0.1:19999",
        "http://[::1]:19999",
        "http://localhost:8188",
        "http://10.0.0.10:18191",
        "http://192.168.1.5:18191",
    ] {
        assert!(!is_forbidden_local_comfyui_url(allowed), "expected allowed URL: {allowed}");
    }

    // End-to-end JobManager::submit_all refusal even with allow_live_gpu=true + unlocked catalog
    let dir = temp_dir("p1_6_loopback_18191");
    let mut unlocked = ModelCatalog::default_pre_gpu();
    unlocked.allow_live_gpu = true;
    unlocked.save_atomic(dir.join(MODELS_V1_FILENAME)).expect("save unlocked catalog");

    for url in [
        "http://127.0.0.2:18191",
        "http://127.255.255.1:18191",
        "http://0.0.0.0:18191",
        "http://0:18191",
        "http://localhost:18191",
        "http://localhost.:18191",
        "http://foo.localhost:18191",
        "http://[::1]:18191",
        "http://[::]:18191",
        "http://[::ffff:127.0.0.1]:18191",
    ] {
        let ep = ResolvedEndpoint {
            node_id: "local_a6000".to_string(),
            gpu_index: 0,
            gpu_key: "local_a6000:gpu0".to_string(),
            role: GpuRole::General,
            url: url.to_string(),
            via: "direct".to_string(),
        };
        let mgr = JobManager::new(&dir, ep)
            .unwrap_or_else(|e| panic!("JobManager::new failed for {url}: {e}"))
            .with_allow_live_gpu(true);
        let err = mgr.submit_all(&[sample_req()]).expect_err(&format!("submit_all must refuse {url}"));
        assert!(
            matches!(err, JobError::ServerRefused(ref msg) if msg.contains("18191")),
            "expected ServerRefused for {url}, got {err:?}"
        );
    }

    let _ = fs::remove_dir_all(&dir);
}
