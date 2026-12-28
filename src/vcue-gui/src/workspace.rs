//! Real workspace I/O helpers for v0.0.4:
//! - `jobs/*.json` loading, atomic cancel, and atomic retry
//! - `vcue_models.json` catalog loading (`allow_live_gpu: false` pre-GPU default)
//! - `media/candidates/*.mp4` discovery
//! - Streaming WAV peak envelope & DSP baseline audio pre-filter (zero full-WAV RAM load)
//! - Bounded sheet PNG thumbnail loading

use crate::state::{ClusterJobView, LineAudioPreview};
use serde_json::Value;
use std::collections::{BTreeMap, BTreeSet};
use std::f32::consts::TAU;
use std::fs::{self, File};
use std::path::{Path, PathBuf};
use vcue_audio::metrics::SILENCE_DB_FLOOR;
use vcue_audio::prefilter::{
    AudioPrefilterEvaluator, AudioPrefilterReport, AudioPrefilterThresholds, DspBaselineEvaluator,
    PrefilterTargetKind, PrefilterTier,
};
use vcue_audio::sync::{build_chapter_audio_mix_with_gains, BgmMixSpan, VoiceMixSpan};
use vcue_audio::wav::{read_wav_frames_f32, read_wav_header, write_wav_file, WavAudio, WavFormat};
use vcue_job::{ModelCatalog, MODELS_V1_FILENAME};
use vcue_model::{save_json_atomic, FileRef, ProjectV4, QualityTier};
use vcue_splice::{read_rgb_png, RgbFrame};

const LINE_WAVE_BINS: usize = 64;
const MAX_SHEET_THUMB_DIM: u32 = 384;
pub(crate) const LARGE_WORKSPACE_MEDIA_THRESHOLD_BYTES: u64 = 16 * 1024 * 1024;

/// Fast `< 1 ms` `fs::metadata().len()` sum across unique take videos, voice lines,
/// BGM regions, and BGM candidates so startup can defer heavy full-disk hashing and
/// DSP prefiltering on large production workspaces (`> 16 MiB`).
pub(crate) fn estimate_workspace_media_bytes(workspace_dir: &Path, project: &ProjectV4) -> u64 {
    let mut seen = BTreeSet::new();
    let mut total = 0u64;
    let mut add_path = |rel: &str| {
        let p = resolve_workspace_path(workspace_dir, rel);
        if seen.insert(p.clone()) {
            if let Ok(meta) = fs::metadata(&p) {
                total = total.saturating_add(meta.len());
            }
        }
    };
    for take in &project.takes {
        add_path(&take.video.path);
    }
    for line in &project.lines {
        if !line.subtitle_only {
            if let Some(ref fref) = line.audio {
                add_path(&fref.path);
            }
        }
    }
    for reg in &project.chapter.bgm_regions {
        add_path(&reg.audio.path);
    }
    for cand in &project.chapter.bgm_candidates {
        add_path(&cand.audio.path);
    }
    total
}

/// Fast file-existence check for startup on large workspaces without reading/SHA-256 hashing
/// hundreds of megabytes of media on disk.
pub(crate) fn collect_missing_media_paths_fast(
    workspace_dir: &Path,
    project: &ProjectV4,
) -> Vec<String> {
    let mut seen = BTreeSet::new();
    let mut missing = Vec::new();
    let mut check = |rel: &str| {
        if rel.trim().is_empty() || !seen.insert(rel.to_string()) {
            return;
        }
        if !resolve_workspace_path(workspace_dir, rel).is_file() {
            missing.push(rel.to_string());
        }
    };
    for shot in &project.shots {
        if let Some(ref tid) = shot.selected_take_id {
            if let Some(take) = project.take(tid) {
                check(&take.video.path);
            }
        }
    }
    for line in &project.lines {
        if !line.subtitle_only {
            if let Some(ref fref) = line.audio {
                check(&fref.path);
            }
        }
    }
    for reg in &project.chapter.bgm_regions {
        check(&reg.audio.path);
    }
    missing
}

pub(crate) fn resolve_workspace_path(workspace_dir: &Path, rel_or_abs: &str) -> PathBuf {
    let p = Path::new(rel_or_abs);
    if p.is_absolute() {
        p.to_path_buf()
    } else {
        workspace_dir.join(p)
    }
}

fn split_target_gpu(target: &str) -> (String, u32) {
    if let Some((node, rest)) = target.split_once(":gpu") {
        let idx = rest.parse::<u32>().unwrap_or(0);
        return (node.to_string(), idx);
    }
    if let Some((node, rest)) = target.split_once(':') {
        let stripped = rest.strip_prefix("gpu").unwrap_or(rest);
        let idx = stripped.parse::<u32>().unwrap_or(0);
        return (node.to_string(), idx);
    }
    (target.to_string(), 0)
}

pub(crate) fn load_real_jobs(workspace_dir: &Path) -> Vec<ClusterJobView> {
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
        let kind = val
            .get("want")
            .and_then(|w| w.get("kind"))
            .and_then(Value::as_str)
            .unwrap_or("unknown")
            .to_string();
        let segment_id = val
            .get("want")
            .and_then(|w| w.get("segment_id"))
            .and_then(Value::as_str)
            .unwrap_or("unknown")
            .to_string();
        let state = val
            .get("state")
            .and_then(Value::as_str)
            .unwrap_or("unknown")
            .to_string();
        let error = val
            .get("error")
            .and_then(Value::as_str)
            .map(ToOwned::to_owned);
        out.push(ClusterJobView {
            id: id.to_string(),
            node_id,
            gpu_index,
            kind,
            segment_id,
            state,
            error,
        });
    }
    out.sort_by(|a, b| a.id.cmp(&b.id));
    out
}

pub(crate) fn cancel_job_file(workspace_dir: &Path, job_id: &str) -> Result<(), String> {
    let job_path = workspace_dir.join("jobs").join(format!("{job_id}.json"));
    let raw = fs::read_to_string(&job_path)
        .map_err(|e| format!("작업 {job_id} 취소 실패: {e}"))?;
    let mut val: Value =
        serde_json::from_str(&raw).map_err(|e| format!("작업 {job_id} JSON 파싱 실패: {e}"))?;
    let obj = val
        .as_object_mut()
        .ok_or_else(|| format!("작업 {job_id} JSON 루트가 객체가 아닙니다"))?;
    obj.insert("state".into(), Value::String("failed".into()));
    obj.insert("error".into(), Value::String("cancelled by user".into()));
    save_json_atomic(&job_path, &val).map_err(|e| format!("작업 {job_id} 저장 실패: {e}"))?;
    Ok(())
}

pub(crate) fn retry_job_file(workspace_dir: &Path, job_id: &str) -> Result<(), String> {
    let job_path = workspace_dir.join("jobs").join(format!("{job_id}.json"));
    let raw = fs::read_to_string(&job_path)
        .map_err(|e| format!("작업 {job_id} 재시도 실패: {e}"))?;
    let mut val: Value =
        serde_json::from_str(&raw).map_err(|e| format!("작업 {job_id} JSON 파싱 실패: {e}"))?;
    let obj = val
        .as_object_mut()
        .ok_or_else(|| format!("작업 {job_id} JSON 루트가 객체가 아닙니다"))?;
    obj.insert("state".into(), Value::String("planned".into()));
    obj.insert("error".into(), Value::Null);
    save_json_atomic(&job_path, &val).map_err(|e| format!("작업 {job_id} 저장 실패: {e}"))?;
    Ok(())
}

pub(crate) fn scan_candidate_videos(workspace_dir: &Path) -> Vec<PathBuf> {
    let cand_dir = workspace_dir.join("media").join("candidates");
    let Ok(rd) = fs::read_dir(&cand_dir) else {
        return Vec::new();
    };
    let mut out = Vec::new();
    for entry in rd.flatten() {
        let p = entry.path();
        if p.is_file() {
            if let Some(ext) = p.extension().and_then(|e| e.to_str()) {
                if ext.eq_ignore_ascii_case("mp4") {
                    out.push(p);
                }
            }
        }
    }
    out.sort();
    out
}

pub(crate) fn load_or_init_model_catalog(workspace_dir: &Path) -> ModelCatalog {
    let path = workspace_dir.join(MODELS_V1_FILENAME);
    if path.is_file() {
        if let Ok(mut cat) = ModelCatalog::load(&path) {
            cat.allow_live_gpu = false;
            return cat;
        }
    }
    ModelCatalog::default_pre_gpu()
}

pub(crate) fn prefilter_tier_from_quality(tier: QualityTier) -> PrefilterTier {
    match tier {
        QualityTier::Draft => PrefilterTier::Draft,
        QualityTier::Standard => PrefilterTier::Standard,
        QualityTier::Highlight => PrefilterTier::Highlight,
    }
}

/// Analyze one WAV file in bounded 4096-frame chunks (zero full-WAV RAM load).
pub(crate) fn analyze_line_wav_streaming(
    path: &Path,
) -> Option<LineAudioPreview> {
    let header = read_wav_header(path).ok()?;
    let total_frames = header.total_frames as usize;
    let ch = header.channels.max(1) as usize;
    let mut file = File::open(path).ok()?;
    let label = path.to_string_lossy();
    let mut raw_buf = Vec::new();
    let mut f32_buf = Vec::new();
    let mut peaks = vec![0.0_f32; LINE_WAVE_BINS];
    let mut max_abs = 0.0_f64;
    let mut sum_sq = 0.0_f64;
    let mut total_samples = 0u64;
    let edge_frames = ((header.sample_rate as usize) / 25).min(total_frames / 4);
    let tail_start = total_frames.saturating_sub(edge_frames);
    let mut tail_peak = 0.0_f32;

    let mut pos = 0usize;
    while pos < total_frames {
        let read = read_wav_frames_f32(
            &mut file,
            &label,
            &header,
            pos as u64,
            4096,
            &mut raw_buf,
            &mut f32_buf,
        )
        .ok()?;
        if read == 0 {
            break;
        }
        for local_f in 0..read {
            let gf = pos + local_f;
            let base = local_f * ch;
            let mut mono = 0.0_f32;
            for c in 0..ch {
                let s = f32_buf[base + c];
                mono += s;
                let a = s.abs();
                if (a as f64) > max_abs {
                    max_abs = a as f64;
                }
                sum_sq += (s as f64) * (s as f64);
                total_samples += 1;
                if edge_frames > 0 && gf >= tail_start {
                    tail_peak = tail_peak.max(a);
                }
            }
            let bin = ((gf * LINE_WAVE_BINS) / total_frames.max(1)).min(LINE_WAVE_BINS - 1);
            peaks[bin] = peaks[bin].max((mono / ch as f32).abs().clamp(0.0, 1.0));
        }
        pos += read;
    }

    let peak_dbfs = if max_abs > 1e-6 {
        20.0 * max_abs.log10()
    } else {
        -120.0
    };
    let rms = if total_samples > 0 {
        (sum_sq / total_samples as f64).sqrt()
    } else {
        0.0
    };
    let lufs = if rms > 1e-6 {
        20.0 * rms.log10() - 0.691
    } else {
        -70.0
    };
    let edge_db = if tail_peak > 1e-6 {
        20.0 * (tail_peak as f64).log10()
    } else {
        -120.0
    };

    Some(LineAudioPreview {
        has_real_wav: true,
        duration_sec: header.duration_sec(),
        peaks,
        silence_floor_ok: edge_db <= SILENCE_DB_FLOOR,
        peak_dbfs,
        lufs,
    })
}

/// Build real WAV peak envelopes and audio-only silence floor measurements for all `Line`s.
/// Streams from disk in 4096-frame chunks; zero synthetic `sin()` waves.
pub(crate) fn build_line_audio_cache(
    workspace_dir: &Path,
    project: &ProjectV4,
) -> BTreeMap<String, LineAudioPreview> {
    let mut out = BTreeMap::new();
    for line in &project.lines {
        if line.subtitle_only {
            continue;
        }
        let Some(ref fref) = line.audio else {
            out.insert(line.id.clone(), LineAudioPreview::missing());
            continue;
        };
        let path = resolve_workspace_path(workspace_dir, &fref.path);
        let preview = analyze_line_wav_streaming(&path).unwrap_or_else(LineAudioPreview::missing);
        out.insert(line.id.clone(), preview);
    }
    out
}

/// Run streaming `DspBaselineEvaluator` across all `Line`s that have existing WAVs on disk.
pub(crate) fn run_line_prefilter_cache(
    workspace_dir: &Path,
    project: &ProjectV4,
) -> BTreeMap<String, AudioPrefilterReport> {
    let eval = DspBaselineEvaluator::new();
    let mut out = BTreeMap::new();
    for line in &project.lines {
        if line.subtitle_only {
            continue;
        }
        let Some(ref fref) = line.audio else {
            continue;
        };
        let path = resolve_workspace_path(workspace_dir, &fref.path);
        if !path.is_file() {
            continue;
        }
        let tier = project
            .shots
            .iter()
            .find(|s| s.lines.iter().any(|r| r.line_id == line.id))
            .map(|s| prefilter_tier_from_quality(s.quality_tier))
            .unwrap_or(PrefilterTier::Standard);
        let thresholds = AudioPrefilterThresholds::for_tier(tier, PrefilterTargetKind::VoiceLine);
        if let Ok(rep) = eval.evaluate(&line.id, PrefilterTargetKind::VoiceLine, &path, &thresholds)
        {
            out.insert(line.id.clone(), rep);
        }
    }
    out
}

/// Startup-fast variant of [`run_bgm_prefilter_cache`]: runs immediately when total unique
/// BGM WAV size is `<= max_total_bytes`, otherwise defers scanning until the Audio tab opens
/// so large multi-minute chapter BGM tracks never stall initial V0 startup (`< 2s`).
pub(crate) fn run_bgm_prefilter_cache_bounded(
    workspace_dir: &Path,
    project: &ProjectV4,
    max_total_bytes: u64,
) -> BTreeMap<String, AudioPrefilterReport> {
    let mut seen = BTreeSet::new();
    let mut total_bytes = 0u64;
    for region in &project.chapter.bgm_regions {
        let path = resolve_workspace_path(workspace_dir, &region.audio.path);
        if seen.insert(path.clone()) {
            if let Ok(meta) = fs::metadata(&path) {
                total_bytes = total_bytes.saturating_add(meta.len());
                if total_bytes > max_total_bytes {
                    return BTreeMap::new();
                }
            }
        }
    }
    run_bgm_prefilter_cache(workspace_dir, project)
}

/// Run streaming `DspBaselineEvaluator` across all `BgmRegion`s with existing WAVs on disk,
/// deduplicating repeated audio paths so multi-piece plans sharing the same BGM WAV only scan
/// each unique file once.
pub(crate) fn run_bgm_prefilter_cache(
    workspace_dir: &Path,
    project: &ProjectV4,
) -> BTreeMap<String, AudioPrefilterReport> {
    let eval = DspBaselineEvaluator::new();
    let thresholds =
        AudioPrefilterThresholds::for_tier(PrefilterTier::Standard, PrefilterTargetKind::BgmTrack);
    let mut by_path: BTreeMap<PathBuf, AudioPrefilterReport> = BTreeMap::new();
    let mut out = BTreeMap::new();
    for region in &project.chapter.bgm_regions {
        let path = resolve_workspace_path(workspace_dir, &region.audio.path);
        if !path.is_file() {
            continue;
        }
        if let Some(cached) = by_path.get(&path) {
            let mut cloned = cached.clone();
            cloned.target_id = region.id.clone();
            out.insert(region.id.clone(), cloned);
            continue;
        }
        if let Ok(rep) =
            eval.evaluate(&region.id, PrefilterTargetKind::BgmTrack, &path, &thresholds)
        {
            by_path.insert(path, rep.clone());
            out.insert(region.id.clone(), rep);
        }
    }
    out
}

/// Synthesize a clean deterministic speech-envelope WAV (48 kHz mono PCM16, ~1.8s)
/// with silent head/tail padding so `DspBaselineEvaluator` scores high (~90+ points).
pub(crate) fn synthesize_mock_voice_wav(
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
        // Syllable-like amplitude modulation with smooth attack/release
        let env_edge = (local_frac * 18.0).min(1.0) * ((1.0 - local_frac) * 18.0).min(1.0);
        let syll = 0.55 + 0.45 * (TAU * 3.8 * t).sin().abs();
        let f0 = base_f0 * (1.0 + 0.06 * (TAU * 1.3 * t).sin());
        let wave = 0.58 * (TAU * f0 * t).sin()
            + 0.26 * (TAU * f0 * 2.0 * t).sin()
            + 0.12 * (TAU * f0 * 3.0 * t).sin();
        *slot = (wave * env_edge * syll * 0.46).clamp(-0.85, 0.85);
    }

    if let Some(parent) = out_wav.parent() {
        fs::create_dir_all(parent).map_err(|e| format!("음성 폴더 생성 실패: {e}"))?;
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
    .map_err(|e| format!("모의 음성 WAV 저장 실패: {e}"))
}

/// Synthesize a gentle deterministic ambient pad BGM WAV (48 kHz stereo PCM16, ~6.0s).
pub(crate) fn synthesize_mock_bgm_wav(out_wav: &Path, seed: u64) -> Result<(), String> {
    let sr = 48_000u32;
    let total_frames = (sr * 6) as usize;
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
        fs::create_dir_all(parent).map_err(|e| format!("배경음 폴더 생성 실패: {e}"))?;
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
    .map_err(|e| format!("모의 배경음 WAV 저장 실패: {e}"))
}

/// Build or locate a disk-streamable WAV for the currently selected shot's real-time audio player.
/// Returns `None` if no real voice or BGM WAV exists on disk for that shot.
pub(crate) fn prepare_shot_audio_preview_wav(
    workspace_dir: &Path,
    project: &ProjectV4,
    shot_id: &str,
) -> Option<PathBuf> {
    prepare_shot_audio_preview_wav_with_gains(workspace_dir, project, shot_id, 1.0, 1.0)
}

/// Build a disk-streamable WAV for a single shot applying explicit per-track linear gains.
pub(crate) fn prepare_shot_audio_preview_wav_with_gains(
    workspace_dir: &Path,
    project: &ProjectV4,
    shot_id: &str,
    voice_gain: f32,
    bgm_gain: f32,
) -> Option<PathBuf> {
    let shot = project.shot(shot_id)?;
    let fps = project.chapter.fps.max(1) as f64;
    let shot_dur_sec = (shot.duration_frames.max(1) as f64) / fps;

    let mut voice_spans = Vec::new();
    for lref in &shot.lines {
        if let Some(line) = project.line(&lref.line_id).filter(|l| !l.subtitle_only) {
            if let Some(ref audio) = line.audio {
                let p = resolve_workspace_path(workspace_dir, &audio.path);
                if p.is_file() {
                    voice_spans.push(VoiceMixSpan {
                        audio_path: p,
                        start_sec: (lref.offset_frames as f64) / fps,
                    });
                }
            }
        }
    }

    let mut bgm_spans = Vec::new();
    if let Some(span) = project
        .computed_shot_spans()
        .into_iter()
        .find(|s| s.shot_id == shot_id)
    {
        for region in &project.chapter.bgm_regions {
            if let Some((rs, re)) = project.resolve_bgm_region_frames(region) {
                let ov_s = rs.max(span.start_frame);
                let ov_e = re.min(span.end_frame);
                if ov_e > ov_s {
                    let p = resolve_workspace_path(workspace_dir, &region.audio.path);
                    if p.is_file() {
                        bgm_spans.push(BgmMixSpan {
                            audio_path: p,
                            start_sec: ((ov_s - span.start_frame) as f64) / fps,
                            end_sec: ((ov_e - span.start_frame) as f64) / fps,
                            source_in_ms: region.source_in_ms,
                            source_out_ms: region.source_out_ms,
                            gain_db: region.gain_db,
                            duck_db: region.duck_db,
                            fade_in_ms: region.fade_in_ms,
                            fade_out_ms: region.fade_out_ms,
                            loop_audio: false,
                            mute_windows: Vec::new(),
                        });
                    }
                }
            }
        }
    }

    if voice_spans.is_empty() && bgm_spans.is_empty() {
        return None;
    }

    let out_dir = workspace_dir.join("work").join("preview_audio");
    let _ = fs::create_dir_all(&out_dir);
    let mix_path = out_dir.join(format!("shot_{shot_id}_mix.wav"));
    build_chapter_audio_mix_with_gains(
        shot_dur_sec.max(0.2),
        48_000,
        &voice_spans,
        &bgm_spans,
        voice_gain,
        bgm_gain,
        &mix_path,
    )
    .ok()?;
    Some(mix_path)
}

/// Load a PNG image from disk and downscale to `max_dim` to stay strictly RSS-friendly.
pub(crate) fn load_bounded_png_thumbnail(
    workspace_dir: &Path,
    fref: &FileRef,
    max_dim: u32,
) -> Option<RgbFrame> {
    let path = resolve_workspace_path(workspace_dir, &fref.path);
    if !path.is_file() {
        return None;
    }
    let full = read_rgb_png(&path).ok()?;
    if full.width <= max_dim && full.height <= max_dim {
        return Some(full);
    }
    let scale_w = (max_dim as f64) / (full.width as f64);
    let scale_h = (max_dim as f64) / (full.height as f64);
    let scale = scale_w.min(scale_h);
    let tw = ((full.width as f64 * scale).round() as u32).max(2);
    let th = ((full.height as f64 * scale).round() as u32).max(2);
    let mut pixels = vec![0u8; (tw as usize) * (th as usize) * 3];
    for y in 0..th as usize {
        let sy = (y * full.height as usize) / (th as usize);
        for x in 0..tw as usize {
            let sx = (x * full.width as usize) / (tw as usize);
            let si = (sy * full.width as usize + sx) * 3;
            let di = (y * tw as usize + x) * 3;
            pixels[di..di + 3].copy_from_slice(&full.pixels[si..si + 3]);
        }
    }
    RgbFrame::new(tw, th, pixels).ok()
}

/// Load a PNG (or JPG/JPEG via bounded ffmpeg pipe fallback) image from disk and downscale
/// to `max_dim` to stay strictly RSS-friendly.
pub(crate) fn load_bounded_image_thumbnail(
    workspace_dir: &Path,
    fref: &FileRef,
    max_dim: u32,
) -> Option<RgbFrame> {
    if let Some(png_frame) = load_bounded_png_thumbnail(workspace_dir, fref, max_dim) {
        return Some(png_frame);
    }
    let path = resolve_workspace_path(workspace_dir, &fref.path);
    if !path.is_file() {
        return None;
    }
    let ext = path
        .extension()
        .and_then(|e| e.to_str())
        .map(|s| s.to_ascii_lowercase())
        .unwrap_or_default();
    if !matches!(ext.as_str(), "jpg" | "jpeg" | "webp") {
        return None;
    }
    let ffmpeg = vcue_splice::find_ffmpeg_bin().ok()?;
    let tw = max_dim.clamp(64, 672);
    let th = ((tw * 9) / 16).max(36);
    let out = std::process::Command::new(ffmpeg)
        .args([
            "-v",
            "error",
            "-i",
        ])
        .arg(&path)
        .args([
            "-frames:v",
            "1",
            "-vf",
            &format!("scale={tw}:{th}:force_original_aspect_ratio=decrease,pad={tw}:{th}:(ow-iw)/2:(oh-ih)/2:black"),
            "-f",
            "rawvideo",
            "-pix_fmt",
            "rgb24",
            "pipe:1",
        ])
        .output()
        .ok()?;
    let expected = (tw as usize) * (th as usize) * 3;
    if out.status.success() && out.stdout.len() >= expected {
        RgbFrame::new(tw, th, out.stdout[..expected].to_vec()).ok()
    } else {
        None
    }
}

/// Load a character sheet PNG view from disk and downscale if needed to stay RSS-friendly.
pub(crate) fn load_sheet_view_thumbnail(workspace_dir: &Path, fref: &FileRef) -> Option<RgbFrame> {
    load_bounded_png_thumbnail(workspace_dir, fref, MAX_SHEET_THUMB_DIM)
}
