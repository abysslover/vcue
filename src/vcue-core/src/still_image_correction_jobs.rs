//! Pure local still-image correction prompt formatting and `ed.py`/`edit.py`-compatible
//! job-list builder (`OUT|SRC[,MORE..]|WHAT_CHANGES[|SEEDS]`).

use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use vcue_job::validate_no_forbidden_episode;

/// Exact preservation prefix from `edit.py` (`KEEP`).
pub const CORRECTION_KEEP_PREFIX: &str = "Keep this photograph: the same camera, the same framing, the same people with the same faces, the same places and poses, the same background. Change only this: ";
/// Exact camera realism suffix from `ed.py` (`END`).
pub const CORRECTION_CAMERA_SUFFIX: &str =
    " A real photograph taken with a camera, natural light, muted true colours, real skin with pores. No text.";
/// Exact natural realism suffix from `edit.py`.
pub const CORRECTION_NATURAL_SUFFIX: &str =
    " A real photograph with natural light, muted true colours and real skin. No text.";

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CorrectionPromptStyle {
    /// `ed.py`: `KEEP + change + CORRECTION_CAMERA_SUFFIX`
    CameraCorrection,
    /// `edit.py`: `KEEP + change + CORRECTION_NATURAL_SUFFIX`
    NaturalCorrection,
    /// Raw verbatim prompt (no prefix/suffix added).
    Verbatim,
}

/// Formats a still-image correction prompt according to `style`.
pub fn format_correction_prompt(text: &str, style: CorrectionPromptStyle) -> Result<String, String> {
    let cleaned = text.replace('\u{00B7}', " ");
    let trimmed = cleaned.trim();
    if trimmed.is_empty() {
        return Err("still image prompt/change text must not be empty".to_string());
    }
    Ok(match style {
        CorrectionPromptStyle::CameraCorrection => {
            format!("{CORRECTION_KEEP_PREFIX}{trimmed}{CORRECTION_CAMERA_SUFFIX}")
        }
        CorrectionPromptStyle::NaturalCorrection => {
            format!("{CORRECTION_KEEP_PREFIX}{trimmed}{CORRECTION_NATURAL_SUFFIX}")
        }
        CorrectionPromptStyle::Verbatim => trimmed.to_string(),
    })
}

/// Single correction entry matching `ed.py` / `edit.py` job generation.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct StillCorrectionEntry {
    pub out_rel: String,
    pub images: Vec<PathBuf>,
    pub change_text: String,
    pub seeds: Vec<u64>,
    pub width: Option<u32>,
    pub height: Option<u32>,
    pub style: CorrectionPromptStyle,
}

/// Job item JSON shape compatible with `jobs/*.json` (`{out, make, args}`) and batch queue.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct StillCorrectionJobItem {
    pub out: String,
    pub make: String,
    pub args: Value,
}

/// Parses an `ed.py` shorthand spec: `OUT|SRC[,MORE..]|WHAT_CHANGES[|SEEDS]`.
pub fn parse_ed_shorthand_spec(base_dir: &Path, raw: &str) -> Result<StillCorrectionEntry, String> {
    let parts: Vec<&str> = raw.split('|').collect();
    if parts.len() < 3 || parts.len() > 4 {
        return Err(format!(
            "invalid correction spec '{raw}': expected 'OUT|SRC[,MORE..]|WHAT_CHANGES[|SEEDS]'"
        ));
    }
    let out_stem = parts[0].trim();
    let src_list = parts[1].trim();
    let change_text = parts[2].trim();
    if out_stem.is_empty() || src_list.is_empty() || change_text.is_empty() {
        return Err(format!(
            "invalid correction spec '{raw}': OUT, SRC, and WHAT_CHANGES must be non-empty"
        ));
    }
    let count: u64 = if let Some(raw_n) = parts.get(3) {
        raw_n
            .trim()
            .parse::<u64>()
            .map_err(|_| format!("invalid seed count '{raw_n}' in '{raw}'"))?
    } else {
        1
    };
    if count == 0 {
        return Err(format!("seed count must be >= 1 in '{raw}'"));
    }
    let mut src_iter = src_list.split(',').map(str::trim).filter(|s| !s.is_empty());
    let Some(primary) = src_iter.next() else {
        return Err(format!("missing primary source image in '{raw}'"));
    };
    let mut images = vec![base_dir.join(format!("pose/{primary}.png"))];
    for more in src_iter {
        images.push(base_dir.join(more));
    }
    Ok(StillCorrectionEntry {
        out_rel: out_stem.to_string(),
        images,
        change_text: change_text.to_string(),
        seeds: (1..=count).collect(),
        width: None,
        height: None,
        style: CorrectionPromptStyle::CameraCorrection,
    })
}

/// Compiles correction entries into `jobs/*.json`-compatible still job items, validating that every
/// referenced input image either exists on disk OR is produced by an earlier job in the list.
pub fn build_still_correction_jobs(
    base_dir: &Path,
    entries: &[StillCorrectionEntry],
) -> Result<Vec<StillCorrectionJobItem>, String> {
    if entries.is_empty() {
        return Err("at least one still correction entry is required".to_string());
    }
    let mut jobs: Vec<StillCorrectionJobItem> = Vec::new();
    let mut planned_outs: BTreeSet<String> = BTreeSet::new();

    for entry in entries {
        if entry.seeds.is_empty() {
            return Err(format!(
                "correction entry '{}' must specify at least one seed",
                entry.out_rel
            ));
        }
        if entry.images.is_empty() {
            return Err(format!(
                "correction entry '{}' must specify at least one input image",
                entry.out_rel
            ));
        }
        let prompt = format_correction_prompt(&entry.change_text, entry.style)?;
        validate_no_forbidden_episode("", "", &[], &[&prompt, &entry.out_rel])
            .map_err(|e| e.to_string())?;

        let mut img_strs = Vec::with_capacity(entry.images.len());
        for p in &entry.images {
            let abs = if p.is_absolute() {
                p.clone()
            } else {
                base_dir.join(p)
            };
            validate_no_forbidden_episode("", "", &[abs.as_path()], &[])
                .map_err(|e| e.to_string())?;
            let rel_str = abs
                .strip_prefix(base_dir)
                .map(|r| r.to_string_lossy().replace('\\', "/"))
                .unwrap_or_else(|_| abs.to_string_lossy().replace('\\', "/"));
            if !abs.is_file() && !planned_outs.contains(&rel_str) {
                return Err(format!(
                    "correction input image not found (and not produced by earlier job): {}",
                    abs.display()
                ));
            }
            img_strs.push(abs.display().to_string());
        }

        let multi = entry.seeds.len() > 1;
        for &seed in &entry.seeds {
            let out_rel = if entry.out_rel.ends_with(".png") {
                if multi {
                    let stem = entry.out_rel.trim_end_matches(".png");
                    format!("{stem}_{seed}.png")
                } else {
                    entry.out_rel.clone()
                }
            } else if multi {
                format!("pose/{}_{seed}.png", entry.out_rel)
            } else {
                format!("pose/{}.png", entry.out_rel)
            };
            let mut args = json!({
                "prompt": prompt,
                "images": img_strs,
                "seed": seed,
            });
            if let Some(w) = entry.width {
                args["w"] = json!(w);
            }
            if let Some(h) = entry.height {
                args["h"] = json!(h);
            }
            planned_outs.insert(out_rel.clone());
            jobs.push(StillCorrectionJobItem {
                out: out_rel,
                make: "still".to_string(),
                args,
            });
        }
    }
    Ok(jobs)
}
