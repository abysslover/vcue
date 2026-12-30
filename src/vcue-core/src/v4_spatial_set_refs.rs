//! SpatialSet 2D reference ground-truth registration (`vcue add-set-ref`).
//!
//! Supports both single-image registration (`--set <id> --label <label> --image <path>`) and
//! batch JSON manifest registration (`--set <id> --from-json <manifest.json>`), copying images
//! cleanly into `<workspace>/assets/sets/<set_id>/<safe_name>.<ext>`, computing real SHA-256
//! digests, recording Undo snapshots in `vcue_history.json`, and saving atomically under
//! `WorkspaceLockGuard` without touching `vcue_remarks.json` or `vcue_cluster.json`.

use crate::cmd_helpers::parse_bool_flag;
use crate::commands::{CommandOutcome, DispatchOptions};
use crate::v4_plan_text::sanitize_plan_text;
use crate::v4_workflow::{load_v4_workspace, save_v4_workspace_pair_unlocked};
use crate::v4_workspace_merge::WorkspaceLockGuard;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::BTreeSet;
use std::fs::{self, File};
use std::io::Read;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use vcue_model::{
    sha256_bytes, sha256_file, ProjectHistoryV4, ProjectV4, SpatialSetReferenceImage,
};

const MAX_REF_ID_LEN: usize = 80;
const ALLOWED_IMAGE_EXTS: &[&str] = &["png", "jpg", "jpeg", "webp"];
static COPY_TMP_SEQ: AtomicU64 = AtomicU64::new(1);

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SpatialSetRefInput {
    #[serde(default)]
    pub id: Option<String>,
    pub label: String,
    pub image: PathBuf,
    #[serde(default)]
    pub notes: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AddSetRefsRequest {
    pub set_id: String,
    pub items: Vec<SpatialSetRefInput>,
    pub replace: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RegisteredSetRefItem {
    pub id: String,
    pub label: String,
    pub source_path: String,
    pub path: String,
    pub sha256: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub notes: Option<String>,
    pub action: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AddSetRefsReport {
    pub set_id: String,
    pub set_name: String,
    pub replace: bool,
    pub added_count: usize,
    pub replaced_count: usize,
    pub total_refs_before: usize,
    pub total_refs_after: usize,
    pub items: Vec<RegisteredSetRefItem>,
    pub undo_depth: usize,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
struct ManifestEntryRaw {
    #[serde(default)]
    id: Option<String>,
    label: String,
    #[serde(default)]
    image: Option<String>,
    #[serde(default)]
    path: Option<String>,
    #[serde(default)]
    notes: Option<String>,
}

struct PlannedCopy {
    id: String,
    label: String,
    source_abs: PathBuf,
    dest_rel: String,
    dest_abs: PathBuf,
    sha256: String,
    notes: Option<String>,
    is_replace: bool,
    needs_copy: bool,
}

fn validate_safe_ref_id(raw: &str) -> Result<String, String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err("reference image id must not be empty".to_string());
    }
    if trimmed.len() > MAX_REF_ID_LEN {
        return Err(format!(
            "reference image id '{trimmed}' length {} exceeds max {MAX_REF_ID_LEN}",
            trimmed.len()
        ));
    }
    if trimmed.starts_with('-') || trimmed.starts_with('.') || trimmed.contains("..") {
        return Err(format!(
            "invalid reference image id '{trimmed}': must not start with '-' or '.' or contain '..'"
        ));
    }
    if trimmed.contains('/')
        || trimmed.contains('\\')
        || trimmed.contains('\u{00B7}')
        || trimmed.chars().any(char::is_control)
    {
        return Err(format!(
            "invalid reference image id '{trimmed}': must not contain path separators or control chars"
        ));
    }
    Ok(trimmed.to_string())
}

fn ascii_slug(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    for ch in raw.chars() {
        if ch.is_ascii_alphanumeric() {
            out.push(ch.to_ascii_lowercase());
        } else if matches!(ch, '_' | '-') {
            if !out.ends_with(ch) && !out.is_empty() {
                out.push(ch);
            }
        } else if !out.ends_with('_') && !out.is_empty() {
            out.push('_');
        }
    }
    out.trim_matches(|c| c == '_' || c == '-').to_string()
}

fn derive_ref_id(explicit_id: Option<&str>, label: &str) -> Result<String, String> {
    if let Some(raw) = explicit_id {
        return validate_safe_ref_id(raw);
    }
    let clean_label = sanitize_plan_text(label).trim().to_string();
    if clean_label.is_empty() {
        return Err("reference image label must not be empty".to_string());
    }
    let slug = ascii_slug(&clean_label);
    let has_non_ascii = !clean_label.is_ascii();
    let derived = if !has_non_ascii && !slug.is_empty() {
        slug
    } else {
        let hash8 = &sha256_bytes(clean_label.as_bytes())[..8];
        if slug.is_empty() {
            format!("ref_{hash8}")
        } else {
            format!("{slug}_{hash8}")
        }
    };
    validate_safe_ref_id(&derived)
}

fn safe_filename_stem(ref_id: &str) -> String {
    let slug = ascii_slug(ref_id);
    if ref_id.is_ascii() && !slug.is_empty() {
        slug.chars().take(64).collect()
    } else {
        let hash8 = &sha256_bytes(ref_id.as_bytes())[..8];
        if slug.is_empty() {
            format!("ref_{hash8}")
        } else {
            let prefix: String = slug.chars().take(48).collect();
            format!("{prefix}_{hash8}")
        }
    }
}

fn safe_set_dir_segment(set_id: &str) -> Result<String, String> {
    let trimmed = set_id.trim();
    if trimmed.is_empty()
        || trimmed.contains('/')
        || trimmed.contains('\\')
        || trimmed.contains("..")
    {
        return Err(format!("invalid set_id '{set_id}' for asset path"));
    }
    let slug: String = trimmed
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || matches!(c, '_' | '-' | '.') {
                c
            } else {
                '_'
            }
        })
        .collect();
    let clean = slug.trim_matches('.').to_string();
    if clean.is_empty() {
        Ok(format!("set_{}", &sha256_bytes(trimmed.as_bytes())[..8]))
    } else {
        Ok(clean)
    }
}

fn validate_and_probe_image(src_path: &Path) -> Result<(String, String), String> {
    if !src_path.is_file() {
        return Err(format!(
            "reference image file not found: {}",
            src_path.display()
        ));
    }
    let ext = src_path
        .extension()
        .and_then(|e| e.to_str())
        .map(|s| s.to_ascii_lowercase())
        .filter(|s| ALLOWED_IMAGE_EXTS.contains(&s.as_str()))
        .ok_or_else(|| {
            format!(
                "unsupported image extension for '{}' (expected .png, .jpg, .jpeg, or .webp)",
                src_path.display()
            )
        })?;
    let meta = fs::metadata(src_path)
        .map_err(|e| format!("failed to stat image '{}': {e}", src_path.display()))?;
    if meta.len() == 0 {
        return Err(format!(
            "reference image '{}' is empty (0 bytes)",
            src_path.display()
        ));
    }
    let mut f = File::open(src_path)
        .map_err(|e| format!("failed to open image '{}': {e}", src_path.display()))?;
    let mut hdr = [0u8; 16];
    let n = f
        .read(&mut hdr)
        .map_err(|e| format!("failed to read image '{}': {e}", src_path.display()))?;
    let header_ok = match ext.as_str() {
        "png" => n >= 8 && &hdr[..8] == b"\x89PNG\r\n\x1a\n",
        "jpg" | "jpeg" => n >= 3 && hdr[0] == 0xFF && hdr[1] == 0xD8 && hdr[2] == 0xFF,
        "webp" => n >= 12 && &hdr[..4] == b"RIFF" && &hdr[8..12] == b"WEBP",
        _ => false,
    };
    if !header_ok {
        return Err(format!(
            "file '{}' does not have a valid {ext} image header",
            src_path.display()
        ));
    }
    let sha = sha256_file(src_path)
        .map_err(|e| format!("failed hashing image '{}': {e}", src_path.display()))?;
    Ok((ext, sha))
}

fn plan_set_ref_copies(
    workspace_dir: &Path,
    project: &ProjectV4,
    history: &ProjectHistoryV4,
    req: &AddSetRefsRequest,
) -> Result<(String, Vec<PlannedCopy>), String> {
    let set_id = req.set_id.trim();
    if set_id.is_empty() {
        return Err("flag --set requires a non-empty spatial set id".to_string());
    }
    let set = project
        .set(set_id)
        .ok_or_else(|| format!("unknown spatial set '{set_id}' in workspace"))?;
    if req.items.is_empty() {
        return Err("no reference images specified to add".to_string());
    }

    let safe_set_dir = safe_set_dir_segment(set_id)?;
    let existing_ids: BTreeSet<&str> = set.reference_images.iter().map(|r| r.id.as_str()).collect();
    let mut batch_ids: BTreeSet<String> = BTreeSet::new();
    let mut batch_dests: BTreeSet<String> = BTreeSet::new();
    let mut next_seq = history.next_asset_seq.max(1);
    let mut planned = Vec::with_capacity(req.items.len());

    for (idx, item) in req.items.iter().enumerate() {
        let label = sanitize_plan_text(item.label.trim());
        if label.is_empty() {
            return Err(format!("item #{}: label must not be empty", idx + 1));
        }
        let ref_id = derive_ref_id(item.id.as_deref(), &label)?;
        if !batch_ids.insert(ref_id.clone()) {
            return Err(format!(
                "duplicate reference image id '{ref_id}' within the same batch"
            ));
        }
        let is_replace = existing_ids.contains(ref_id.as_str());
        if is_replace && !req.replace {
            return Err(format!(
                "reference image id '{ref_id}' already exists in set '{set_id}' (pass --replace to overwrite)"
            ));
        }

        let (ext, sha) = validate_and_probe_image(&item.image)?;
        let stem = safe_filename_stem(&ref_id);

        let mut candidate_rel = format!("assets/sets/{safe_set_dir}/{stem}.{ext}");
        let mut candidate_abs = workspace_dir.join(&candidate_rel);
        let mut needs_copy = true;

        if !batch_dests.contains(&candidate_rel) && candidate_abs.is_file() {
            if let Ok(existing_sha) = sha256_file(&candidate_abs) {
                if existing_sha == sha {
                    needs_copy = false;
                }
            }
        }

        if needs_copy && (batch_dests.contains(&candidate_rel) || candidate_abs.exists()) {
            loop {
                let seq = next_seq;
                next_seq = next_seq.saturating_add(1);
                let rel = format!("assets/sets/{safe_set_dir}/{stem}_v{seq:04}.{ext}");
                let abs = workspace_dir.join(&rel);
                if !batch_dests.contains(&rel) && !abs.exists() {
                    candidate_rel = rel;
                    candidate_abs = abs;
                    break;
                }
            }
        }

        batch_dests.insert(candidate_rel.clone());
        let notes = item
            .notes
            .as_deref()
            .map(|n| sanitize_plan_text(n.trim()))
            .filter(|n| !n.is_empty());

        planned.push(PlannedCopy {
            id: ref_id,
            label,
            source_abs: item.image.clone(),
            dest_rel: candidate_rel,
            dest_abs: candidate_abs,
            sha256: sha,
            notes,
            is_replace,
            needs_copy,
        });
    }

    Ok((set.name.clone(), planned))
}

fn copy_file_atomic(src: &Path, dst: &Path) -> Result<(), String> {
    let parent = dst.parent().unwrap_or_else(|| Path::new("."));
    fs::create_dir_all(parent)
        .map_err(|e| format!("failed to create directory '{}': {e}", parent.display()))?;
    let name = dst
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("set_ref");
    let seq = COPY_TMP_SEQ.fetch_add(1, Ordering::Relaxed);
    let tmp = parent.join(format!(".{name}.tmp.{}.{seq}", std::process::id()));
    if let Err(e) = fs::copy(src, &tmp) {
        let _ = fs::remove_file(&tmp);
        return Err(format!(
            "failed to copy '{}' to '{}': {e}",
            src.display(),
            dst.display()
        ));
    }
    if let Err(e) = fs::rename(&tmp, dst) {
        let _ = fs::remove_file(&tmp);
        return Err(format!(
            "failed to finalize copy into '{}': {e}",
            dst.display()
        ));
    }
    Ok(())
}

fn apply_planned_refs(
    project: &mut ProjectV4,
    set_id: &str,
    planned: &[PlannedCopy],
) -> Result<(usize, usize, usize, usize), String> {
    let set = project
        .set_mut(set_id)
        .ok_or_else(|| format!("unknown spatial set '{set_id}'"))?;
    let before = set.reference_images.len();
    let mut added = 0usize;
    let mut replaced = 0usize;

    for plan in planned {
        let entry = SpatialSetReferenceImage {
            id: plan.id.clone(),
            label: plan.label.clone(),
            path: plan.dest_rel.clone(),
            sha256: plan.sha256.clone(),
            notes: plan.notes.clone(),
        };
        if let Some(existing) = set.reference_images.iter_mut().find(|r| r.id == plan.id) {
            *existing = entry;
            replaced += 1;
        } else {
            set.reference_images.push(entry);
            added += 1;
        }
    }
    let after = set.reference_images.len();
    Ok((before, after, added, replaced))
}

fn build_report(
    set_id: &str,
    set_name: String,
    replace: bool,
    before: usize,
    after: usize,
    added: usize,
    replaced: usize,
    planned: &[PlannedCopy],
    undo_depth: usize,
) -> AddSetRefsReport {
    let items = planned
        .iter()
        .map(|p| RegisteredSetRefItem {
            id: p.id.clone(),
            label: p.label.clone(),
            source_path: p.source_abs.display().to_string(),
            path: p.dest_rel.clone(),
            sha256: p.sha256.clone(),
            notes: p.notes.clone(),
            action: if p.is_replace {
                "replace".to_string()
            } else {
                "add".to_string()
            },
        })
        .collect();
    AddSetRefsReport {
        set_id: set_id.to_string(),
        set_name,
        replace,
        added_count: added,
        replaced_count: replaced,
        total_refs_before: before,
        total_refs_after: after,
        items,
        undo_depth,
    }
}

/// Validates and plans spatial-set reference additions without copying files or modifying disk.
pub fn dry_run_add_set_refs_in_workspace(
    workspace_dir: &Path,
    req: &AddSetRefsRequest,
) -> Result<AddSetRefsReport, String> {
    let (mut project, history) = load_v4_workspace(workspace_dir)?;
    let (set_name, planned) = plan_set_ref_copies(workspace_dir, &project, &history, req)?;
    let (before, after, added, replaced) = apply_planned_refs(&mut project, &req.set_id, &planned)?;
    project
        .validate()
        .map_err(|e| format!("planned set references failed validation: {e}"))?;
    Ok(build_report(
        req.set_id.trim(),
        set_name,
        req.replace,
        before,
        after,
        added,
        replaced,
        &planned,
        history.undo_stack.len(),
    ))
}

/// Copies and registers spatial-set 2D reference images in `workspace_dir` under
/// `WorkspaceLockGuard`, recording an Undo entry and saving `vcue_project.json` +
/// `vcue_history.json` atomically without touching `vcue_remarks.json` or `vcue_cluster.json`.
pub fn add_set_refs_in_workspace(
    workspace_dir: &Path,
    req: &AddSetRefsRequest,
) -> Result<AddSetRefsReport, String> {
    let _lock = WorkspaceLockGuard::acquire(workspace_dir)?;
    let (mut project, mut history) = load_v4_workspace(workspace_dir)?;
    let (set_name, mut planned) = plan_set_ref_copies(workspace_dir, &project, &history, req)?;

    // Validate the resulting project state in memory before touching the filesystem.
    let mut trial = project.clone();
    apply_planned_refs(&mut trial, &req.set_id, &planned)?;
    trial
        .validate()
        .map_err(|e| format!("set references failed project validation: {e}"))?;

    for plan in &mut planned {
        if plan.needs_copy {
            copy_file_atomic(&plan.source_abs, &plan.dest_abs)?;
            let copied_sha = sha256_file(&plan.dest_abs).map_err(|e| {
                format!(
                    "failed verifying copied image '{}': {e}",
                    plan.dest_abs.display()
                )
            })?;
            plan.sha256 = copied_sha;
            let _ = history.allocate_asset_seq();
        }
    }

    let prev = project.clone();
    let (before, after, added, replaced) = apply_planned_refs(&mut project, &req.set_id, &planned)?;
    if let Err(e) = project.validate() {
        return Err(format!("set references failed project validation: {e}"));
    }

    let undo_label = if planned.len() == 1 {
        format!("Add set ref: {} ({})", req.set_id.trim(), planned[0].id)
    } else {
        format!(
            "Add set refs: {} ({} image(s))",
            req.set_id.trim(),
            planned.len()
        )
    };
    history.push_undo(undo_label, prev);
    save_v4_workspace_pair_unlocked(workspace_dir, &project, &history)?;

    Ok(build_report(
        req.set_id.trim(),
        set_name,
        req.replace,
        before,
        after,
        added,
        replaced,
        &planned,
        history.undo_stack.len(),
    ))
}

const ALLOWED_SET_REF_KEYS: &[&str] = &[
    "set",
    "label",
    "image",
    "id",
    "notes",
    "from_json",
    "replace",
];

fn opt_string_arg(args: &Value, key: &str, flag: &str) -> Result<Option<String>, String> {
    let Some(val) = args.get(key) else {
        return Ok(None);
    };
    match val {
        Value::Null => Ok(None),
        Value::String(s) => Ok(Some(s.clone())),
        Value::Number(n) => Ok(Some(n.to_string())),
        Value::Array(_) => Err(format!(
            "flag {flag} may only be specified once (use --from-json for batch import)"
        )),
        Value::Bool(_) => Err(format!("flag {flag} requires a value")),
        other => Err(format!("flag {flag} expects a string value, got {other}")),
    }
}

fn resolve_manifest_image_path(
    manifest_dir: &Path,
    workspace_dir: &Path,
    raw: &str,
) -> PathBuf {
    let p = Path::new(raw);
    if p.is_absolute() {
        return p.to_path_buf();
    }
    let rel_manifest = manifest_dir.join(p);
    if rel_manifest.is_file() {
        return rel_manifest;
    }
    if p.is_file() {
        return p.to_path_buf();
    }
    workspace_dir.join(p)
}

fn load_manifest_items(
    manifest_path: &Path,
    workspace_dir: &Path,
) -> Result<Vec<SpatialSetRefInput>, String> {
    if !manifest_path.is_file() {
        return Err(format!(
            "manifest JSON not found: {}",
            manifest_path.display()
        ));
    }
    let raw = fs::read_to_string(manifest_path)
        .map_err(|e| format!("failed to read '{}': {e}", manifest_path.display()))?;
    let entries: Vec<ManifestEntryRaw> = serde_json::from_str(&raw)
        .map_err(|e| format!("invalid manifest JSON '{}': {e}", manifest_path.display()))?;
    if entries.is_empty() {
        return Err(format!(
            "manifest JSON '{}' contains 0 entries",
            manifest_path.display()
        ));
    }
    let manifest_dir = manifest_path.parent().unwrap_or_else(|| Path::new("."));
    let mut out = Vec::with_capacity(entries.len());
    for (idx, e) in entries.into_iter().enumerate() {
        let img_str = match (e.image, e.path) {
            (Some(i), None) => i,
            (None, Some(p)) => p,
            (Some(i), Some(p)) => {
                if i.trim() == p.trim() {
                    i
                } else {
                    return Err(format!(
                        "manifest entry #{}: specify either 'image' or 'path', not two different values",
                        idx + 1
                    ));
                }
            }
            (None, None) => {
                return Err(format!(
                    "manifest entry #{}: missing required 'image' (or 'path') field",
                    idx + 1
                ));
            }
        };
        if img_str.trim().is_empty() {
            return Err(format!(
                "manifest entry #{}: 'image'/'path' must not be empty",
                idx + 1
            ));
        }
        out.push(SpatialSetRefInput {
            id: e.id,
            label: e.label,
            image: resolve_manifest_image_path(manifest_dir, workspace_dir, img_str.trim()),
            notes: e.notes,
        });
    }
    Ok(out)
}

fn parse_add_set_ref_request(root: &Path, args: &Value) -> Result<AddSetRefsRequest, String> {
    if let Some(map) = args.as_object() {
        for key in map.keys() {
            if !ALLOWED_SET_REF_KEYS.contains(&key.as_str()) {
                return Err(format!("unknown flag '--{}'", key.replace('_', "-")));
            }
        }
    }

    let set_id = opt_string_arg(args, "set", "--set")?
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .ok_or_else(|| "missing required flag --set <set_id>".to_string())?;
    let replace = parse_bool_flag(args, "replace", "--replace")?;
    let from_json = opt_string_arg(args, "from_json", "--from-json")?;
    let image = opt_string_arg(args, "image", "--image")?;
    let label = opt_string_arg(args, "label", "--label")?;
    let id = opt_string_arg(args, "id", "--id")?;
    let notes = opt_string_arg(args, "notes", "--notes")?;

    let items = if let Some(manifest_raw) = from_json {
        if image.is_some() || label.is_some() || id.is_some() || notes.is_some() {
            return Err(
                "cannot combine --from-json with single-image flags (--image, --label, --id, --notes)"
                    .to_string(),
            );
        }
        let mp = Path::new(manifest_raw.trim());
        let manifest_path = if mp.is_absolute() || mp.is_file() {
            mp.to_path_buf()
        } else {
            root.join(mp)
        };
        load_manifest_items(&manifest_path, root)?
    } else {
        let img_str = image
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty())
            .ok_or_else(|| {
                "missing required flag --image <path> (or use --from-json <manifest.json>)"
                    .to_string()
            })?;
        let lbl_str = label
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty())
            .ok_or_else(|| {
                "missing required flag --label <label> (or use --from-json <manifest.json>)"
                    .to_string()
            })?;
        let p = Path::new(&img_str);
        let img_path = if p.is_absolute() || p.is_file() {
            p.to_path_buf()
        } else {
            root.join(p)
        };
        vec![SpatialSetRefInput {
            id,
            label: lbl_str,
            image: img_path,
            notes,
        }]
    };

    Ok(AddSetRefsRequest {
        set_id,
        items,
        replace,
    })
}

fn format_add_set_refs_human(report: &AddSetRefsReport, dry_run: bool) -> String {
    let tag = if dry_run {
        "add-set-ref (dry-run)"
    } else {
        "add-set-ref"
    };
    let mut lines = vec![format!(
        "{tag}: set={} ('{}') | added={} replaced={} | total_refs={}->{} | undo_depth={}",
        report.set_id,
        report.set_name,
        report.added_count,
        report.replaced_count,
        report.total_refs_before,
        report.total_refs_after,
        report.undo_depth,
    )];
    for item in &report.items {
        lines.push(format!(
            "  [{}] {} ('{}') -> {} (sha256={})",
            item.action,
            item.id,
            item.label,
            item.path,
            &item.sha256[..item.sha256.len().min(12)]
        ));
    }
    lines.join("\n")
}

pub(crate) fn cmd_add_set_ref(root: &Path, args: &Value, opts: &DispatchOptions) -> CommandOutcome {
    let req = match parse_add_set_ref_request(root, args) {
        Ok(r) => r,
        Err(msg) => return CommandOutcome::err("add-set-ref", 2, opts.dry_run, msg),
    };

    if opts.dry_run {
        return match dry_run_add_set_refs_in_workspace(root, &req) {
            Ok(report) => {
                let human = format_add_set_refs_human(&report, true);
                CommandOutcome::ok(
                    "add-set-ref",
                    true,
                    json!({ "status": "dry_run", "result": report }),
                    human,
                )
            }
            Err(e) => CommandOutcome::err("add-set-ref", 1, true, e),
        };
    }

    match add_set_refs_in_workspace(root, &req) {
        Ok(report) => {
            let human = format_add_set_refs_human(&report, false);
            CommandOutcome::ok(
                "add-set-ref",
                false,
                json!({ "status": "ok", "result": report }),
                human,
            )
        }
        Err(e) => CommandOutcome::err("add-set-ref", 1, false, e),
    }
}
