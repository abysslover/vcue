//! Strict BT.709 chapter MP4 export engine with:
//! - Strict on-disk existence + SHA-256 integrity checks for all active takes, voice WAVs, and BGM WAVs
//! - Explicit `ExportMode::FinalMaster` vs `ExportMode::DraftPreview` gating (mock takes & missing/stale voices)
//! - Atomic temp-file encoding + verified probe + rename (`P0-6`), never clobbering existing MP4 on cancel/error
//! - Frame-accurate `Take.in_frame` trimming (`trim=start_frame=..:end_frame=..`)
//! - Exact probed frame verification (`probed_frames == total_frames && total_frames > 0`).

use crate::v4_bgm_duck::compute_bgm_duck_and_dip_windows;
use crate::v4_bgm_ops::{
    build_selected_bgm_mix_span, resolve_bgm_regions_to_mix_spans,
    validate_selected_bgm_candidate_for_export, DEFAULT_CHAPTER_BGM_DUCK_DB,
};
use crate::v4_draft_slate::{
    build_unique_temp_mp4_path, ensure_draft_slate_png, push_ffmpeg_entry_input_and_filter,
    ExportVideoEntry,
};
pub(crate) use crate::v4_export_part::normalize_abs_path;
use crate::v4_export_part::{
    bgm_region_overlaps_window, collect_protected_project_paths, part_original_window,
    resolve_bgm_regions_for_part_export, select_spans_for_part,
};
use crate::v4_subtitles::{build_chapter_srt_string, write_srt_atomic};
use crate::v4_workflow::{resolve_workspace_path, validate_chapter_line_timings};
use serde::{Deserialize, Serialize};
use std::collections::BTreeSet;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::AtomicBool;
use vcue_audio::{build_chapter_audio_mix_with_stems, VoiceMixSpan};
use vcue_model::{is_mock_asset_path, sha256_file, ProjectV4};
use vcue_splice::{
    check_cancelled, find_ffmpeg_bin, probe_video_info_cancellable, run_command_cancellable,
};

const EXPORT_AUDIO_SAMPLE_RATE: u32 = 48_000;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ExportMode {
    FinalMaster,
    DraftPreview,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ChapterExportReport {
    pub output_mp4: PathBuf,
    pub master_wav: PathBuf,
    pub total_frames: u32,
    pub probed_frames: u32,
    pub unapproved_shots: Vec<String>,
    pub shot_take_ids: Vec<(String, String)>,
    pub voice_count: usize,
    pub bgm_count: usize,
    pub verified_ok: bool,
    pub mode: ExportMode,
    pub has_mock_takes: bool,
    #[serde(default)]
    pub has_mock_assets: bool,
    pub missing_voice_lines: Vec<String>,
    #[serde(default)]
    pub unassigned_lines: Vec<String>,
    #[serde(default)]
    pub duration_warnings: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub output_srt: Option<PathBuf>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub voice_stem_wav: Option<PathBuf>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub bgm_stem_wav: Option<PathBuf>,
}

/// Canonical alias for v0.0.4 chapter export reports used by CLI and GUI callers.
pub type V4ExportReport = ChapterExportReport;

/// Export the chapter timeline's selected takes in strict `ExportMode::FinalMaster`.
pub fn export_v4_chapter(
    root: &Path,
    project: &ProjectV4,
    out_mp4: &Path,
) -> Result<V4ExportReport, String> {
    export_v4_chapter_with_options(root, project, out_mp4, ExportMode::FinalMaster, false, None)
}

/// Cancellable `ExportMode::FinalMaster` chapter export.
pub fn export_v4_chapter_with_cancel(
    root: &Path,
    project: &ProjectV4,
    out_mp4: &Path,
    cancel: Option<&AtomicBool>,
) -> Result<V4ExportReport, String> {
    export_v4_chapter_with_options(
        root,
        project,
        out_mp4,
        ExportMode::FinalMaster,
        false,
        cancel,
    )
}

fn verify_file_sha256(abs: &Path, expected_sha: &str, label: &str, rel_path: &str) -> Result<(), String> {
    let actual_sha = sha256_file(abs)
        .map_err(|e| format!("failed to compute SHA-256 for {label} ({}): {e}", abs.display()))?;
    if actual_sha != expected_sha {
        return Err(format!(
            "{label} 파일 무결성(SHA-256) 불일치: '{rel_path}' (expected={expected_sha}, actual={actual_sha})"
        ));
    }
    Ok(())
}

/// Cancellable chapter export delegating to [`export_v4_chapter_with_options`] with
/// `allow_overwrite = false`.
pub fn export_v4_chapter_with_mode(
    root: &Path,
    project: &ProjectV4,
    out_mp4: &Path,
    mode: ExportMode,
    cancel: Option<&AtomicBool>,
) -> Result<V4ExportReport, String> {
    export_v4_chapter_with_options(root, project, out_mp4, mode, false, cancel)
}

/// Cancellable chapter export enforcing strict SHA-256 integrity, delegating to
/// [`export_v4_chapter_for_part`] with `part_filter = None`.
pub fn export_v4_chapter_with_options(
    root: &Path,
    project: &ProjectV4,
    out_mp4: &Path,
    mode: ExportMode,
    allow_overwrite: bool,
    cancel: Option<&AtomicBool>,
) -> Result<V4ExportReport, String> {
    export_v4_chapter_for_part(root, project, out_mp4, mode, allow_overwrite, None, cancel)
}

/// Cancellable chapter (or single Part `부`) export enforcing strict SHA-256 integrity in both
/// `FinalMaster` and `DraftPreview`, blocking mock takes/assets, timing/overlap violations, and
/// missing/stale voices in `FinalMaster`, slicing timeline/subtitles/BGM cleanly when
/// `part_filter` is `Some(...)`, and encoding atomically via a sibling temp MP4.
pub fn export_v4_chapter_for_part(
    root: &Path,
    project: &ProjectV4,
    out_mp4: &Path,
    mode: ExportMode,
    allow_overwrite: bool,
    part_filter: Option<&str>,
    cancel: Option<&AtomicBool>,
) -> Result<V4ExportReport, String> {
    check_cancelled(cancel).map_err(|e| format!("chapter export cancelled: {e}"))?;
    project
        .validate()
        .map_err(|e| format!("cannot export invalid project: {e}"))?;

    let protected_paths = collect_protected_project_paths(root, project);
    let norm_out = normalize_abs_path(out_mp4);
    let norm_root = normalize_abs_path(root);
    let is_root_vcue_json = norm_out.parent() == Some(norm_root.as_path())
        && norm_out
            .file_name()
            .and_then(|n| n.to_str())
            .is_some_and(|n| n.starts_with("vcue_") && n.ends_with(".json"));
    if protected_paths.contains(&norm_out) || is_root_vcue_json {
        return Err(format!(
            "refusing to export over project-referenced asset file '{}'",
            out_mp4.display()
        ));
    }

    let norm_exports_dir = normalize_abs_path(&root.join("exports"));
    let inside_exports = norm_out.starts_with(&norm_exports_dir);
    if (norm_out.exists() || out_mp4.exists()) && !inside_exports && !allow_overwrite {
        return Err(format!(
            "refusing to overwrite existing file '{}' outside exports/ (pass --overwrite to replace non-project files)",
            out_mp4.display()
        ));
    }

    let part_filter_clean = part_filter.map(str::trim).filter(|s| !s.is_empty());
    let spans = select_spans_for_part(project, part_filter_clean)?;
    let (part_orig_start, part_orig_end) = part_original_window(&spans);
    let selected_shot_set: BTreeSet<&str> = spans.iter().map(|s| s.shot_id.as_str()).collect();
    let fps = project.chapter.fps.max(1);
    if spans.iter().map(|s| s.duration_frames).sum::<u32>() == 0 {
        return Err("chapter total_frames must be > 0".to_string());
    }

    let unassigned_lines = project.unassigned_line_ids();
    let mut unapproved_shots = Vec::new();
    let mut shot_take_ids = Vec::with_capacity(spans.len());
    // (shot_id, take_id, Option<(video_abs, in_frame, take_frame_count)>, planned_frames)
    let mut validated_shots: Vec<(String, String, Option<(PathBuf, u32, u32)>, u32)> =
        Vec::with_capacity(spans.len());
    // (shot_idx, audio_abs, offset_frames)
    let mut pending_voices: Vec<(usize, PathBuf, u32)> = Vec::new();
    let mut has_mock_takes = false;
    let mut has_mock_assets = false;
    let mut missing_voice_lines = Vec::new();

    for (shot_order_idx, span) in spans.iter().enumerate() {
        let shot = project
            .shot(&span.shot_id)
            .ok_or_else(|| format!("missing shot '{}'", span.shot_id))?;
        if let Some(selected_id) = shot.selected_take_id.as_deref() {
            if !shot.is_selected_approved() {
                unapproved_shots.push(shot.id.clone());
            }
            let take = project.take(selected_id).ok_or_else(|| {
                format!(
                    "shot '{}' selected take '{}' not found",
                    shot.id, selected_id
                )
            })?;
            let video_abs = resolve_workspace_path(root, &take.video.path);
            if !video_abs.is_file() {
                return Err(format!(
                    "selected take '{}' video missing: {}",
                    take.id,
                    video_abs.display()
                ));
            }
            verify_file_sha256(&video_abs, &take.video.sha256, "영상", &take.video.path)?;

            if project.is_take_mock_or_derived(&take.id) {
                has_mock_takes = true;
                has_mock_assets = true;
                if mode == ExportMode::FinalMaster {
                    return Err(format!(
                        "최종본 내보내기 차단: 목업(합성) 산출물(영상/음성/BGM 또는 파생 테이크)이 포함되어 있습니다 (초안 시사용 내보내기를 사용하세요): shot='{}', take='{}'",
                        shot.id, take.id
                    ));
                }
            }

            shot_take_ids.push((shot.id.clone(), take.id.clone()));
            validated_shots.push((
                shot.id.clone(),
                take.id.clone(),
                Some((video_abs, take.in_frame, take.frame_count)),
                span.duration_frames,
            ));
        } else {
            if mode == ExportMode::FinalMaster {
                return Err(format!("shot '{}' has no selected_take_id", shot.id));
            }
            unapproved_shots.push(shot.id.clone());
            has_mock_takes = true;
            has_mock_assets = true;
            shot_take_ids.push((shot.id.clone(), "draft_slate".to_string()));
            validated_shots.push((
                shot.id.clone(),
                "draft_slate".to_string(),
                None,
                span.duration_frames,
            ));
        }

        for line_ref in &shot.lines {
            let line = project.line(&line_ref.line_id).ok_or_else(|| {
                format!(
                    "shot '{}' references unknown line '{}'",
                    shot.id, line_ref.line_id
                )
            })?;
            if line.subtitle_only {
                continue;
            }
            let Some(audio_ref) = &line.audio else {
                if !missing_voice_lines.iter().any(|id| id == &line.id) {
                    missing_voice_lines.push(line.id.clone());
                }
                if mode == ExportMode::FinalMaster {
                    return Err(format!(
                        "최종본 내보내기 차단: 음성 누락 또는 대사 변경 미반영 (shot='{}', line='{}': 음성 파일 없음)",
                        shot.id, line.id
                    ));
                }
                continue;
            };
            if mode == ExportMode::FinalMaster && line.is_audio_stale_for_text() {
                return Err(format!(
                    "최종본 내보내기 차단: 음성 누락 또는 대사 변경 미반영 (shot='{}', line='{}': 대사 변경 후 음성 미갱신)",
                    shot.id, line.id
                ));
            }
            let audio_abs = resolve_workspace_path(root, &audio_ref.path);
            if !audio_abs.is_file() {
                return Err(format!(
                    "line '{}' audio missing: {}",
                    line.id,
                    audio_abs.display()
                ));
            }
            verify_file_sha256(&audio_abs, &audio_ref.sha256, "음성", &audio_ref.path)?;

            if is_mock_asset_path(&audio_ref.path) {
                has_mock_takes = true;
                has_mock_assets = true;
                if mode == ExportMode::FinalMaster {
                    return Err(format!(
                        "최종본 내보내기 차단: 목업(합성) 산출물(영상/음성/BGM 또는 파생 테이크)이 포함되어 있습니다 (초안 시사용 내보내기를 사용하세요): shot='{}', line='{}', audio='{}'",
                        shot.id, line.id, audio_ref.path
                    ));
                }
            }

            pending_voices.push((shot_order_idx, audio_abs, line_ref.offset_frames));
        }
    }

    for region in &project.chapter.bgm_regions {
        if part_filter_clean.is_some() {
            if bgm_region_overlaps_window(project, region, part_orig_start, part_orig_end)?
                .is_none()
            {
                continue;
            }
        } else {
            let _ = project
                .resolve_bgm_region_frames(region)
                .ok_or_else(|| format!("bgm_region '{}' failed to resolve frame range", region.id))?;
        }
        let audio_abs = resolve_workspace_path(root, &region.audio.path);
        if !audio_abs.is_file() {
            return Err(format!(
                "bgm_region '{}' audio missing: {}",
                region.id,
                audio_abs.display()
            ));
        }
        verify_file_sha256(&audio_abs, &region.audio.sha256, "BGM", &region.audio.path)?;
        if is_mock_asset_path(&region.audio.path) {
            has_mock_takes = true;
            has_mock_assets = true;
            if mode == ExportMode::FinalMaster {
                return Err(format!(
                    "최종본 내보내기 차단: 목업(합성) 산출물(영상/음성/BGM 또는 파생 테이크)이 포함되어 있습니다 (초안 시사용 내보내기를 사용하세요): bgm_region='{}', audio='{}'",
                    region.id, region.audio.path
                ));
            }
        }
    }

    let selected_bgm_abs = if project.chapter.bgm_regions.is_empty() {
        match validate_selected_bgm_candidate_for_export(
            root,
            project,
            mode == ExportMode::FinalMaster,
        )? {
            Some((abs, is_mock)) => {
                if is_mock {
                    has_mock_takes = true;
                    has_mock_assets = true;
                }
                Some(abs)
            }
            None => None,
        }
    } else {
        None
    };

    if mode == ExportMode::FinalMaster && part_filter_clean.is_none() && !unassigned_lines.is_empty()
    {
        return Err(format!(
            "최종본 내보내기 차단: 어느 샷에도 배정되지 않은 대사가 {}건 있습니다 ({})",
            unassigned_lines.len(),
            unassigned_lines.join(", ")
        ));
    }

    if mode == ExportMode::FinalMaster {
        let timing_violations: Vec<_> = validate_chapter_line_timings(root, project)
            .into_iter()
            .filter(|v| {
                part_filter_clean.is_none() || selected_shot_set.contains(v.shot_id.as_str())
            })
            .collect();
        if !timing_violations.is_empty() {
            return Err(format!(
                "최종본 내보내기 차단: {}",
                timing_violations
                    .into_iter()
                    .map(|v| v.message_ko)
                    .collect::<Vec<_>>()
                    .join("; ")
            ));
        }
    }

    check_cancelled(cancel).map_err(|e| format!("chapter export cancelled: {e}"))?;
    let ffmpeg = find_ffmpeg_bin().map_err(|e| format!("locate ffmpeg: {e}"))?;

    // Probe each selected take (or render a neutral-grey shot-ID slate PNG in DraftPreview when
    // no take exists yet) without mutating planned shot durations.
    let mut shot_video_entries: Vec<ExportVideoEntry> = Vec::with_capacity(validated_shots.len());
    // (shot_id, export_start_frame, out_shot_frames)
    let mut export_spans: Vec<(String, u32, u32)> = Vec::with_capacity(validated_shots.len());
    let mut duration_warnings = Vec::new();
    let mut export_cursor = 0u32;

    for (shot_id, take_id, maybe_video, planned_frames) in validated_shots {
        let Some((video_abs, in_frame, take_frame_count)) = maybe_video else {
            let png_abs = ensure_draft_slate_png(
                root,
                &shot_id,
                planned_frames,
                project.chapter.width,
                project.chapter.height,
            )?;
            export_spans.push((shot_id, export_cursor, planned_frames));
            shot_video_entries.push(ExportVideoEntry::DraftSlatePng {
                png_abs,
                out_shot_frames: planned_frames,
            });
            export_cursor = export_cursor.saturating_add(planned_frames);
            continue;
        };
        let probed_src = probe_video_info_cancellable(&ffmpeg, &video_abs, cancel)
            .map_err(|e| format!("probe selected take '{take_id}' ({}): {e}", video_abs.display()))?;
        let file_remaining = probed_src.frame_count.saturating_sub(in_frame);
        if file_remaining == 0 {
            return Err(format!(
                "selected take '{take_id}' for shot '{shot_id}' has no playable frames after in_frame={in_frame} (probed {} frames)",
                probed_src.frame_count
            ));
        }
        let take_playable = if take_frame_count > 0 {
            take_frame_count.min(file_remaining)
        } else {
            file_remaining
        };
        let src_fps = if probed_src.fps.is_finite() && probed_src.fps > 0.1 {
            probed_src.fps
        } else {
            fps as f64
        };
        let same_fps = (src_fps - fps as f64).abs() <= 0.05;
        let (src_trim_frames, out_shot_frames) = if same_fps {
            let n = take_playable.min(planned_frames).max(1);
            (n, n)
        } else {
            let max_out = ((take_playable as f64) * (fps as f64) / src_fps)
                .floor()
                .max(1.0) as u32;
            let out_f = max_out.min(planned_frames).max(1);
            let src_f = (((out_f as f64) * src_fps / (fps as f64)).ceil().max(1.0) as u32)
                .min(take_playable);
            (src_f, out_f)
        };
        if take_playable != planned_frames || out_shot_frames != planned_frames {
            duration_warnings.push(format!(
                "shot '{shot_id}' take '{take_id}' duration {take_playable}f differs from planned duration {planned_frames}f (exporting {out_shot_frames}f)"
            ));
        }
        export_spans.push((shot_id, export_cursor, out_shot_frames));
        shot_video_entries.push(ExportVideoEntry::RealTake {
            video_abs,
            in_frame,
            src_trim_frames,
            out_shot_frames,
            same_fps,
        });
        export_cursor = export_cursor.saturating_add(out_shot_frames);
    }

    let total_frames = export_cursor;
    if total_frames == 0 {
        return Err("exported chapter total_frames must be > 0".to_string());
    }

    let mut voice_spans = Vec::with_capacity(pending_voices.len());
    for (shot_order_idx, audio_abs, offset_frames) in pending_voices {
        let (_, export_start, _) = export_spans[shot_order_idx];
        let global_frame = export_start.saturating_add(offset_frames);
        voice_spans.push(VoiceMixSpan {
            audio_path: audio_abs,
            start_sec: (global_frame as f64) / (fps as f64),
        });
    }

    let exported_shot_ranges: Vec<(String, u32, u32)> = export_spans
        .iter()
        .map(|(sid, start, dur)| (sid.clone(), *start, start.saturating_add(*dur)))
        .collect();
    let god_mute_windows =
        compute_bgm_duck_and_dip_windows(Some(root), project, &exported_shot_ranges, fps);
    let total_duration_sec = (total_frames as f64) / (fps as f64);
    let selected_duck_db = project
        .chapter
        .bgm_mix
        .as_ref()
        .map(|c| c.under_talk_db)
        .unwrap_or(DEFAULT_CHAPTER_BGM_DUCK_DB);

    let bgm_spans = if !project.chapter.bgm_regions.is_empty() {
        if part_filter_clean.is_some() {
            resolve_bgm_regions_for_part_export(
                root,
                project,
                &spans,
                &exported_shot_ranges,
                fps,
                &god_mute_windows,
            )?
        } else {
            resolve_bgm_regions_to_mix_spans(
                root,
                project,
                &exported_shot_ranges,
                fps,
                &god_mute_windows,
            )?
        }
    } else if let Some(audio_abs) = selected_bgm_abs {
        vec![build_selected_bgm_mix_span(
            audio_abs,
            total_duration_sec,
            selected_duck_db,
            god_mute_windows,
        )]
    } else {
        Vec::new()
    };

    check_cancelled(cancel).map_err(|e| format!("chapter export cancelled: {e}"))?;

    // 1. Pure-Rust chapter master WAV mix + separate pre-mix voice & BGM stems
    let work_dir = root.join("work");
    let master_wav = work_dir.join("export_master.wav");
    let voice_stem_wav = work_dir.join("export_voice.wav");
    let bgm_stem_wav = work_dir.join("export_bgm.wav");
    fs::create_dir_all(&work_dir)
        .map_err(|e| format!("create dir {}: {e}", work_dir.display()))?;
    build_chapter_audio_mix_with_stems(
        total_duration_sec,
        EXPORT_AUDIO_SAMPLE_RATE,
        &voice_spans,
        &bgm_spans,
        &master_wav,
        Some(&voice_stem_wav),
        Some(&bgm_stem_wav),
    )
    .map_err(|e| format!("build chapter master audio WAV failed: {e}"))?;

    check_cancelled(cancel).map_err(|e| format!("chapter export cancelled: {e}"))?;

    // 2. Concatenate selected shot takes (honoring Take.in_frame) + mux master WAV into temp MP4
    if let Some(parent) = out_mp4.parent() {
        if !parent.as_os_str().is_empty() {
            fs::create_dir_all(parent)
                .map_err(|e| format!("create export dir {}: {e}", parent.display()))?;
        }
    }
    let tmp_mp4 = build_unique_temp_mp4_path(out_mp4);

    let w = project.chapter.width;
    let h = project.chapter.height;

    let mut args = vec![
        "-y".to_string(),
        "-v".to_string(),
        "error".to_string(),
        "-threads".to_string(),
        "2".to_string(),
    ];
    let mut filter_parts = Vec::with_capacity(shot_video_entries.len() + 1);
    let mut concat_inputs = String::new();
    let single_shot = shot_video_entries.len() == 1;
    for (idx, entry) in shot_video_entries.iter().enumerate() {
        push_ffmpeg_entry_input_and_filter(
            idx,
            entry,
            single_shot,
            fps,
            w,
            h,
            &mut args,
            &mut filter_parts,
            &mut concat_inputs,
        );
    }
    let audio_input_idx = shot_video_entries.len();
    args.push("-i".to_string());
    args.push(master_wav.to_string_lossy().into_owned());
    if !single_shot {
        filter_parts.push(format!(
            "{concat_inputs}concat=n={}:v=1:a=0[vout]",
            shot_video_entries.len()
        ));
    }
    let filter_complex = filter_parts.join(";");

    args.extend([
        "-filter_complex".to_string(),
        filter_complex,
        "-map".to_string(),
        "[vout]".to_string(),
        "-map".to_string(),
        format!("{audio_input_idx}:a:0"),
        "-c:v".to_string(),
        "libx264".to_string(),
        "-threads".to_string(),
        "2".to_string(),
        "-preset".to_string(),
        "veryfast".to_string(),
        "-crf".to_string(),
        "18".to_string(),
        "-pix_fmt".to_string(),
        "yuv420p".to_string(),
        "-r".to_string(),
        fps.to_string(),
        "-fps_mode".to_string(),
        "cfr".to_string(),
        "-frames:v".to_string(),
        total_frames.to_string(),
        "-color_primaries".to_string(),
        "bt709".to_string(),
        "-color_trc".to_string(),
        "bt709".to_string(),
        "-colorspace".to_string(),
        "bt709".to_string(),
        "-c:a".to_string(),
        "aac".to_string(),
        "-b:a".to_string(),
        "192k".to_string(),
        "-ar".to_string(),
        EXPORT_AUDIO_SAMPLE_RATE.to_string(),
        "-movflags".to_string(),
        "+faststart".to_string(),
        tmp_mp4.to_string_lossy().into_owned(),
    ]);

    let mut cmd = Command::new(&ffmpeg);
    cmd.args(&args);
    let output = match run_command_cancellable(&mut cmd, cancel) {
        Ok(out) => out,
        Err(e) => {
            let _ = fs::remove_file(&tmp_mp4);
            return Err(format!("ffmpeg chapter export aborted: {e}"));
        }
    };
    if !output.status.success() {
        let _ = fs::remove_file(&tmp_mp4);
        let stderr = String::from_utf8_lossy(&output.stderr).trim().to_string();
        return Err(format!(
            "ffmpeg chapter export failed (code {:?}): {stderr}",
            output.status.code()
        ));
    }

    let meta = match fs::metadata(&tmp_mp4) {
        Ok(m) => m,
        Err(e) => {
            let _ = fs::remove_file(&tmp_mp4);
            return Err(format!("stat exported mp4 {}: {e}", tmp_mp4.display()));
        }
    };
    if meta.len() == 0 {
        let _ = fs::remove_file(&tmp_mp4);
        return Err(format!("exported mp4 is 0 bytes: {}", tmp_mp4.display()));
    }

    let probed = match probe_video_info_cancellable(&ffmpeg, &tmp_mp4, cancel) {
        Ok(info) => info,
        Err(e) => {
            let _ = fs::remove_file(&tmp_mp4);
            return Err(format!("probe exported mp4 {}: {e}", tmp_mp4.display()));
        }
    };
    let verified_ok = probed.frame_count == total_frames && total_frames > 0;
    if !verified_ok {
        let _ = fs::remove_file(&tmp_mp4);
        return Err(format!(
            "exported mp4 frame count mismatch: expected {total_frames}, probed {}",
            probed.frame_count
        ));
    }

    if let Err(e) = check_cancelled(cancel) {
        let _ = fs::remove_file(&tmp_mp4);
        return Err(format!("chapter export cancelled: {e}"));
    }

    if let Err(e) = fs::rename(&tmp_mp4, out_mp4) {
        let _ = fs::remove_file(&tmp_mp4);
        return Err(format!(
            "atomic rename {} -> {} failed: {e}",
            tmp_mp4.display(),
            out_mp4.display()
        ));
    }

    let srt_content = build_chapter_srt_string(root, project, &export_spans);
    let output_srt = if !srt_content.is_empty() {
        let srt_path = out_mp4.with_extension("srt");
        if !protected_paths.contains(&normalize_abs_path(&srt_path)) {
            write_srt_atomic(&srt_path, &srt_content)?;
            Some(srt_path)
        } else {
            None
        }
    } else {
        None
    };

    Ok(V4ExportReport {
        output_mp4: out_mp4.to_path_buf(),
        master_wav,
        total_frames,
        probed_frames: probed.frame_count,
        unapproved_shots,
        shot_take_ids,
        voice_count: voice_spans.len(),
        bgm_count: bgm_spans.len(),
        verified_ok,
        mode,
        has_mock_takes,
        has_mock_assets,
        missing_voice_lines,
        unassigned_lines,
        duration_warnings,
        output_srt,
        voice_stem_wav: Some(voice_stem_wav),
        bgm_stem_wav: Some(bgm_stem_wav),
    })
}
