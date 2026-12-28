//! Per-Part (`부`) export timeline filtering, BGM region slicing, and protected-path helpers
//! shared by `v4_export` and `v4_subtitles`.

use crate::v4_workflow::resolve_workspace_path;
use std::collections::BTreeSet;
use std::ffi::OsString;
use std::fs;
use std::path::{Component, Path, PathBuf};
use vcue_audio::{BgmMixSpan, BgmMuteWindow};
use vcue_job::MODELS_V1_FILENAME;
use vcue_model::{
    effective_shot_part_label, part_label_matches, BgmRegion, ComputedShotSpan, ProjectV4,
    RepairAfter, HISTORY_V4_FILENAME, PROJECT_V4_FILENAME,
};

/// Selects chapter shot spans matching `part_filter` (or all chapter spans when `None`).
/// Returns a clear error if `part_filter` matches 0 shots.
pub(crate) fn select_spans_for_part(
    project: &ProjectV4,
    part_filter: Option<&str>,
) -> Result<Vec<ComputedShotSpan>, String> {
    let all_spans = project.computed_shot_spans();
    if all_spans.is_empty() {
        return Err("chapter has no shots to export".to_string());
    }
    let Some(part_q) = part_filter.map(str::trim).filter(|s| !s.is_empty()) else {
        return Ok(all_spans);
    };

    let filtered: Vec<ComputedShotSpan> = all_spans
        .into_iter()
        .filter(|span| {
            project
                .shot(&span.shot_id)
                .and_then(effective_shot_part_label)
                .is_some_and(|lbl| part_label_matches(&lbl, part_q))
        })
        .collect();

    if filtered.is_empty() {
        let avail = project.chapter_part_labels();
        let avail_str = if avail.is_empty() {
            "<none>".to_string()
        } else {
            avail.join(", ")
        };
        return Err(format!(
            "no shots match part '{part_q}' (available parts: {avail_str})"
        ));
    }

    Ok(filtered)
}

/// Returns the original chapter frame window `[part_orig_start, part_orig_end)` covered by
/// `selected_spans`.
pub(crate) fn part_original_window(selected_spans: &[ComputedShotSpan]) -> (u32, u32) {
    let start = selected_spans.first().map(|s| s.start_frame).unwrap_or(0);
    let end = selected_spans.last().map(|s| s.end_frame).unwrap_or(start);
    (start, end)
}

/// Returns `Some((reg_start, reg_end))` if `region` overlaps `[win_start, win_end)`.
pub(crate) fn bgm_region_overlaps_window(
    project: &ProjectV4,
    region: &BgmRegion,
    win_start: u32,
    win_end: u32,
) -> Result<Option<(u32, u32)>, String> {
    let (rs, re) = project
        .resolve_bgm_region_frames(region)
        .ok_or_else(|| format!("bgm_region '{}' failed to resolve frame range", region.id))?;
    if re > win_start && rs < win_end {
        Ok(Some((rs, re)))
    } else {
        Ok(None)
    }
}

fn map_orig_frame_to_part_exported(
    orig_f: u32,
    selected_orig_spans: &[ComputedShotSpan],
    exported_shot_ranges: &[(String, u32, u32)],
) -> u32 {
    for (orig, (_, exp_start, exp_end)) in selected_orig_spans.iter().zip(exported_shot_ranges.iter())
    {
        if orig_f <= orig.start_frame {
            return *exp_start;
        }
        if orig_f <= orig.end_frame {
            let off = orig_f - orig.start_frame;
            let exp_dur = exp_end.saturating_sub(*exp_start);
            return exp_start.saturating_add(off.min(exp_dur));
        }
    }
    exported_shot_ranges
        .last()
        .map(|(_, _, e)| *e)
        .unwrap_or(0)
}

/// Slices and clips `project.chapter.bgm_regions` overlapping the selected Part's original
/// chapter frame window `[part_orig_start, part_orig_end)`, proportionally advancing
/// `source_in_ms` when a region began before `part_orig_start`.
pub(crate) fn resolve_bgm_regions_for_part_export(
    root: &Path,
    project: &ProjectV4,
    selected_orig_spans: &[ComputedShotSpan],
    exported_shot_ranges: &[(String, u32, u32)],
    fps: u32,
    god_mute_windows: &[BgmMuteWindow],
) -> Result<Vec<BgmMixSpan>, String> {
    let (part_orig_start, part_orig_end) = part_original_window(selected_orig_spans);
    let fps_f = fps.max(1) as f64;
    let mut out = Vec::new();

    for region in &project.chapter.bgm_regions {
        let Some((reg_start, reg_end)) =
            bgm_region_overlaps_window(project, region, part_orig_start, part_orig_end)?
        else {
            continue;
        };

        let clip_orig_start = reg_start.max(part_orig_start);
        let clip_orig_end = reg_end.min(part_orig_end);
        if clip_orig_end <= clip_orig_start {
            continue;
        }

        let out_start_f = map_orig_frame_to_part_exported(
            clip_orig_start,
            selected_orig_spans,
            exported_shot_ranges,
        );
        let out_end_f = map_orig_frame_to_part_exported(
            clip_orig_end,
            selected_orig_spans,
            exported_shot_ranges,
        );
        if out_end_f <= out_start_f {
            continue;
        }

        let trimmed_head_frames = clip_orig_start.saturating_sub(reg_start);
        let trimmed_head_ms = ((trimmed_head_frames as f64) * 1000.0 / fps_f).round() as u64;
        let source_in_ms = region.source_in_ms.saturating_add(trimmed_head_ms);
        if let Some(out_ms) = region.source_out_ms {
            if out_ms <= source_in_ms {
                continue;
            }
        }

        let audio_abs = resolve_workspace_path(root, &region.audio.path);
        out.push(BgmMixSpan {
            audio_path: audio_abs,
            start_sec: (out_start_f as f64) / fps_f,
            end_sec: (out_end_f as f64) / fps_f,
            source_in_ms,
            source_out_ms: region.source_out_ms,
            gain_db: region.gain_db,
            duck_db: region.duck_db,
            fade_in_ms: region.fade_in_ms,
            fade_out_ms: region.fade_out_ms,
            loop_audio: false,
            mute_windows: god_mute_windows.to_vec(),
        });
    }

    Ok(out)
}

fn clean_lexical_path(path: &Path) -> PathBuf {
    let mut out = PathBuf::new();
    for comp in path.components() {
        match comp {
            Component::Prefix(p) => out.push(p.as_os_str()),
            Component::RootDir => out.push(comp.as_os_str()),
            Component::CurDir => {}
            Component::ParentDir => {
                if !out.pop() && !out.has_root() {
                    out.push(comp.as_os_str());
                }
            }
            Component::Normal(c) => out.push(c),
        }
    }
    out
}

fn canonicalize_longest_ancestor(abs: &Path) -> PathBuf {
    let mut suffix: Vec<OsString> = Vec::new();
    let mut cur = abs;
    loop {
        if let Ok(canon) = fs::canonicalize(cur) {
            let mut merged = canon;
            for part in suffix.into_iter().rev() {
                merged.push(part);
            }
            return clean_lexical_path(&merged);
        }
        match (cur.parent(), cur.file_name()) {
            (Some(parent), Some(name)) => {
                suffix.push(name.to_os_string());
                cur = parent;
            }
            _ => return clean_lexical_path(abs),
        }
    }
}

/// Resolve `p` against the current working directory (when relative), canonicalize the longest
/// existing ancestor directory, and resolve `.` / `..` segments.
pub(crate) fn normalize_abs_path(p: &Path) -> PathBuf {
    let abs = if p.is_absolute() {
        p.to_path_buf()
    } else {
        match std::env::current_dir() {
            Ok(cwd) => cwd.join(p),
            Err(_) => p.to_path_buf(),
        }
    };
    if let Ok(canon) = fs::canonicalize(&abs) {
        return canon;
    }
    let first_pass = canonicalize_longest_ancestor(&abs);
    if let Ok(canon) = fs::canonicalize(&first_pass) {
        return canon;
    }
    let cleaned = clean_lexical_path(&abs);
    canonicalize_longest_ancestor(&cleaned)
}

pub(crate) fn collect_protected_project_paths(
    root: &Path,
    project: &ProjectV4,
) -> BTreeSet<PathBuf> {
    let mut protected = BTreeSet::new();
    let mut add = |p: PathBuf| {
        protected.insert(normalize_abs_path(&p));
    };

    for take in &project.takes {
        add(resolve_workspace_path(root, &take.video.path));
        if let Some(recipe) = &take.recipe {
            for inp in &recipe.inputs {
                add(resolve_workspace_path(root, &inp.path));
            }
        }
    }
    for line in &project.lines {
        if let Some(audio) = &line.audio {
            add(resolve_workspace_path(root, &audio.path));
        }
    }
    for region in &project.chapter.bgm_regions {
        add(resolve_workspace_path(root, &region.audio.path));
    }
    for cand in &project.chapter.bgm_candidates {
        add(resolve_workspace_path(root, &cand.audio.path));
    }
    for sheet in &project.sheets {
        for (_, view_ref) in sheet.views.iter_named() {
            add(resolve_workspace_path(root, &view_ref.path));
        }
    }
    for repair in &project.repairs {
        if let RepairAfter::RegenerateToCut { keyframe } = &repair.after {
            add(resolve_workspace_path(root, &keyframe.path));
        }
    }
    add(root.join(PROJECT_V4_FILENAME));
    add(root.join(HISTORY_V4_FILENAME));
    add(root.join(MODELS_V1_FILENAME));
    add(root.join("vcue_cluster.json"));
    add(root.join("vcue_assets.json"));
    add(root.join("vcue_timeline.json"));

    protected
}
