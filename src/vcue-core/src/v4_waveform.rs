//! Lightweight full-chapter audio waveform and timeline metadata for V0 Unified Main Screen.
//!
//! Computes `<= 960` normalized peak buckets (`< 4 KiB` RAM) in `< 100 ms` by stride-sampling
//! WAV data chunks directly from disk without ever loading full-chapter uncompressed PCM.
//! Respects `compute_god_bgm_mute_windows` so God's word spans have exact `0.0` music peaks.

use crate::v4_bgm_duck::compute_bgm_duck_and_dip_windows;
use crate::v4_bgm_ops::{is_god_speaker, DEFAULT_CHAPTER_BGM_GAIN_DB};
use crate::v4_workflow::{line_audio_duration_frames, resolve_workspace_path};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::fs::File;
use std::path::Path;
use vcue_audio::evaluate_waveform_window_gain;
use vcue_audio::wav::{read_wav_frames_f32, read_wav_header, WavHeader};
use vcue_model::{effective_shot_part_label, ProjectV4};

pub const MAX_WAVEFORM_BUCKETS: usize = 960;
const PROBE_FRAMES_PER_BUCKET: usize = 48;
const WAVE_DB_FLOOR: f32 = -56.0;
const WAVE_DB_CEIL: f32 = -10.0;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct WaveMusicSpan {
    pub region_id: String,
    pub label: String,
    pub color_index: usize,
    pub start_frac: f32,
    pub end_frac: f32,
    pub start_sec: f64,
    pub end_sec: f64,
}

/// Speaker-tagged dialogue voice segment on the chapter timeline.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct WaveVoiceSegment {
    pub shot_id: String,
    pub line_id: String,
    pub speaker: String,
    #[serde(default)]
    pub voice_id: String,
    #[serde(default)]
    pub text_preview: String,
    pub start_frame: u32,
    pub end_frame: u32,
    pub shot_end_frame: u32,
    pub start_frac: f32,
    pub end_frac: f32,
    pub shot_end_frac: f32,
    #[serde(default)]
    pub start_sec: f64,
    #[serde(default)]
    pub end_sec: f64,
    #[serde(default)]
    pub has_audio_duration: bool,
    #[serde(default)]
    pub overflows_shot: bool,
    #[serde(default)]
    pub overlaps_other: bool,
}

#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
pub struct ChapterWaveformSummary {
    pub total_frames: u32,
    pub total_sec: f64,
    pub fps: u32,
    /// Normalized peak amplitudes in `0.0..=1.0`, length `<= 960` (`< 4 KiB`).
    pub peaks: Vec<f32>,
    pub music_spans: Vec<WaveMusicSpan>,
    /// Normalized `(start_frac, end_frac)` windows where God speaks (music muted to `0.0`).
    pub god_windows: Vec<(f32, f32)>,
    /// Normalized `(start_frac, end_frac)` windows where dialogue/voice lines occur.
    pub voice_windows: Vec<(f32, f32)>,
    /// Normalized `(start_frac, act_label)` act boundary ticks across the chapter.
    pub act_borders: Vec<(f32, String)>,
    /// Normalized `(start_frac, part_label)` Part (`부`) boundary ticks across the chapter.
    #[serde(default)]
    pub part_borders: Vec<(f32, String)>,
    /// Voice-only dB-scale peaks (`-56.0 dB .. -10.0 dB` mapped linearly to `0.0..=1.0`).
    #[serde(default)]
    pub voice_peaks_db: Vec<f32>,
    /// Music-only dB-scale peaks (`-56.0 dB .. -10.0 dB` mapped linearly to `0.0..=1.0`),
    /// reflecting God-ducking (`under_god_db`) and explicit `bgm_dips` attenuation.
    #[serde(default)]
    pub music_peaks_db: Vec<f32>,
    /// Explicit BGM dip bands `(start_frac, end_frac, db)` across the chapter.
    #[serde(default)]
    pub dip_windows: Vec<(f32, f32, f32)>,
    /// Configured smooth God-ducking target level in dB (`None` = legacy hard-mute).
    #[serde(default)]
    pub god_duck_db: Option<f32>,
    /// Speaker-attributed voice segments (with shot overflow & overlap flags) across the chapter.
    #[serde(default)]
    pub voice_segments: Vec<WaveVoiceSegment>,
}

impl ChapterWaveformSummary {
    /// Returns the active `WaveMusicSpan` covering normalized chapter position `frac`,
    /// or `None` if inside a hard-mute God-speech silence band or outside all music spans.
    pub fn active_music_at(&self, frac: f32) -> Option<&WaveMusicSpan> {
        let f = frac.clamp(0.0, 1.0);
        if self.god_duck_db.is_none()
            && self
                .god_windows
                .iter()
                .any(|&(gs, ge)| f >= gs && f < ge)
        {
            return None;
        }
        self.music_spans
            .iter()
            .find(|s| f >= s.start_frac && f < s.end_frac)
            .or_else(|| {
                self.music_spans
                    .iter()
                    .find(|s| f >= s.start_frac && f <= s.end_frac)
            })
    }
}

fn db_to_linear(db: f32) -> f32 {
    if !db.is_finite() {
        return 1.0;
    }
    10.0_f32.powf(db.clamp(-48.0, 12.0) / 20.0)
}

fn linear_amp_to_db_norm(amp: f32) -> f32 {
    if !amp.is_finite() || amp <= 0.0 {
        return 0.0;
    }
    let db = 20.0 * amp.log10();
    if db <= WAVE_DB_FLOOR {
        return 0.0;
    }
    ((db - WAVE_DB_FLOOR) / (WAVE_DB_CEIL - WAVE_DB_FLOOR)).clamp(0.0, 1.0)
}

fn compute_bucket_moving_rms_db(linear_peaks: &[f32], total_sec: f64) -> Vec<f32> {
    let n = linear_peaks.len();
    if n == 0 || total_sec <= 0.0 {
        return Vec::new();
    }
    let bucket_sec = total_sec / (n as f64);
    let half_win = ((1.0 / bucket_sec).round() as usize).max(1);
    let mut prefix = Vec::with_capacity(n + 1);
    prefix.push(0.0_f64);
    let mut acc = 0.0_f64;
    for &p in linear_peaks {
        let rms_est = (p as f64) * std::f64::consts::FRAC_1_SQRT_2;
        acc += rms_est * rms_est;
        prefix.push(acc);
    }
    let mut out = Vec::with_capacity(n);
    for i in 0..n {
        let lo = i.saturating_sub(half_win);
        let hi = (i + half_win + 1).min(n);
        let avg_msq = (prefix[hi] - prefix[lo]) / ((hi - lo).max(1) as f64);
        out.push((10.0 * (avg_msq + 1e-9).log10()) as f32);
    }
    out
}

/// Stride-sample a WAV span into `peaks[b0..b1]` using bounded stack-small scratch buffers.
/// Never reads the full WAV into RAM: reads at most ~48 frames per bucket (`< 240 KiB` total).
#[allow(clippy::too_many_arguments)]
fn sample_wav_span_into_peaks(
    path: &Path,
    span_start_sec: f64,
    span_end_sec: f64,
    source_in_ms: u64,
    source_out_ms: Option<u64>,
    loop_audio: bool,
    gain_linear: f32,
    total_sec: f64,
    peaks: &mut [f32],
    raw_buf: &mut Vec<u8>,
    f32_buf: &mut Vec<f32>,
) -> bool {
    if peaks.is_empty() || total_sec <= 0.0 || span_end_sec <= span_start_sec {
        return false;
    }
    let Ok(header) = read_wav_header(path) else {
        return false;
    };
    if header.total_frames == 0 || header.sample_rate == 0 || header.channels == 0 {
        return false;
    }
    let Ok(mut file) = File::open(path) else {
        return false;
    };
    let path_label = path.to_string_lossy();
    let sr = header.sample_rate as f64;
    let src_in_f = (((source_in_ms as f64) / 1000.0) * sr).round().max(0.0) as u64;
    let src_out_f = source_out_ms
        .map(|ms| (((ms as f64) / 1000.0) * sr).round().max(0.0) as u64)
        .unwrap_or(header.total_frames)
        .min(header.total_frames);
    if src_out_f <= src_in_f {
        return false;
    }
    let src_span_frames = src_out_f - src_in_f;

    let n = peaks.len();
    let b_start = ((span_start_sec / total_sec) * (n as f64))
        .floor()
        .clamp(0.0, (n.saturating_sub(1)) as f64) as usize;
    let b_end = ((span_end_sec / total_sec) * (n as f64))
        .ceil()
        .clamp(0.0, n as f64) as usize;
    if b_end <= b_start {
        return false;
    }

    let bucket_sec = total_sec / (n as f64);
    let bucket_src_frames = ((bucket_sec * sr).round() as u64).max(1);
    let ch = header.channels as usize;
    let mut wrote_any = false;

    for b in b_start..b_end {
        let t_sec = ((b as f64) + 0.5) * bucket_sec;
        if t_sec < span_start_sec || t_sec > span_end_sec {
            continue;
        }
        let rel_sec = (t_sec - span_start_sec).max(0.0);
        let rel_f = (rel_sec * sr).round() as u64;
        let base_f = if loop_audio {
            src_in_f + (rel_f % src_span_frames)
        } else {
            if rel_f >= src_span_frames {
                continue;
            }
            src_in_f + rel_f
        };

        // Sample up to 2 short windows inside this bucket so peaks accurately reflect energy.
        let mut bucket_peak = 0.0_f32;
        let probes = if bucket_src_frames > (PROBE_FRAMES_PER_BUCKET as u64) * 3 {
            [0u64, bucket_src_frames / 2]
        } else {
            [0u64, 0u64]
        };
        let probe_count = if probes[1] > 0 { 2 } else { 1 };
        for &offset in &probes[..probe_count] {
            let probe_f = if loop_audio {
                src_in_f + ((rel_f + offset) % src_span_frames)
            } else {
                (base_f + offset).min(src_out_f.saturating_sub(1))
            };
            let max_avail = src_out_f.saturating_sub(probe_f) as usize;
            let want = max_avail.min(PROBE_FRAMES_PER_BUCKET);
            if want == 0 {
                continue;
            }
            if let Ok(read) = read_wav_frames_f32(
                &mut file,
                &path_label,
                &header,
                probe_f,
                want,
                raw_buf,
                f32_buf,
            ) {
                for frame_idx in 0..read {
                    let base = frame_idx * ch;
                    let mut mono = 0.0_f32;
                    for c in 0..ch {
                        mono += f32_buf[base + c].abs();
                    }
                    let amp = (mono / (ch as f32)) * gain_linear;
                    if amp > bucket_peak {
                        bucket_peak = amp;
                    }
                }
            }
        }
        let clamped = bucket_peak.clamp(0.0, 1.0);
        if clamped > peaks[b] {
            peaks[b] = clamped;
            wrote_any = true;
        }
    }

    wrote_any
}

fn header_color_key(region_id: &str, candidate_id: Option<&str>, audio_path: &str) -> String {
    if let Some(cid) = candidate_id.filter(|s| !s.trim().is_empty()) {
        return cid.to_string();
    }
    if !audio_path.trim().is_empty() {
        return audio_path.to_string();
    }
    region_id.to_string()
}

/// Compute a lightweight full-chapter waveform summary (`<= 960` buckets, `< 4 KiB` peaks)
/// including BGM music spans, God-speech silence windows (with exact `0.0` peaks), voice
/// activity windows, and Act border ticks.
pub fn compute_chapter_waveform_summary(
    workspace_dir: &Path,
    project: &ProjectV4,
    requested_buckets: usize,
) -> ChapterWaveformSummary {
    let buckets = requested_buckets.clamp(32, MAX_WAVEFORM_BUCKETS);
    let fps = project.chapter.fps.max(1);
    let fps_f = fps as f64;
    let spans = project.computed_shot_spans();
    let total_frames = spans.last().map(|s| s.end_frame).unwrap_or(0);
    if total_frames == 0 || spans.is_empty() {
        return ChapterWaveformSummary {
            total_frames: 0,
            total_sec: 0.0,
            fps,
            peaks: vec![0.0; buckets],
            voice_peaks_db: vec![0.0; buckets],
            music_peaks_db: vec![0.0; buckets],
            ..Default::default()
        };
    }

    let total_sec = (total_frames as f64) / fps_f;
    let total_f32 = total_frames as f32;

    // 1. Act & Part borders from shot transitions
    let mut act_borders: Vec<(f32, String)> = Vec::new();
    let mut part_borders: Vec<(f32, String)> = Vec::new();
    let mut last_act: Option<&str> = None;
    let mut last_part: Option<String> = None;
    for span in &spans {
        if let Some(shot) = project.shot(&span.shot_id) {
            let start_frac = (span.start_frame as f32 / total_f32).clamp(0.0, 1.0);
            if let Some(ref act_lbl) = shot.act_label {
                let trimmed = act_lbl.trim();
                if !trimmed.is_empty() && last_act != Some(trimmed) {
                    last_act = Some(trimmed);
                    act_borders.push((start_frac, trimmed.to_string()));
                }
            }
            if let Some(part_lbl) = effective_shot_part_label(shot) {
                if last_part.as_deref() != Some(part_lbl.as_str()) {
                    last_part = Some(part_lbl.clone());
                    part_borders.push((start_frac, part_lbl));
                }
            }
        }
    }

    // 2. God mute/duck windows and explicit dip windows
    let god_duck_db = project.chapter.bgm_mix.as_ref().and_then(|c| c.under_god_db);
    let exported_spans: Vec<(String, u32, u32)> = spans
        .iter()
        .map(|s| (s.shot_id.clone(), s.start_frame, s.end_frame))
        .collect();
    let all_duck_windows =
        compute_bgm_duck_and_dip_windows(Some(workspace_dir), project, &exported_spans, fps);
    let mut dip_windows: Vec<(f32, f32, f32)> = Vec::new();
    for dip in &project.chapter.bgm_dips {
        if let Some((sf, ef)) = project.resolve_bgm_dip_frames(dip) {
            let s = (sf as f32 / total_f32).clamp(0.0, 1.0);
            let e = (ef as f32 / total_f32).clamp(0.0, 1.0);
            if e > s {
                dip_windows.push((s, e, dip.db));
            }
        }
    }
    let god_win_count = all_duck_windows.len().saturating_sub(dip_windows.len());
    let mut god_windows: Vec<(f32, f32)> = all_duck_windows[..god_win_count]
        .iter()
        .filter_map(|w| {
            let s = ((w.start_ms as f64) / 1000.0 / total_sec).clamp(0.0, 1.0) as f32;
            let e = ((w.end_ms as f64) / 1000.0 / total_sec).clamp(0.0, 1.0) as f32;
            (e > s).then_some((s, e))
        })
        .collect();
    // Also check chapter.script for God voice entries if a project has script entries without lines
    if god_windows.is_empty() && !project.chapter.script.is_empty() {
        let mut cur_range: Option<(u32, u32)> = None;
        for span in &spans {
            let has_god = project.chapter.script.iter().any(|e| {
                e.shot_id.as_deref() == Some(span.shot_id.as_str())
                    && e.say != "subtitle_only"
                    && is_god_speaker(&e.speaker)
            });
            if has_god {
                match cur_range {
                    Some((_, ref mut ce)) => *ce = (*ce).max(span.end_frame),
                    None => cur_range = Some((span.start_frame, span.end_frame)),
                }
            } else if let Some((gs, ge)) = cur_range.take() {
                god_windows.push((
                    (gs as f32 / total_f32).clamp(0.0, 1.0),
                    (ge as f32 / total_f32).clamp(0.0, 1.0),
                ));
            }
        }
        if let Some((gs, ge)) = cur_range.take() {
            god_windows.push((
                (gs as f32 / total_f32).clamp(0.0, 1.0),
                (ge as f32 / total_f32).clamp(0.0, 1.0),
            ));
        }
    }

    // 3. Voice windows & speaker-attributed voice segments across assigned lines
    let mut voice_windows: Vec<(f32, f32)> = Vec::new();
    let mut voice_segments: Vec<WaveVoiceSegment> = Vec::new();
    for span in &spans {
        let Some(shot) = project.shot(&span.shot_id) else {
            continue;
        };
        let shot_end_frac = (span.end_frame as f32 / total_f32).clamp(0.0, 1.0);
        for lref in &shot.lines {
            let Some(line) = project.line(&lref.line_id).filter(|l| !l.subtitle_only) else {
                continue;
            };
            let start_f = span
                .start_frame
                .saturating_add(lref.offset_frames.min(span.duration_frames));
            let actual_dur = line_audio_duration_frames(workspace_dir, line, fps);
            let has_audio_duration = actual_dur.is_some();
            let line_dur = actual_dur
                .unwrap_or_else(|| span.duration_frames.saturating_sub(lref.offset_frames).max(1));
            let raw_end_f = start_f.saturating_add(line_dur);
            let overflows_shot = has_audio_duration && raw_end_f > span.end_frame;
            let end_f = raw_end_f.min(total_frames);
            if end_f > start_f {
                let start_frac = (start_f as f32 / total_f32).clamp(0.0, 1.0);
                let end_frac = (end_f as f32 / total_f32).clamp(0.0, 1.0);
                voice_windows.push((start_frac, end_frac));
                let text_preview: String = line.text.trim().chars().take(48).collect();
                voice_segments.push(WaveVoiceSegment {
                    shot_id: span.shot_id.clone(),
                    line_id: line.id.clone(),
                    speaker: line.speaker.clone(),
                    voice_id: line.voice_id.clone(),
                    text_preview,
                    start_frame: start_f,
                    end_frame: end_f,
                    shot_end_frame: span.end_frame,
                    start_frac,
                    end_frac,
                    shot_end_frac,
                    start_sec: (start_f as f64) / fps_f,
                    end_sec: (end_f as f64) / fps_f,
                    has_audio_duration,
                    overflows_shot,
                    overlaps_other: false,
                });
            }
        }
    }
    voice_segments.sort_by_key(|seg| (seg.start_frame, seg.end_frame));
    for i in 0..voice_segments.len() {
        for j in (i + 1)..voice_segments.len() {
            if voice_segments[j].start_frame >= voice_segments[i].end_frame {
                break;
            }
            if voice_segments[i].start_frame < voice_segments[j].end_frame {
                voice_segments[i].overlaps_other = true;
                voice_segments[j].overlaps_other = true;
            }
        }
    }

    // 4. BGM music spans & stride-sampled music-only linear peaks
    let mut music_linear = vec![0.0_f32; buckets];
    let mut raw_buf = Vec::with_capacity(PROBE_FRAMES_PER_BUCKET * 8);
    let mut f32_buf = Vec::with_capacity(PROBE_FRAMES_PER_BUCKET * 2);
    let mut music_spans: Vec<WaveMusicSpan> = Vec::new();
    let mut any_bgm_wav_sampled = false;

    if !project.chapter.bgm_regions.is_empty() {
        let mut color_map: BTreeMap<String, usize> = BTreeMap::new();
        for region in &project.chapter.bgm_regions {
            let Some((sf, ef)) = project.resolve_bgm_region_frames(region) else {
                continue;
            };
            if ef <= sf {
                continue;
            }
            let ckey = header_color_key(
                &region.id,
                region.candidate_id.as_deref(),
                &region.audio.path,
            );
            let next_idx = color_map.len();
            let color_index = *color_map.entry(ckey).or_insert(next_idx);
            let label = region
                .candidate_id
                .as_deref()
                .and_then(|cid| project.chapter.bgm_candidate(cid))
                .map(|c| c.label.clone())
                .unwrap_or_else(|| region.id.clone());

            let start_sec = (sf as f64) / fps_f;
            let end_sec = (ef as f64) / fps_f;
            let start_frac = (sf as f32 / total_f32).clamp(0.0, 1.0);
            let end_frac = (ef as f32 / total_f32).clamp(0.0, 1.0);
            music_spans.push(WaveMusicSpan {
                region_id: region.id.clone(),
                label,
                color_index,
                start_frac,
                end_frac,
                start_sec,
                end_sec,
            });

            let wav_abs = resolve_workspace_path(workspace_dir, &region.audio.path);
            if wav_abs.is_file() {
                if sample_wav_span_into_peaks(
                    &wav_abs,
                    start_sec,
                    end_sec,
                    region.source_in_ms,
                    region.source_out_ms,
                    false,
                    db_to_linear(region.gain_db),
                    total_sec,
                    &mut music_linear,
                    &mut raw_buf,
                    &mut f32_buf,
                ) {
                    any_bgm_wav_sampled = true;
                }
            }
        }
    } else if let Some(sel) = project.chapter.selected_bgm_candidate() {
        music_spans.push(WaveMusicSpan {
            region_id: sel.id.clone(),
            label: sel.label.clone(),
            color_index: 0,
            start_frac: 0.0,
            end_frac: 1.0,
            start_sec: 0.0,
            end_sec: total_sec,
        });
        let wav_abs = resolve_workspace_path(workspace_dir, &sel.audio.path);
        if wav_abs.is_file() {
            if sample_wav_span_into_peaks(
                &wav_abs,
                0.0,
                total_sec,
                0,
                None,
                true,
                db_to_linear(DEFAULT_CHAPTER_BGM_GAIN_DB),
                total_sec,
                &mut music_linear,
                &mut raw_buf,
                &mut f32_buf,
            ) {
                any_bgm_wav_sampled = true;
            }
        }
    }

    // Apply God hard-mute / smooth ducking + explicit dips + quiet-lift onto music_linear
    if any_bgm_wav_sampled && !all_duck_windows.is_empty() {
        let own_db_buckets = compute_bucket_moving_rms_db(&music_linear, total_sec);
        let bucket_sec = total_sec / (buckets as f64);
        for (b, slot) in music_linear.iter_mut().enumerate() {
            let t_sec = ((b as f64) + 0.5) * bucket_sec;
            let own = own_db_buckets.get(b).copied().unwrap_or(-90.0);
            let win_gain = evaluate_waveform_window_gain(t_sec, own, &all_duck_windows);
            *slot = (*slot * win_gain).clamp(0.0, 1.0);
        }
    }
    let n_f = buckets as f32;
    if god_duck_db.is_none() {
        for (b, slot) in music_linear.iter_mut().enumerate() {
            let mid = ((b as f32) + 0.5) / n_f;
            if god_windows.iter().any(|&(gs, ge)| mid >= gs && mid < ge) {
                *slot = 0.0;
            }
        }
    }

    // 5. Voice-only linear peaks across all assigned non-subtitle-only line WAVs
    let mut voice_linear = vec![0.0_f32; buckets];
    for span in &spans {
        let Some(shot) = project.shot(&span.shot_id) else {
            continue;
        };
        for lref in &shot.lines {
            let Some(line) = project.line(&lref.line_id).filter(|l| !l.subtitle_only) else {
                continue;
            };
            let Some(ref audio) = line.audio else {
                continue;
            };
            let wav_abs = resolve_workspace_path(workspace_dir, &audio.path);
            if !wav_abs.is_file() {
                continue;
            }
            let Ok(hdr) = read_wav_header(&wav_abs) else {
                continue;
            };
            let dur = hdr.duration_sec();
            if dur <= 0.0 {
                continue;
            }
            let start_sec =
                (span.start_frame.saturating_add(lref.offset_frames) as f64) / fps_f;
            let end_sec = (start_sec + dur).min(total_sec);
            let _ = sample_wav_span_into_peaks(
                &wav_abs,
                start_sec,
                end_sec,
                0,
                None,
                false,
                1.0,
                total_sec,
                &mut voice_linear,
                &mut raw_buf,
                &mut f32_buf,
            );
        }
    }

    let voice_peaks_db: Vec<f32> = voice_linear
        .iter()
        .map(|&a| linear_amp_to_db_norm(a))
        .collect();
    let music_peaks_db: Vec<f32> = music_linear
        .iter()
        .map(|&a| linear_amp_to_db_norm(a))
        .collect();

    // 6. Backward-compatible `peaks` (exact 0.0 inside hard-mute God windows)
    let mut peaks = if any_bgm_wav_sampled {
        music_linear
    } else {
        let mut fallback = voice_linear;
        if god_duck_db.is_none() {
            for (b, slot) in fallback.iter_mut().enumerate() {
                let mid = ((b as f32) + 0.5) / n_f;
                if god_windows.iter().any(|&(gs, ge)| mid >= gs && mid < ge) {
                    *slot = 0.0;
                }
            }
        }
        fallback
    };

    // Normalize non-zero peaks gently so quiet tracks remain clearly legible in the waveform
    let max_peak = peaks.iter().copied().fold(0.0_f32, f32::max);
    if max_peak > 1e-4 && max_peak < 0.85 {
        let scale = (0.92 / max_peak).min(6.0);
        for p in &mut peaks {
            *p = (*p * scale).clamp(0.0, 1.0);
        }
    }

    let _ = WavHeader::duration_sec; // keep WavHeader import cleanly referenced
    ChapterWaveformSummary {
        total_frames,
        total_sec,
        fps,
        peaks,
        music_spans,
        god_windows,
        voice_windows,
        act_borders,
        part_borders,
        voice_peaks_db,
        music_peaks_db,
        dip_windows,
        god_duck_db,
        voice_segments,
    }
}
