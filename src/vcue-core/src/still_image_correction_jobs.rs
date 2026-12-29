//! Pure local still-image correction prompt formatting, `ed.py`/`edit.py`-compatible
//! job-list builder (`OUT|SRC[,MORE..]|WHAT_CHANGES[|SEEDS]`), and safe non-overwriting
//! output path validation & atomic save helpers.

use crate::v4_pipeline_backends::slugify_id;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::BTreeSet;
use std::fs::{self, OpenOptions};
use std::io::{ErrorKind, Write};
use std::path::{Component, Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};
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

/// Strictly parses a CLI `--style` value (`camera`, `natural`, `raw`).
pub fn parse_correction_prompt_style(raw: &str) -> Result<CorrectionPromptStyle, String> {
    match raw.trim().to_ascii_lowercase().as_str() {
        "camera" => Ok(CorrectionPromptStyle::CameraCorrection),
        "natural" => Ok(CorrectionPromptStyle::NaturalCorrection),
        "raw" | "verbatim" => Ok(CorrectionPromptStyle::Verbatim),
        other => Err(format!(
            "invalid --style '{other}': expected camera|natural|raw"
        )),
    }
}

/// Lexically normalizes `.` and `..` components without dereferencing symlinks.
pub fn normalize_lexical_path(path: &Path) -> PathBuf {
    let mut out = PathBuf::new();
    for comp in path.components() {
        match comp {
            Component::CurDir => {}
            Component::ParentDir => {
                if !out.pop() {
                    out.push(comp.as_os_str());
                }
            }
            other => out.push(other.as_os_str()),
        }
    }
    if out.as_os_str().is_empty() {
        PathBuf::from(".")
    } else {
        out
    }
}

/// Converts a relative path into a lexically normalized absolute path without dereferencing symlinks.
pub fn absolutize_lexical_path(path: &Path) -> PathBuf {
    let abs = if path.is_absolute() {
        path.to_path_buf()
    } else {
        std::env::current_dir()
            .unwrap_or_else(|_| PathBuf::from("."))
            .join(path)
    };
    normalize_lexical_path(&abs)
}

/// Canonicalizes the deepest existing ancestor of `path` and re-appends the remaining tail so
/// symlinked directories targeting protected workspace folders are caught before file creation.
fn canonicalize_deepest_ancestor(abs_path: &Path) -> PathBuf {
    let mut tail: Vec<std::ffi::OsString> = Vec::new();
    let mut cur = abs_path;
    loop {
        if let Ok(canon) = fs::canonicalize(cur) {
            let mut out = canon;
            for part in tail.iter().rev() {
                out.push(part);
            }
            return normalize_lexical_path(&out);
        }
        if let Some(name) = cur.file_name() {
            tail.push(name.to_os_string());
        } else {
            return normalize_lexical_path(abs_path);
        }
        match cur.parent() {
            Some(p) if !p.as_os_str().is_empty() => cur = p,
            _ => return normalize_lexical_path(abs_path),
        }
    }
}

fn check_protected_workspace_target(
    ws_ref: &Path,
    candidate: &Path,
    flag_name: &str,
) -> Result<(), String> {
    if candidate == ws_ref {
        return Err(format!(
            "refused: {flag_name} '{}' cannot target the workspace directory itself",
            candidate.display()
        ));
    }
    let Ok(rel) = candidate.strip_prefix(ws_ref) else {
        return Ok(());
    };
    let mut comps = rel.components();
    let Some(first) = comps.next() else {
        return Err(format!(
            "refused: {flag_name} '{}' cannot target the workspace root",
            candidate.display()
        ));
    };
    if let Component::Normal(seg) = first {
        let seg_str = seg.to_string_lossy();
        if seg_str.eq_ignore_ascii_case("work") || seg_str.eq_ignore_ascii_case("media") {
            return Err(format!(
                "refused: {flag_name} '{}' targets protected workspace directory '{seg_str}/'",
                candidate.display()
            ));
        }
    }
    if let Some(fname) = candidate.file_name().and_then(|s| s.to_str()) {
        let lower = fname.to_ascii_lowercase();
        if lower.starts_with("vcue_") && lower.ends_with(".json") {
            return Err(format!(
                "refused: {flag_name} '{}' targets protected workspace file 'vcue_*.json'",
                candidate.display()
            ));
        }
    }
    Ok(())
}

/// Validates a user-supplied output path for `--out` (`.png`) or `--write-jobs` (`.json`):
/// - Must end with `.{expected_ext}` (case-insensitive).
/// - Must NEVER target protected workspace paths (`vcue_*.json`, `work/`, `media/`), even if new.
/// - Must NEVER equal any input file path.
/// - Must NOT already exist on disk (no silent overwrite).
pub fn validate_safe_user_output_path(
    workspace_dir: &Path,
    raw_out: &Path,
    expected_ext: &str,
    flag_name: &str,
    input_paths: &[PathBuf],
) -> Result<PathBuf, String> {
    let ws_abs = absolutize_lexical_path(workspace_dir);
    let dest_abs = if raw_out.is_absolute() {
        normalize_lexical_path(raw_out)
    } else {
        normalize_lexical_path(&ws_abs.join(raw_out))
    };

    let ext_ok = dest_abs
        .extension()
        .and_then(|e| e.to_str())
        .map(|e| e.eq_ignore_ascii_case(expected_ext))
        .unwrap_or(false);
    if !ext_ok {
        return Err(format!(
            "refused: {flag_name} '{}' must end with '.{expected_ext}'",
            raw_out.display()
        ));
    }

    check_protected_workspace_target(&ws_abs, &dest_abs, flag_name)?;
    let dest_canon = canonicalize_deepest_ancestor(&dest_abs);
    if let Ok(ws_canon) = fs::canonicalize(&ws_abs) {
        check_protected_workspace_target(&ws_canon, &dest_canon, flag_name)?;
    }

    for inp in input_paths {
        let inp_abs = if inp.is_absolute() {
            normalize_lexical_path(inp)
        } else {
            normalize_lexical_path(&ws_abs.join(inp))
        };
        let inp_canon = canonicalize_deepest_ancestor(&inp_abs);
        if dest_abs == inp_abs || dest_canon == inp_canon {
            return Err(format!(
                "refused: {flag_name} '{}' must not overwrite input image '{}'",
                raw_out.display(),
                inp.display()
            ));
        }
    }

    if dest_abs.exists() || dest_abs.symlink_metadata().is_ok() {
        return Err(format!(
            "refused: {flag_name} '{}' already exists (will not overwrite)",
            dest_abs.display()
        ));
    }

    Ok(dest_abs)
}

/// Atomically writes `bytes` to a NEW file (`create_new(true)`), failing with `AlreadyExists`
/// if another process created the path concurrently.
pub fn write_bytes_create_new(dest: &Path, bytes: &[u8]) -> Result<(), std::io::Error> {
    if let Some(parent) = dest.parent() {
        fs::create_dir_all(parent)?;
    }
    let mut f = OpenOptions::new().write(true).create_new(true).open(dest)?;
    f.write_all(bytes)?;
    f.sync_all()?;
    Ok(())
}

/// Saves `bytes` under `dir` using a unique non-existing filename (`{prefix}_{pid}_{nanos}[_{seq}].{ext}`)
/// with `create_new(true)` so it can NEVER overwrite an existing file.
pub fn preserve_bytes_unique(
    dir: &Path,
    prefix: &str,
    ext: &str,
    bytes: &[u8],
) -> Result<PathBuf, String> {
    fs::create_dir_all(dir).map_err(|e| format!("create dir {}: {e}", dir.display()))?;
    let pid = std::process::id();
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    let clean_prefix = slugify_id(prefix);
    for seq in 0u32..10_000 {
        let name = if seq == 0 {
            format!("{clean_prefix}_{pid}_{nanos}.{ext}")
        } else {
            format!("{clean_prefix}_{pid}_{nanos}_{seq}.{ext}")
        };
        let cand = dir.join(name);
        match write_bytes_create_new(&cand, bytes) {
            Ok(()) => return Ok(cand),
            Err(e) if e.kind() == ErrorKind::AlreadyExists => continue,
            Err(e) => {
                return Err(format!("write preserved file {}: {e}", cand.display()));
            }
        }
    }
    Err(format!(
        "exhausted unique filename attempts under {}",
        dir.display()
    ))
}

/// Writes `bytes` to `dest` without overwriting; if `dest` appeared while rendering ran,
/// preserves `bytes` under a unique non-colliding sibling (or `workspace_dir/work/`) path and
/// returns `Ok((saved_path, true))` so the caller can report the preserved path without losing work.
pub fn write_still_no_overwrite_or_preserve(
    workspace_dir: &Path,
    dest: &Path,
    bytes: &[u8],
) -> Result<(PathBuf, bool), String> {
    match write_bytes_create_new(dest, bytes) {
        Ok(()) => Ok((dest.to_path_buf(), false)),
        Err(e) if e.kind() == ErrorKind::AlreadyExists => {
            let stem = dest
                .file_stem()
                .and_then(|s| s.to_str())
                .unwrap_or("still");
            let prefix = format!("{stem}_preserved");
            if let Some(parent) = dest.parent() {
                if let Ok(alt) = preserve_bytes_unique(parent, &prefix, "png", bytes) {
                    return Ok((alt, true));
                }
            }
            let alt = preserve_bytes_unique(&workspace_dir.join("work"), &prefix, "png", bytes)?;
            Ok((alt, true))
        }
        Err(e) => Err(format!("write still PNG {}: {e}", dest.display())),
    }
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

/// Parses an `ed.py` shorthand spec: `OUT|SRC[,MORE..]|WHAT_CHANGES[|SEEDS]` with explicit
/// `start_seed` and `style` (supports both `ed.py` default `1` + `CameraCorrection` and `edit.py`
/// custom seed + `NaturalCorrection`).
pub fn parse_ed_shorthand_spec_with_options(
    base_dir: &Path,
    raw: &str,
    start_seed: u64,
    style: CorrectionPromptStyle,
) -> Result<StillCorrectionEntry, String> {
    let base_abs = absolutize_lexical_path(base_dir);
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
    let end_seed = start_seed
        .checked_add(count - 1)
        .ok_or_else(|| format!("seed range overflow: start_seed={start_seed}, count={count}"))?;
    let mut src_iter = src_list.split(',').map(str::trim).filter(|s| !s.is_empty());
    let Some(primary) = src_iter.next() else {
        return Err(format!("missing primary source image in '{raw}'"));
    };
    let mut images = vec![normalize_lexical_path(&base_abs.join(format!("pose/{primary}.png")))];
    for more in src_iter {
        let p = Path::new(more);
        let full = if p.is_absolute() {
            normalize_lexical_path(p)
        } else {
            normalize_lexical_path(&base_abs.join(p))
        };
        images.push(full);
    }
    Ok(StillCorrectionEntry {
        out_rel: out_stem.to_string(),
        images,
        change_text: change_text.to_string(),
        seeds: (start_seed..=end_seed).collect(),
        width: None,
        height: None,
        style,
    })
}

/// Parses an `ed.py` shorthand spec with default `ed.py` options (`start_seed = 1`, `CameraCorrection`).
pub fn parse_ed_shorthand_spec(base_dir: &Path, raw: &str) -> Result<StillCorrectionEntry, String> {
    parse_ed_shorthand_spec_with_options(
        base_dir,
        raw,
        1,
        CorrectionPromptStyle::CameraCorrection,
    )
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
    let base_abs = absolutize_lexical_path(base_dir);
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
                normalize_lexical_path(p)
            } else {
                normalize_lexical_path(&base_abs.join(p))
            };
            validate_no_forbidden_episode("", "", &[abs.as_path()], &[])
                .map_err(|e| e.to_string())?;
            let rel_str = abs
                .strip_prefix(&base_abs)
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
