//! Deterministic 48kHz CPU synthetic voice/BGM audio generators and chapter audio pre-filter runner.

use crate::v4_pipeline_backends::{load_or_default_catalog, resolve_workspace_path, tier_to_prefilter_tier};
use crate::v4_workflow::load_v4_workspace;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::BTreeSet;
use std::f32::consts::PI;
use std::fs;
use std::path::Path;
use vcue_audio::{
    write_wav_pcm16, AudioPrefilterEvaluator, AudioPrefilterReport, AudioPrefilterThresholds,
    DspBaselineEvaluator, ExternalModelPrefilterStub, PrefilterTargetKind, WavAudio,
};
use vcue_model::{Line, ProjectV4, QualityTier};

pub const PIPELINE_AUDIO_SAMPLE_RATE: u32 = 48_000;

/// Pre-filter result for a single chapter dialogue line.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct LinePrefilterEntry {
    pub line_id: String,
    pub speaker: String,
    pub shot_ids: Vec<String>,
    pub tier: QualityTier,
    pub audio_path: String,
    pub report: AudioPrefilterReport,
}

/// Pre-filter result for a single chapter BGM region.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct BgmPrefilterEntry {
    pub region_id: String,
    pub tier: QualityTier,
    pub audio_path: String,
    pub report: AudioPrefilterReport,
}

/// Status of each external GPU ML pre-filter stub (`UTMOSv2`, `Audiobox`, `emotion2vec`, `CLAP`).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ExternalPluginStatus {
    pub model_id: String,
    pub label_ko: String,
    pub allow_live_gpu: bool,
    pub status: String,
    pub dry_run_contract: Value,
}

/// Structured chapter-wide audio pre-filter report returned by `run_chapter_prefilter`.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ChapterPrefilterReport {
    pub chapter_id: String,
    pub shot_filter: Option<String>,
    pub total_evaluated: usize,
    pub passed_count: usize,
    pub review_needed_count: usize,
    pub missing_audio_lines: Vec<String>,
    pub line_reports: Vec<LinePrefilterEntry>,
    pub bgm_reports: Vec<BgmPrefilterEntry>,
    pub external_plugin_statuses: Vec<ExternalPluginStatus>,
}

fn base_f0_for_voice(voice_id: &str, speaker: &str) -> f32 {
    let key = format!("{} {}", voice_id.to_ascii_lowercase(), speaker);
    if key.contains("god") || key.contains("하나님") {
        96.0
    } else if key.contains("noah") || key.contains("노아") {
        110.0
    } else if key.contains("narrator") || key.contains("내레이터") {
        126.0
    } else if key.contains("shem") || key.contains("셈") {
        138.0
    } else if key.contains("japheth") || key.contains("야벳") {
        148.0
    } else if key.contains("ham") || key.contains("함") {
        132.0
    } else {
        130.0
    }
}

/// Synthesize a deterministic 48kHz mono PCM16 voice WAV with speech-like modulated formants,
/// natural syllable cadence, raised-cosine envelopes, and exact `0.0` silence margins so
/// `DspBaselineEvaluator` passes cleanly across `Draft`, `Standard`, and `Highlight` thresholds.
pub fn synthesize_voice_line_wav(
    out_wav: &Path,
    line: &Line,
    tier: QualityTier,
    seed: u64,
) -> Result<(), String> {
    if let Some(parent) = out_wav.parent() {
        fs::create_dir_all(parent)
            .map_err(|e| format!("create dir {}: {e}", parent.display()))?;
    }

    let sr = PIPELINE_AUDIO_SAMPLE_RATE;
    let char_count = line.text.chars().count().clamp(8, 64);
    let duration_sec = (1.6 + (char_count as f32) * 0.032).clamp(1.8, 3.6);
    let total_samples = ((sr as f32) * duration_sec).round() as usize;

    let head_margin = 0.24_f32;
    let tail_margin = 0.24_f32;
    let active_window = (duration_sec - head_margin - tail_margin).max(0.8);
    let syllable_count = ((char_count / 7).clamp(3, 6)) as usize;
    let gap_sec = 0.075_f32;
    let total_gaps = gap_sec * ((syllable_count.saturating_sub(1)) as f32);
    let syl_dur = ((active_window - total_gaps) / (syllable_count as f32)).max(0.18);

    let mut spans: Vec<(f32, f32)> = Vec::with_capacity(syllable_count);
    let mut cursor = head_margin;
    for _ in 0..syllable_count {
        let end = (cursor + syl_dur).min(duration_sec - tail_margin);
        if end > cursor + 0.08 {
            spans.push((cursor, end));
        }
        cursor = end + gap_sec;
    }

    let f0_base = base_f0_for_voice(&line.voice_id, &line.speaker);
    let seed_pitch_offset = ((seed % 11) as f32 - 5.0) * 0.8;
    let tier_richness = match tier {
        QualityTier::Draft => 0.70_f32,
        QualityTier::Standard => 0.85_f32,
        QualityTier::Highlight => 1.00_f32,
    };
    let fade_sec = 0.055_f32;

    let mut samples = vec![0.0_f32; total_samples];
    for (idx, sample) in samples.iter_mut().enumerate() {
        let t = (idx as f32) / (sr as f32);
        let mut env = 0.0_f32;
        let mut syl_idx = 0usize;
        for (si, &(s, e)) in spans.iter().enumerate() {
            if t >= s && t <= e {
                let mut g = 1.0_f32;
                if t - s < fade_sec {
                    g *= 0.5 * (1.0 - (PI * (t - s) / fade_sec).cos());
                }
                if e - t < fade_sec {
                    g *= 0.5 * (1.0 - (PI * (e - t) / fade_sec).cos());
                }
                if g > env {
                    env = g;
                    syl_idx = si;
                }
            }
        }
        if env > 0.0 {
            let contour = 1.0 + 0.04 * (2.0 * PI * 1.8 * t + (syl_idx as f32) * 0.9).sin();
            let f0 = (f0_base + seed_pitch_offset) * contour;
            let amp_mod = 0.72 + 0.28 * (2.0 * PI * 3.5 * t + (syl_idx as f32)).sin();
            let harmonic = 0.26 * (2.0 * PI * f0 * t).sin()
                + 0.14 * tier_richness * (2.0 * PI * f0 * 2.0 * t).sin()
                + 0.08 * tier_richness * (2.0 * PI * f0 * 3.0 * t).sin()
                + 0.04 * tier_richness * (2.0 * PI * f0 * 5.0 * t).sin();
            *sample = (harmonic * amp_mod * env).clamp(-0.65, 0.65);
        }
    }

    let wav = WavAudio {
        sample_rate: sr,
        channels: 1,
        samples,
    };
    write_wav_pcm16(out_wav, &wav)
        .map_err(|e| format!("write synthetic voice wav {}: {e}", out_wav.display()))
}

/// Synthesize a deterministic 48kHz stereo ambient BGM WAV with warm modal harmonics,
/// clean headroom (peak ~ -9 dBFS, 0 clipping), and gentle head/tail fades.
pub fn synthesize_bgm_wav(
    out_wav: &Path,
    tier: QualityTier,
    duration_sec: f32,
    seed: u64,
) -> Result<(), String> {
    if let Some(parent) = out_wav.parent() {
        fs::create_dir_all(parent)
            .map_err(|e| format!("create dir {}: {e}", parent.display()))?;
    }
    let sr = PIPELINE_AUDIO_SAMPLE_RATE;
    let clamped_sec = duration_sec.clamp(2.5, 16.0);
    let total_frames = ((sr as f32) * clamped_sec).round() as usize;
    let fade_sec = 0.18_f32;
    let root_hz = match seed % 3 {
        0 => 146.83_f32, // D3
        1 => 164.81_f32, // E3
        _ => 130.81_f32, // C3
    };
    let shimmer = match tier {
        QualityTier::Draft => 0.03_f32,
        QualityTier::Standard => 0.05_f32,
        QualityTier::Highlight => 0.07_f32,
    };

    let mut samples = Vec::with_capacity(total_frames * 2);
    for i in 0..total_frames {
        let t = (i as f32) / (sr as f32);
        let mut env = 1.0_f32;
        if t < fade_sec {
            env *= 0.5 * (1.0 - (PI * t / fade_sec).cos());
        }
        if clamped_sec - t < fade_sec {
            env *= 0.5 * (1.0 - (PI * (clamped_sec - t) / fade_sec).cos());
        }
        let swell = 0.78 + 0.22 * (2.0 * PI * 0.22 * t).sin();
        let left = env
            * swell
            * (0.16 * (2.0 * PI * root_hz * t).sin()
                + 0.10 * (2.0 * PI * (root_hz * 1.5) * t).sin()
                + shimmer * (2.0 * PI * (root_hz * 2.0) * t).sin());
        let right = env
            * swell
            * (0.16 * (2.0 * PI * root_hz * t + 0.12).sin()
                + 0.10 * (2.0 * PI * (root_hz * 1.5) * t + 0.35).sin()
                + shimmer * (2.0 * PI * (root_hz * 2.25) * t).sin());
        samples.push(left.clamp(-0.6, 0.6));
        samples.push(right.clamp(-0.6, 0.6));
    }

    let wav = WavAudio {
        sample_rate: sr,
        channels: 2,
        samples,
    };
    write_wav_pcm16(out_wav, &wav)
        .map_err(|e| format!("write synthetic bgm wav {}: {e}", out_wav.display()))
}

fn owning_shots_and_tier(project: &ProjectV4, line_id: &str) -> (Vec<String>, QualityTier) {
    let mut shot_ids = Vec::new();
    let mut highest_tier: Option<QualityTier> = None;
    for shot in &project.shots {
        if shot.lines.iter().any(|lr| lr.line_id == line_id) {
            shot_ids.push(shot.id.clone());
            highest_tier = match highest_tier {
                None => Some(shot.quality_tier),
                Some(prev) if shot.quality_tier.rank() > prev.rank() => Some(shot.quality_tier),
                Some(prev) => Some(prev),
            };
        }
    }
    (shot_ids, highest_tier.unwrap_or(QualityTier::Standard))
}

/// Run `DspBaselineEvaluator` across all chapter voice lines (and BGM regions) with real audio,
/// using each shot's `QualityTier` thresholds, and report `ExternalModelPrefilterStub` status
/// for `UTMOSv2`, `Audiobox Aesthetics`, `emotion2vec`, and `CLAP`.
pub fn run_chapter_prefilter(
    root: &Path,
    shot_filter: Option<&str>,
) -> Result<ChapterPrefilterReport, String> {
    let (project, _history) = load_v4_workspace(root)?;
    let catalog = load_or_default_catalog(root)?;

    if let Some(sid) = shot_filter {
        if project.shot(sid).is_none() {
            return Err(format!("unknown shot_id '{sid}'"));
        }
    }

    let allowed_line_ids: Option<BTreeSet<String>> = shot_filter.map(|sid| {
        project
            .shot(sid)
            .map(|s| s.lines.iter().map(|lr| lr.line_id.clone()).collect())
            .unwrap_or_default()
    });

    let evaluator = DspBaselineEvaluator::new();
    let mut line_reports = Vec::new();
    let mut missing_audio_lines = Vec::new();
    let mut passed_count = 0usize;
    let mut review_needed_count = 0usize;
    let mut sample_wav_for_stubs: Option<(String, std::path::PathBuf, QualityTier)> = None;

    for line in &project.lines {
        if line.subtitle_only {
            continue;
        }
        if let Some(ref allowed) = allowed_line_ids {
            if !allowed.contains(&line.id) {
                continue;
            }
        }
        let (shot_ids, tier) = owning_shots_and_tier(&project, &line.id);
        let Some(ref audio_ref) = line.audio else {
            missing_audio_lines.push(line.id.clone());
            continue;
        };
        let wav_abs = resolve_workspace_path(root, &audio_ref.path);
        if !wav_abs.is_file() {
            return Err(format!(
                "line '{}' audio file missing: {}",
                line.id,
                wav_abs.display()
            ));
        }
        let thresholds = AudioPrefilterThresholds::for_tier(
            tier_to_prefilter_tier(tier),
            PrefilterTargetKind::VoiceLine,
        );
        let report = evaluator
            .evaluate(&line.id, PrefilterTargetKind::VoiceLine, &wav_abs, &thresholds)
            .map_err(|e| format!("prefilter line '{}' failed: {e}", line.id))?;
        if report.passed {
            passed_count += 1;
        } else {
            review_needed_count += 1;
        }
        if sample_wav_for_stubs.is_none() {
            sample_wav_for_stubs = Some((line.id.clone(), wav_abs, tier));
        }
        line_reports.push(LinePrefilterEntry {
            line_id: line.id.clone(),
            speaker: line.speaker.clone(),
            shot_ids,
            tier,
            audio_path: audio_ref.path.clone(),
            report,
        });
    }

    let mut bgm_reports = Vec::new();
    for region in &project.chapter.bgm_regions {
        if let Some(sid) = shot_filter {
            if region.start.shot_id != sid && region.end.shot_id != sid {
                continue;
            }
        }
        let wav_abs = resolve_workspace_path(root, &region.audio.path);
        if !wav_abs.is_file() {
            return Err(format!(
                "bgm_region '{}' audio file missing: {}",
                region.id,
                wav_abs.display()
            ));
        }
        let tier = project
            .shot(&region.start.shot_id)
            .map(|s| s.quality_tier)
            .unwrap_or(QualityTier::Standard);
        let thresholds = AudioPrefilterThresholds::for_tier(
            tier_to_prefilter_tier(tier),
            PrefilterTargetKind::BgmTrack,
        );
        let report = evaluator
            .evaluate(&region.id, PrefilterTargetKind::BgmTrack, &wav_abs, &thresholds)
            .map_err(|e| format!("prefilter bgm '{}' failed: {e}", region.id))?;
        if report.passed {
            passed_count += 1;
        } else {
            review_needed_count += 1;
        }
        bgm_reports.push(BgmPrefilterEntry {
            region_id: region.id.clone(),
            tier,
            audio_path: region.audio.path.clone(),
            report,
        });
    }

    let (stub_target_id, stub_wav_path, stub_tier) = sample_wav_for_stubs.unwrap_or_else(|| {
        (
            project.chapter.id.clone(),
            root.join("audio/placeholder.wav"),
            QualityTier::Standard,
        )
    });
    let stub_thresholds = AudioPrefilterThresholds::for_tier(
        tier_to_prefilter_tier(stub_tier),
        PrefilterTargetKind::VoiceLine,
    );

    let stubs = [
        ExternalModelPrefilterStub::utmos_v2(catalog.allow_live_gpu),
        ExternalModelPrefilterStub::audiobox_aesthetics(catalog.allow_live_gpu),
        ExternalModelPrefilterStub::emotion2vec(catalog.allow_live_gpu),
        ExternalModelPrefilterStub::clap_alignment(catalog.allow_live_gpu),
    ];
    let external_plugin_statuses: Vec<ExternalPluginStatus> = stubs
        .into_iter()
        .map(|stub| {
            let kind = if stub.model_id.contains("clap") {
                PrefilterTargetKind::BgmTrack
            } else {
                PrefilterTargetKind::VoiceLine
            };
            let contract = stub.build_dry_run_contract_json(
                &stub_target_id,
                kind,
                &stub_wav_path,
                &stub_thresholds,
            );
            let status = contract
                .get("status")
                .and_then(|v| v.as_str())
                .unwrap_or("gpu_locked")
                .to_string();
            ExternalPluginStatus {
                model_id: stub.model_id.clone(),
                label_ko: stub.backend.label_ko().to_string(),
                allow_live_gpu: stub.allow_live_gpu,
                status,
                dry_run_contract: contract,
            }
        })
        .collect();

    Ok(ChapterPrefilterReport {
        chapter_id: project.chapter.id.clone(),
        shot_filter: shot_filter.map(str::to_string),
        total_evaluated: line_reports.len() + bgm_reports.len(),
        passed_count,
        review_needed_count,
        missing_audio_lines,
        line_reports,
        bgm_reports,
        external_plugin_statuses,
    })
}
