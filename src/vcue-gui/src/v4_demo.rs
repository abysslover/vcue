//! Empty project constructors and explicit `--demo` Korean v0.0.4 sample data.
//! Never used implicitly when a real workspace fails to load.

use crate::state::ClusterJobView;
use vcue_model::{
    sha256_bytes, BgmRegion, Chapter, ComputeClusterConfig, ComputeNode, FileRef, FourViews,
    GpuRole, GpuSlot, Line, ProjectHistoryV4, ProjectV4, QualityTier, Recipe, Repair, RepairAfter,
    Sheet, Shot, ShotAnchor, ShotLineRef, Take, TakeOrigin, SCHEMA_CLUSTER, SCHEMA_PROJECT_V4,
};

fn fref(path: &str, sha: &str) -> FileRef {
    FileRef {
        path: path.to_string(),
        sha256: sha.to_string(),
    }
}

pub(crate) fn empty_project() -> ProjectV4 {
    ProjectV4 {
        schema: SCHEMA_PROJECT_V4.to_string(),
        chapter: Chapter {
            schema: SCHEMA_PROJECT_V4.to_string(),
            id: String::new(),
            title: String::new(),
            fps: 24,
            width: 1344,
            height: 768,
            shot_ids: Vec::new(),
            bgm_regions: Vec::new(),
        },
        lines: Vec::new(),
        shots: Vec::new(),
        takes: Vec::new(),
        repairs: Vec::new(),
        sheets: Vec::new(),
        sets: Vec::new(),
    }
}

pub(crate) fn empty_cluster() -> ComputeClusterConfig {
    ComputeClusterConfig {
        schema: SCHEMA_CLUSTER.to_string(),
        default_node: String::new(),
        nodes: Vec::new(),
        never_gpus: Vec::new(),
    }
}

pub(crate) fn demo_cluster() -> ComputeClusterConfig {
    ComputeClusterConfig {
        schema: SCHEMA_CLUSTER.to_string(),
        default_node: "reserved-llm".to_string(),
        never_gpus: vec!["reserved-llm:gpu7".to_string()],
        nodes: vec![
            ComputeNode {
                id: "mac-studio".to_string(),
                host: "10.0.0.10".to_string(),
                via: "local".to_string(),
                allow: true,
                why_not: None,
                gpus: vec![GpuSlot {
                    index: 0,
                    name: "M2 Ultra 192GB".to_string(),
                    vram_gb: 192,
                    role: GpuRole::AudioLipsync,
                    allow: true,
                    port: Some(8188),
                }],
            },
            ComputeNode {
                id: "reserved-llm".to_string(),
                host: "10.0.0.21".to_string(),
                via: "ssh".to_string(),
                allow: true,
                why_not: None,
                gpus: vec![
                    GpuSlot {
                        index: 2,
                        name: "RTX 5090 32GB".to_string(),
                        vram_gb: 32,
                        role: GpuRole::VideoSegment,
                        allow: true,
                        port: Some(8188),
                    },
                    GpuSlot {
                        index: 7,
                        name: "RTX 5090 32GB".to_string(),
                        vram_gb: 32,
                        role: GpuRole::ReservedLlm,
                        allow: false,
                        port: None,
                    },
                ],
            },
        ],
    }
}

pub(crate) fn demo_jobs() -> Vec<ClusterJobView> {
    vec![
        ClusterJobView {
            id: "job-demo-h3-01".to_string(),
            node_id: "reserved-llm".to_string(),
            gpu_index: 2,
            kind: "repair_bridge".to_string(),
            segment_id: "s2".to_string(),
            state: "done".to_string(),
            error: None,
        },
        ClusterJobView {
            id: "job-demo-tts-02".to_string(),
            node_id: "mac-studio".to_string(),
            gpu_index: 0,
            kind: "tts_voice".to_string(),
            segment_id: "s4".to_string(),
            state: "planned".to_string(),
            error: None,
        },
    ]
}

/// Explicit `--demo` Korean Genesis Ch09 sample project exercising all 5 workflow tabs:
/// - 4 shots (`a1.01`, `a2.02`, `a4.03a` silence gap, `a5.01`)
/// - Locked `(노아 + 노년 + 거친 아마포 겉옷)` sheet and unlocked `(셈 + 장년 + 양모 어깨망토)` sheet
/// - BGM regions with explicit silence gap across `a4.03a`
/// - Active `KeepAfter` repair on `s2` with base take and candidate A ready for seam-loop review
pub(crate) fn demo_project() -> ProjectV4 {
    let l1_audio = fref("audio/l1_noah_blessing.wav", "demo_sha_l1_v1");
    let l2_audio = fref("audio/l2_rainbow_covenant.wav", "demo_sha_l2_v1");
    let l3_audio = fref("audio/l3_dawn_promise.wav", "demo_sha_l3_v1");

    let noah_front = fref("sheets/noah_elder_front.png", "demo_sha_noah_front_v1");
    let noah_left = fref("sheets/noah_elder_left.png", "demo_sha_noah_left_v1");
    let noah_right = fref("sheets/noah_elder_right.png", "demo_sha_noah_right_v1");
    let noah_back = fref("sheets/noah_elder_back.png", "demo_sha_noah_back_v1");

    let shem_front = fref("sheets/shem_adult_front.png", "demo_sha_shem_front_v1");
    let shem_back = fref("sheets/shem_adult_back.png", "demo_sha_shem_back_v1");

    let bgm_dawn = fref("bgm/covenant_dawn.wav", "demo_sha_bgm_dawn");

    ProjectV4 {
        schema: SCHEMA_PROJECT_V4.to_string(),
        chapter: Chapter {
            schema: SCHEMA_PROJECT_V4.to_string(),
            id: "gen_09".to_string(),
            title: "창세기 9장 - 무지개 언약".to_string(),
            fps: 24,
            width: 1344,
            height: 768,
            shot_ids: vec![
                "s1".to_string(),
                "s2".to_string(),
                "s3".to_string(),
                "s4".to_string(),
            ],
            bgm_regions: vec![
                BgmRegion {
                    id: "bgm_opening".to_string(),
                    audio: bgm_dawn.clone(),
                    start: ShotAnchor {
                        shot_id: "s1".to_string(),
                        offset_frames: 0,
                    },
                    end: ShotAnchor {
                        shot_id: "s2".to_string(),
                        offset_frames: 112,
                    },
                    source_in_ms: 0,
                    gain_db: -4.5,
                    duck_db: -6.0,
                    fade_in_ms: 600,
                    fade_out_ms: 900,
                },
                BgmRegion {
                    id: "bgm_ending".to_string(),
                    audio: bgm_dawn,
                    start: ShotAnchor {
                        shot_id: "s4".to_string(),
                        offset_frames: 6,
                    },
                    end: ShotAnchor {
                        shot_id: "s4".to_string(),
                        offset_frames: 96,
                    },
                    source_in_ms: 12000,
                    gain_db: -5.0,
                    duck_db: -6.5,
                    fade_in_ms: 800,
                    fade_out_ms: 1200,
                },
            ],
        },
        lines: vec![
            Line {
                id: "l1".to_string(),
                speaker: "해설".to_string(),
                text: "하나님이 노아와 그 아들들에게 복을 주시며 그들에게 이르시되".to_string(),
                tts_text: Some("하나님이 노아와 그 아들들에게, 복을 주시며, 그들에게 이르시되".to_string()),
                voice_id: "vc_narrator_ko".to_string(),
                audio: Some(l1_audio.clone()),
                audio_text_sha256: Some(sha256_bytes(
                    "하나님이 노아와 그 아들들에게 복을 주시며 그들에게 이르시되".as_bytes(),
                )),
            },
            Line {
                id: "l2".to_string(),
                speaker: "노아".to_string(),
                text: "무지개가 구름 사이에 있으리니 영원한 언약을 기억하리라".to_string(),
                tts_text: Some("무지개가 구름 사이에 있으리니, 영원한 언약을 기억하리라".to_string()),
                voice_id: "vc_noah_elder".to_string(),
                audio: Some(l2_audio.clone()),
                audio_text_sha256: Some(sha256_bytes(
                    "무지개가 구름 사이에 있으리니 영원한 언약을 기억하리라".as_bytes(),
                )),
            },
            Line {
                id: "l3".to_string(),
                speaker: "해설".to_string(),
                text: "셈과 야벳이 겉옷을 가져다가 뒷걸음쳐 들어가 덮었더라".to_string(),
                tts_text: None,
                voice_id: "vc_narrator_ko".to_string(),
                audio: Some(l3_audio.clone()),
                audio_text_sha256: Some(sha256_bytes(
                    "셈과 야벳이 겉옷을 가져다가 뒷걸음쳐 들어가 덮었더라".as_bytes(),
                )),
            },
        ],
        shots: vec![
            Shot {
                id: "s1".to_string(),
                title: "a1.01 방주에서 내림".to_string(),
                direction: "비 갠 아라랏 언덕, 젖은 대지 위로 걸어 나오는 노아와 가족 원경".to_string(),
                duration_frames: 96,
                quality_tier: QualityTier::Standard,
                lines: vec![ShotLineRef {
                    line_id: "l1".to_string(),
                    offset_frames: 6,
                }],
                sheet_ids: vec!["sheet_noah_elder".to_string()],
                selected_take_id: Some("t1_base".to_string()),
                approved_take_id: Some("t1_base".to_string()),
                blocking: None,
            },
            Shot {
                id: "s2".to_string(),
                title: "a2.02 언약의 무지개".to_string(),
                direction: "하늘의 무지개를 올려다보는 노아 미디엄 샷, 40~68f 손 떨림 복구 대상".to_string(),
                duration_frames: 120,
                quality_tier: QualityTier::Highlight,
                lines: vec![ShotLineRef {
                    line_id: "l2".to_string(),
                    offset_frames: 10,
                }],
                sheet_ids: vec!["sheet_noah_elder".to_string()],
                selected_take_id: Some("t2_base".to_string()),
                approved_take_id: None,
                blocking: None,
            },
            Shot {
                id: "s3".to_string(),
                title: "a4.03a 뒷걸음질 정적".to_string(),
                direction: "셈과 야벳이 겉옷을 어깨에 메고 뒷걸음질로 들어가는 무음 정적 장면".to_string(),
                duration_frames: 96,
                quality_tier: QualityTier::Draft,
                lines: vec![],
                sheet_ids: vec!["sheet_shem_adult".to_string()],
                selected_take_id: Some("t3_base".to_string()),
                approved_take_id: Some("t3_base".to_string()),
                blocking: None,
            },
            Shot {
                id: "s4".to_string(),
                title: "a5.01 새벽 언약".to_string(),
                direction: "고요한 새벽 빛 아래 펼쳐진 언덕과 가족의 실루엣 마무리".to_string(),
                duration_frames: 96,
                quality_tier: QualityTier::Standard,
                lines: vec![ShotLineRef {
                    line_id: "l3".to_string(),
                    offset_frames: 12,
                }],
                sheet_ids: vec![
                    "sheet_noah_elder".to_string(),
                    "sheet_shem_adult".to_string(),
                ],
                selected_take_id: Some("t4_base".to_string()),
                approved_take_id: Some("t4_base".to_string()),
                blocking: None,
            },
        ],
        takes: vec![
            Take {
                id: "t1_base".to_string(),
                shot_id: "s1".to_string(),
                origin: TakeOrigin::Generated,
                quality_tier: Some(QualityTier::Standard),
                video: fref("takes/t1_base.mp4", "demo_sha_t1"),
                in_frame: 0,
                frame_count: 96,
                parent_take_id: None,
                repair_id: None,
                recipe: Some(Recipe {
                    engine: "h3_22f".to_string(),
                    workflow_sha: "wf_h3_22f_v4".to_string(),
                    prompt: "Noah walking down wet rocky ridge after flood".to_string(),
                    seed: 1001,
                    inputs: vec![
                        l1_audio,
                        noah_front.clone(),
                        noah_left.clone(),
                        noah_right.clone(),
                        noah_back.clone(),
                    ],
                }),
            },
            Take {
                id: "t2_base".to_string(),
                shot_id: "s2".to_string(),
                origin: TakeOrigin::Generated,
                quality_tier: Some(QualityTier::Draft),
                video: fref("takes/t2_base.mp4", "demo_sha_t2_base"),
                in_frame: 0,
                frame_count: 120,
                parent_take_id: None,
                repair_id: None,
                recipe: Some(Recipe {
                    engine: "h3_22f".to_string(),
                    workflow_sha: "wf_h3_22f_v4".to_string(),
                    prompt: "Elder Noah looking up toward rainbow in clearing rain".to_string(),
                    seed: 2042,
                    inputs: vec![
                        l2_audio.clone(),
                        noah_front.clone(),
                        noah_left.clone(),
                        noah_right.clone(),
                        noah_back.clone(),
                    ],
                }),
            },
            Take {
                id: "t2_cand_a".to_string(),
                shot_id: "s2".to_string(),
                origin: TakeOrigin::Repaired,
                quality_tier: Some(QualityTier::Standard),
                video: fref("takes/t2_cand_a.mp4", "demo_sha_t2_cand_a"),
                in_frame: 0,
                frame_count: 120,
                parent_take_id: Some("t2_base".to_string()),
                repair_id: Some("rep_s2_01".to_string()),
                recipe: Some(Recipe {
                    engine: "wan_flf2v".to_string(),
                    workflow_sha: "wf_bridge_keep_after".to_string(),
                    prompt: "Steady hand gesture under rainbow light".to_string(),
                    seed: 2099,
                    inputs: vec![
                        l2_audio,
                        noah_front.clone(),
                        noah_left.clone(),
                        noah_right.clone(),
                        noah_back.clone(),
                    ],
                }),
            },
            Take {
                id: "t3_base".to_string(),
                shot_id: "s3".to_string(),
                origin: TakeOrigin::Generated,
                quality_tier: Some(QualityTier::Draft),
                video: fref("takes/t3_base.mp4", "demo_sha_t3"),
                in_frame: 0,
                frame_count: 96,
                parent_take_id: None,
                repair_id: None,
                recipe: Some(Recipe {
                    engine: "h3_22f".to_string(),
                    workflow_sha: "wf_h3_22f_v4".to_string(),
                    prompt: "Shem walking backward carrying woven cloak in silence".to_string(),
                    seed: 3011,
                    inputs: vec![shem_front.clone(), shem_back.clone()],
                }),
            },
            Take {
                id: "t4_base".to_string(),
                shot_id: "s4".to_string(),
                origin: TakeOrigin::Generated,
                quality_tier: Some(QualityTier::Standard),
                video: fref("takes/t4_base.mp4", "demo_sha_t4"),
                in_frame: 0,
                frame_count: 96,
                parent_take_id: None,
                repair_id: None,
                recipe: Some(Recipe {
                    engine: "h3_22f".to_string(),
                    workflow_sha: "wf_h3_22f_v4".to_string(),
                    prompt: "Dawn light across quiet valley".to_string(),
                    seed: 4008,
                    inputs: vec![
                        l3_audio,
                        noah_front.clone(),
                        noah_left.clone(),
                        noah_right.clone(),
                        noah_back.clone(),
                        shem_front.clone(),
                        shem_back.clone(),
                    ],
                }),
            },
        ],
        repairs: vec![Repair {
            id: "rep_s2_01".to_string(),
            base_take_id: "t2_base".to_string(),
            defect: [40, 68],
            before_frame: 32,
            after: RepairAfter::KeepAfter { frame: 84 },
            instruction: "40~68f 손가락 흔들림 구간만 자연스럽게 복구".to_string(),
            candidate_take_ids: vec!["t2_cand_a".to_string()],
            chosen_take_id: None,
        }],
        sheets: vec![
            Sheet {
                id: "sheet_noah_elder".to_string(),
                character_id: "노아".to_string(),
                age: "노년".to_string(),
                outfit: "거친 아마포 겉옷".to_string(),
                views: FourViews {
                    front: Some(noah_front),
                    left: Some(noah_left),
                    right: Some(noah_right),
                    back: Some(noah_back),
                },
                forbid: vec![
                    "한복".to_string(),
                    "기와".to_string(),
                    "유리".to_string(),
                    "철물".to_string(),
                ],
                locked: true,
            },
            Sheet {
                id: "sheet_shem_adult".to_string(),
                character_id: "셈".to_string(),
                age: "장년".to_string(),
                outfit: "양모 어깨망토".to_string(),
                views: FourViews {
                    front: Some(shem_front),
                    left: None,
                    right: None,
                    back: Some(shem_back),
                },
                forbid: vec!["저고리".to_string(), "유목 천막".to_string()],
                locked: false,
            },
        ],
        sets: Vec::new(),
    }
}

pub(crate) fn demo_history() -> ProjectHistoryV4 {
    let mut h = ProjectHistoryV4::new();
    h.selected_shot_id = Some("s2".to_string());
    h.playhead_frame = 48;
    h.active_repair_id = Some("rep_s2_01".to_string());
    h
}
