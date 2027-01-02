//! Workspace I/O, demo constructors, audio synthesis, non-clobbering file import, and
//! path/prefs helper functions for `WebStudioState`.

use crate::state::{LineAudioMeta, WebJobView};
use serde_json::Value;
use std::collections::BTreeMap;
use std::f32::consts::TAU;
use std::fs;
use std::path::{Path, PathBuf};
use vcue_audio::prefilter::{
    AudioPrefilterEvaluator, AudioPrefilterThresholds, DspBaselineEvaluator, PrefilterTargetKind,
    PrefilterTier,
};
use vcue_audio::wav::{read_wav_header, write_wav_file, WavAudio, WavFormat};
use vcue_gui_primitives::i18n::{I18n, DEFAULT_LANG};
use vcue_gui_primitives::prefs::{
    should_record_recent_path as prefs_should_record_recent_path,
    should_use_user_prefs as prefs_should_use_user_prefs, UserPrefs,
};
use vcue_job::{ModelCatalog, MODELS_V1_FILENAME};
use vcue_model::{
    sha256_bytes, sha256_file, Chapter, ComputeClusterConfig, ComputeNode, FourViews, GpuRole,
    GpuSlot, Line, ProjectHistoryV4, ProjectV4, QualityTier, Sheet, Shot, ShotLineRef,
    PROJECT_V4_FILENAME, SCHEMA_CLUSTER, SCHEMA_PROJECT_V4,
};
use vcue_splice::SynthTierStyle;

pub(crate) fn should_use_user_prefs() -> bool {
    prefs_should_use_user_prefs()
}

pub(crate) fn should_record_recent_path(dir: &Path) -> bool {
    prefs_should_record_recent_path(dir)
}

pub(crate) fn init_i18n_and_prefs(dir: &Path, lang_override: Option<&str>) -> (I18n, UserPrefs) {
    let prefs = if should_use_user_prefs() {
        UserPrefs::load()
    } else {
        UserPrefs::default()
    };
    let env_lang = std::env::var("VCUE_LANG")
        .ok()
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty());
    let override_lang = lang_override
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty());
    let initial_lang = override_lang
        .or(env_lang)
        .or_else(|| {
            if should_use_user_prefs() && !prefs.lang.trim().is_empty() {
                Some(prefs.lang.clone())
            } else {
                None
            }
        })
        .unwrap_or_else(|| DEFAULT_LANG.to_string());

    let i18n = I18n::new(&initial_lang, &[dir]);
    (i18n, prefs)
}

pub fn empty_project() -> ProjectV4 {
    ProjectV4 {
        schema: SCHEMA_PROJECT_V4.to_string(),
        chapter: Chapter {
            schema: SCHEMA_PROJECT_V4.to_string(),
            id: String::new(),
            title: String::new(),
            fps: 24,
            width: 1280,
            height: 720,
            shot_ids: Vec::new(),
            bgm_regions: Vec::new(),
            bgm_candidates: Vec::new(),
            selected_bgm_candidate_id: None,
            script: Vec::new(),
            bgm_mix: None,
            bgm_dips: Vec::new(),
        },
        lines: Vec::new(),
        shots: Vec::new(),
        takes: Vec::new(),
        repairs: Vec::new(),
        sheets: Vec::new(),
        sets: Vec::new(),
        objects: Vec::new(),
    }
}

pub fn empty_cluster() -> ComputeClusterConfig {
    ComputeClusterConfig {
        schema: SCHEMA_CLUSTER.to_string(),
        default_node: String::new(),
        nodes: Vec::new(),
        never_gpus: Vec::new(),
    }
}

pub fn demo_cluster() -> ComputeClusterConfig {
    ComputeClusterConfig {
        schema: SCHEMA_CLUSTER.to_string(),
        default_node: "local-studio".to_string(),
        never_gpus: vec!["reserved-llm:gpu7".to_string()],
        nodes: vec![ComputeNode {
            id: "local-studio".to_string(),
            host: "127.0.0.1".to_string(),
            via: "local".to_string(),
            allow: true,
            why_not: None,
            gpus: vec![GpuSlot {
                index: 0,
                name: "Demo Studio GPU".to_string(),
                vram_gb: 32,
                role: GpuRole::VideoSegment,
                allow: true,
                port: Some(8188),
            }],
        }],
    }
}

pub fn demo_project() -> ProjectV4 {
    ProjectV4 {
        schema: SCHEMA_PROJECT_V4.to_string(),
        chapter: Chapter {
            schema: SCHEMA_PROJECT_V4.to_string(),
            id: "demo_ch09".to_string(),
            title: "Genesis Chapter 9 - Rainbow Covenant (Demo)".to_string(),
            fps: 24,
            width: 1280,
            height: 720,
            shot_ids: vec!["shot_01".to_string(), "shot_02".to_string()],
            bgm_regions: Vec::new(),
            bgm_candidates: Vec::new(),
            selected_bgm_candidate_id: None,
            script: Vec::new(),
            bgm_mix: None,
            bgm_dips: Vec::new(),
        },
        lines: vec![
            Line {
                id: "line_01".to_string(),
                speaker: "Narrator".to_string(),
                text: "Be fruitful, and multiply, and replenish the earth.".to_string(),
                tts_text: None,
                voice_id: "voice_narrator".to_string(),
                audio: None,
                audio_text_sha256: None,
                subtitle_only: false,
            },
            Line {
                id: "line_02".to_string(),
                speaker: "Noah".to_string(),
                text: "Never forget that rainbow in the clouds.".to_string(),
                tts_text: None,
                voice_id: "voice_noah".to_string(),
                audio: None,
                audio_text_sha256: None,
                subtitle_only: false,
            },
        ],
        shots: vec![
            Shot {
                id: "shot_01".to_string(),
                title: "ACT 1. New Earth Blessing".to_string(),
                direction: "Wide shot of wet mountain valley and stone altar after rain."
                    .to_string(),
                duration_frames: 120,
                lines: vec![ShotLineRef {
                    line_id: "line_01".to_string(),
                    offset_frames: 12,
                }],
                sheet_ids: vec!["sheet_noah".to_string()],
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
                id: "shot_02".to_string(),
                title: "ACT 2. Rainbow Covenant".to_string(),
                direction: "Luminous rainbow breaking over ancient stone altar.".to_string(),
                duration_frames: 144,
                lines: vec![ShotLineRef {
                    line_id: "line_02".to_string(),
                    offset_frames: 12,
                }],
                sheet_ids: vec!["sheet_noah".to_string()],
                selected_take_id: None,
                approved_take_id: None,
                quality_tier: QualityTier::Highlight,
                blocking: None,
                first_frames: Vec::new(),
                selected_first_frame_id: None,
                approved_first_frame_id: None,
                no_first_frame: false,
                part_label: None, act_label: None,
            },
        ],
        takes: Vec::new(),
        repairs: Vec::new(),
        sheets: vec![Sheet {
            id: "sheet_noah".to_string(),
            character_id: "Noah".to_string(),
            age: "adult".to_string(),
            display_name: None,
            age_label: None,
            outfit: "Coarse hemp robe with leather belt".to_string(),
            views: FourViews::default(),
            forbid: vec!["modern clothing".to_string()],
            locked: false,
        }],
        sets: Vec::new(),
        objects: vec![
            vcue_model::ObjectAsset {
                id: "obj_stone_altar".to_string(),
                name: "Stone Altar".to_string(),
                category: vcue_model::ObjectCategory::Sacred,
                description: "Rough-hewn limestone covenant altar on wet ridge.".to_string(),
                prompt: "ancient rough-hewn stone altar after rain, moss seams, cinematic daylight, isolated hero prop".to_string(),
                state_variants: vec!["dry".to_string(), "rain_wet".to_string()],
                reference_images: Vec::new(),
                linked_set_id: None,
                shot_ids: vec!["shot_01".to_string(), "shot_02".to_string()],
                locked: false,
                requests: Vec::new(),
            },
            vcue_model::ObjectAsset {
                id: "obj_noah_cloak".to_string(),
                name: "Noah Hemp Cloak".to_string(),
                category: vcue_model::ObjectCategory::GarmentCloth,
                description: "Heavy weathered hemp outer cloak with cord clasp.".to_string(),
                prompt: "weathered coarse hemp cloak garment turnaround on neutral background, woven linen texture".to_string(),
                state_variants: vec!["folded".to_string(), "worn".to_string()],
                reference_images: Vec::new(),
                linked_set_id: None,
                shot_ids: vec!["shot_01".to_string()],
                locked: false,
                requests: Vec::new(),
            },
        ],
    }
}

pub(crate) fn load_or_init_model_catalog(workspace_dir: &Path) -> ModelCatalog {
    let path = workspace_dir.join(MODELS_V1_FILENAME);
    if path.is_file() {
        if let Ok(cat) = ModelCatalog::load(&path) {
            return cat;
        }
    }
    ModelCatalog::default_pre_gpu()
}

pub(crate) fn load_real_jobs(workspace_dir: &Path) -> Vec<WebJobView> {
    let jobs_dir = workspace_dir.join("jobs");
    let Ok(rd) = fs::read_dir(&jobs_dir) else {
        return Vec::new();
    };
    let mut out = Vec::new();
    for entry in rd.flatten() {
        let path = entry.path();
        let Some(name) = path.file_name().and_then(|n| n.to_str()) else {
            continue;
        };
        if !path.is_file()
            || name.starts_with('.')
            || name.ends_with(".spec.json")
            || !name.ends_with(".json")
        {
            continue;
        }
        let Ok(raw) = fs::read_to_string(&path) else {
            continue;
        };
        let Ok(val) = serde_json::from_str::<Value>(&raw) else {
            continue;
        };
        let Some(id) = val.get("id").and_then(Value::as_str) else {
            continue;
        };
        let target_gpu = val
            .get("target_gpu")
            .and_then(Value::as_str)
            .unwrap_or("unknown:gpu0");
        let (node_id, gpu_index) = split_target_gpu(target_gpu);
        out.push(WebJobView {
            id: id.to_string(),
            node_id,
            gpu_index,
            kind: val
                .get("want")
                .and_then(|w| w.get("kind"))
                .and_then(Value::as_str)
                .unwrap_or("unknown")
                .to_string(),
            segment_id: val
                .get("want")
                .and_then(|w| w.get("segment_id"))
                .and_then(Value::as_str)
                .unwrap_or("unknown")
                .to_string(),
            state: val
                .get("state")
                .and_then(Value::as_str)
                .unwrap_or("unknown")
                .to_string(),
            error: val
                .get("error")
                .and_then(Value::as_str)
                .map(ToOwned::to_owned),
        });
    }
    out.sort_by(|a, b| a.id.cmp(&b.id));
    out
}

fn split_target_gpu(target: &str) -> (String, u32) {
    if let Some((node, rest)) = target.split_once(":gpu") {
        return (node.to_string(), rest.parse::<u32>().unwrap_or(0));
    }
    if let Some((node, rest)) = target.split_once(':') {
        let stripped = rest.strip_prefix("gpu").unwrap_or(rest);
        return (node.to_string(), stripped.parse::<u32>().unwrap_or(0));
    }
    (target.to_string(), 0)
}

pub(crate) fn build_line_audio_meta(
    workspace_dir: &Path,
    project: &ProjectV4,
) -> BTreeMap<String, LineAudioMeta> {
    let eval = DspBaselineEvaluator::new();
    let mut out = BTreeMap::new();
    for line in &project.lines {
        if line.subtitle_only {
            continue;
        }
        let Some(ref fref) = line.audio else {
            out.insert(
                line.id.clone(),
                LineAudioMeta {
                    has_wav: false,
                    duration_sec: 0.0,
                    prefilter_passed: None,
                    prefilter_score: None,
                },
            );
            continue;
        };
        let path = resolve_workspace_path(workspace_dir, &fref.path);
        let Ok(header) = read_wav_header(&path) else {
            out.insert(
                line.id.clone(),
                LineAudioMeta {
                    has_wav: false,
                    duration_sec: 0.0,
                    prefilter_passed: None,
                    prefilter_score: None,
                },
            );
            continue;
        };
        let tier = project
            .shots
            .iter()
            .find(|s| s.lines.iter().any(|r| r.line_id == line.id))
            .map(|s| match s.quality_tier {
                QualityTier::Draft => PrefilterTier::Draft,
                QualityTier::Standard => PrefilterTier::Standard,
                QualityTier::Highlight => PrefilterTier::Highlight,
            })
            .unwrap_or(PrefilterTier::Standard);
        let thresholds = AudioPrefilterThresholds::for_tier(tier, PrefilterTargetKind::VoiceLine);
        let rep = eval
            .evaluate(&line.id, PrefilterTargetKind::VoiceLine, &path, &thresholds)
            .ok();
        out.insert(
            line.id.clone(),
            LineAudioMeta {
                has_wav: true,
                duration_sec: (header.duration_sec() * 100.0).round() / 100.0,
                prefilter_passed: rep.as_ref().map(|r| r.passed),
                prefilter_score: rep
                    .as_ref()
                    .map(|r| ((r.score_0_100 as f64) * 10.0).round() / 10.0),
            },
        );
    }
    out
}

pub fn resolve_workspace_path(workspace_dir: &Path, rel_or_abs: &str) -> PathBuf {
    let p = Path::new(rel_or_abs);
    if p.is_absolute() {
        p.to_path_buf()
    } else {
        workspace_dir.join(p)
    }
}

pub fn seed_for_tag(tag: &str) -> u64 {
    let hex = sha256_bytes(tag.as_bytes());
    u64::from_str_radix(&hex[..12], 16).unwrap_or(1001)
}

pub fn synth_style(tier: QualityTier) -> SynthTierStyle {
    match tier {
        QualityTier::Draft => SynthTierStyle::Draft,
        QualityTier::Standard => SynthTierStyle::Standard,
        QualityTier::Highlight => SynthTierStyle::Highlight,
    }
}

pub fn parse_tier(raw: &str) -> Option<QualityTier> {
    match raw.trim().to_ascii_lowercase().as_str() {
        "draft" => Some(QualityTier::Draft),
        "standard" => Some(QualityTier::Standard),
        "highlight" => Some(QualityTier::Highlight),
        _ => None,
    }
}

fn sanitize_dir_stem(raw: &str, fallback: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    for ch in raw.chars() {
        if ch.is_ascii_alphanumeric() || ch == '_' || ch == '-' {
            out.push(ch);
        } else if (ch.is_whitespace() || ch == '.') && !out.ends_with('_') {
            out.push('_');
        }
    }
    let trimmed = out.trim_matches('_');
    if trimmed.is_empty() {
        fallback.to_string()
    } else {
        trimmed.to_string()
    }
}

/// Allocate a unique non-existing project subdirectory under `base_dir` (never overwrites).
pub fn next_unique_project_dir(base_dir: &Path, stem: &str, suffix: &str) -> PathBuf {
    let clean = sanitize_dir_stem(stem, "vcue");
    let first = base_dir.join(format!("{clean}_{suffix}"));
    if !first.join(PROJECT_V4_FILENAME).exists() && !first.exists() {
        return first;
    }
    let mut n = 2usize;
    loop {
        let cand = base_dir.join(format!("{clean}_{suffix}_{n}"));
        if !cand.join(PROJECT_V4_FILENAME).exists() && !cand.exists() {
            return cand;
        }
        n += 1;
    }
}

/// Copy an external file into `<workspace_dir>/<subdir>/` without EVER overwriting an existing
/// file with different bytes (allocates `<stem>_imp_<seq>.<ext>` on mismatch).
pub fn copy_into_subdir_if_external(
    workspace_dir: &Path,
    history: &mut ProjectHistoryV4,
    src: &Path,
    subdir: &str,
) -> Result<(PathBuf, String), String> {
    if !src.is_file() {
        return Err(format!("Source file not found: {}", src.display()));
    }
    if let (Ok(canon_ws), Ok(canon_src)) = (fs::canonicalize(workspace_dir), fs::canonicalize(src))
    {
        if canon_src.starts_with(&canon_ws) {
            let rel = canon_src
                .strip_prefix(&canon_ws)
                .map_err(|e| format!("Path conversion failed: {e}"))?
                .to_string_lossy()
                .replace('\\', "/");
            return Ok((workspace_dir.join(&rel), rel));
        }
    }
    let fname = src
        .file_name()
        .and_then(|n| n.to_str())
        .ok_or_else(|| "Invalid file name".to_string())?;
    let dest_dir = workspace_dir.join(subdir);
    fs::create_dir_all(&dest_dir).map_err(|e| format!("Failed to create folder: {e}"))?;
    let dest = dest_dir.join(fname);
    if dest.exists() {
        let src_sha = sha256_file(src).map_err(|e| format!("Source file hash failed: {e}"))?;
        if sha256_file(&dest).ok().as_deref() == Some(src_sha.as_str()) {
            return Ok((dest, format!("{subdir}/{fname}")));
        }
        let stem = src
            .file_stem()
            .and_then(|s| s.to_str())
            .filter(|s| !s.is_empty())
            .unwrap_or("import");
        let ext = src.extension().and_then(|e| e.to_str()).unwrap_or("");
        let (unique_dest, unique_name) = loop {
            let seq = history.allocate_asset_seq();
            let cand_name = if ext.is_empty() {
                format!("{stem}_imp_{seq:04}")
            } else {
                format!("{stem}_imp_{seq:04}.{ext}")
            };
            let cand_path = dest_dir.join(&cand_name);
            if !cand_path.exists() {
                break (cand_path, cand_name);
            }
        };
        fs::copy(src, &unique_dest).map_err(|e| format!("File copy failed: {e}"))?;
        return Ok((unique_dest, format!("{subdir}/{unique_name}")));
    }
    fs::copy(src, &dest).map_err(|e| format!("File copy failed: {e}"))?;
    Ok((dest, format!("{subdir}/{fname}")))
}

pub fn synthesize_mock_voice_wav(
    out_wav: &Path,
    seed: u64,
    duration_sec: f32,
) -> Result<(), String> {
    let sr = 48_000u32;
    let dur = duration_sec.clamp(1.2, 4.0);
    let total_samples = (sr as f32 * dur).round() as usize;
    let lead = (sr as f32 * 0.14) as usize;
    let tail = (sr as f32 * 0.22) as usize;
    let active_end = total_samples.saturating_sub(tail);
    let base_f0 = 135.0 + ((seed % 70) as f32);
    let mut samples = vec![0.0_f32; total_samples];

    for (i, slot) in samples.iter_mut().enumerate() {
        if i < lead || i >= active_end {
            *slot = 0.0;
            continue;
        }
        let t = (i - lead) as f32 / sr as f32;
        let local_frac = (i - lead) as f32 / (active_end - lead).max(1) as f32;
        let env_edge = (local_frac * 18.0).min(1.0) * ((1.0 - local_frac) * 18.0).min(1.0);
        let syll = 0.55 + 0.45 * (TAU * 3.8 * t).sin().abs();
        let f0 = base_f0 * (1.0 + 0.06 * (TAU * 1.3 * t).sin());
        let wave = 0.58 * (TAU * f0 * t).sin()
            + 0.26 * (TAU * f0 * 2.0 * t).sin()
            + 0.12 * (TAU * f0 * 3.0 * t).sin();
        *slot = (wave * env_edge * syll * 0.46).clamp(-0.85, 0.85);
    }

    if let Some(parent) = out_wav.parent() {
        fs::create_dir_all(parent).map_err(|e| format!("Failed to create audio dir: {e}"))?;
    }
    write_wav_file(
        out_wav,
        &WavAudio {
            sample_rate: sr,
            channels: 1,
            samples,
        },
        WavFormat::Pcm16,
    )
    .map_err(|e| format!("Failed to write mock voice WAV: {e}"))
}

pub fn synthesize_mock_bgm_wav(out_wav: &Path, seed: u64) -> Result<(), String> {
    let sr = 48_000u32;
    let total_frames = (sr * 4) as usize;
    let root = 110.0 + ((seed % 30) as f32);
    let mut samples = vec![0.0_f32; total_frames * 2];
    for f in 0..total_frames {
        let t = f as f32 / sr as f32;
        let frac = f as f32 / total_frames as f32;
        let fade = (frac * 12.0).min(1.0) * ((1.0 - frac) * 12.0).min(1.0);
        let pad_l = 0.45 * (TAU * root * t).sin()
            + 0.30 * (TAU * root * 1.5 * t).sin()
            + 0.18 * (TAU * root * 2.0 * t).sin();
        let pad_r = 0.45 * (TAU * root * t + 0.4).sin()
            + 0.30 * (TAU * root * 1.498 * t).sin()
            + 0.18 * (TAU * root * 2.0 * t + 0.7).sin();
        samples[f * 2] = (pad_l * fade * 0.32).clamp(-0.7, 0.7);
        samples[f * 2 + 1] = (pad_r * fade * 0.32).clamp(-0.7, 0.7);
    }
    if let Some(parent) = out_wav.parent() {
        fs::create_dir_all(parent).map_err(|e| format!("Failed to create BGM dir: {e}"))?;
    }
    write_wav_file(
        out_wav,
        &WavAudio {
            sample_rate: sr,
            channels: 2,
            samples,
        },
        WavFormat::Pcm16,
    )
    .map_err(|e| format!("Failed to write mock BGM WAV: {e}"))
}
