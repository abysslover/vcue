//! Core canonical object asset mutations (`ProjectV4.objects`) with undo history,
//! SHA-256 reference image verification, structured generation job emission, and
//! shot-level object reference resolution.

use crate::v4_plan_text::sanitize_plan_text;
use crate::v4_remarks_ops::utc_now_rfc3339;
use crate::v4_workflow::{load_v4_workspace, save_v4_workspace_pair_unlocked};
use crate::v4_workspace_merge::WorkspaceLockGuard;
use serde::{Deserialize, Serialize};
use serde_json::json;
use std::collections::BTreeSet;
use std::fs::{self, File};
use std::io::Read;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use vcue_model::{
    contains_middle_dot, sha256_bytes, sha256_file, ObjectAsset, ObjectCategory, ObjectGenRequest,
    ObjectGenStatus, ObjectRefImage, ProjectV4,
};

pub const OBJECT_GEN_PROVIDERS: &[&str] = &["p-image-oss", "qwen-edit", "ideogram-4.6"];
pub const OBJECT_REQUESTS_REL_DIR: &str = "work/object_requests";
pub const SCHEMA_OBJECT_GEN_JOB: &str = "vcue.object_gen_job/v1";

const MAX_OBJECT_ID_LEN: usize = 80;
const ALLOWED_IMAGE_EXTS: &[&str] = &["png", "jpg", "jpeg", "webp"];
static TMP_FILE_SEQ: AtomicU64 = AtomicU64::new(1);

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AddObjectInput {
    #[serde(default)]
    pub id: Option<String>,
    pub name: String,
    #[serde(default)]
    pub category: ObjectCategory,
    #[serde(default)]
    pub description: String,
    #[serde(default)]
    pub prompt: String,
    #[serde(default)]
    pub state_variants: Vec<String>,
    #[serde(default)]
    pub linked_set_id: Option<String>,
    #[serde(default)]
    pub shot_ids: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ObjectRefInput {
    pub object_id: String,
    pub id: Option<String>,
    pub label: String,
    pub image: PathBuf,
    pub notes: String,
    pub replace: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ObjectGenRequestInput {
    pub object_id: String,
    #[serde(default)]
    pub provider: Option<String>,
    #[serde(default)]
    pub profile: Option<String>,
    #[serde(default)]
    pub prompt: Option<String>,
    #[serde(default)]
    pub resolution: Option<String>,
    #[serde(default)]
    pub lico_session: Option<String>,
    #[serde(default)]
    pub notes: String,
}

/// Provenance record describing canonical `ObjectAsset` master references resolved for a shot.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ObjectRefInheritanceReport {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub shot_id: Option<String>,
    #[serde(default)]
    pub suppressed: bool,
    #[serde(default)]
    pub inherited_object_ids: Vec<String>,
    #[serde(default)]
    pub inherited_ref_ids: Vec<String>,
    #[serde(default)]
    pub inherited_paths: Vec<String>,
}

/// Returns the next provider in the canonical cycling order.
pub fn next_object_provider(current: &str) -> &'static str {
    let idx = OBJECT_GEN_PROVIDERS
        .iter()
        .position(|p| p.eq_ignore_ascii_case(current.trim()))
        .unwrap_or(0);
    OBJECT_GEN_PROVIDERS[(idx + 1) % OBJECT_GEN_PROVIDERS.len()]
}

/// Default quantization/model profile for a given object generation provider.
pub fn default_object_profile(provider: &str) -> &'static str {
    match provider.trim().to_ascii_lowercase().as_str() {
        "qwen-edit" => "fp8",
        "ideogram-4.6" => "api",
        _ => "w4a8",
    }
}

/// Default output resolution for a given object generation provider.
pub fn default_object_resolution(provider: &str) -> &'static str {
    match provider.trim().to_ascii_lowercase().as_str() {
        "qwen-edit" => "1344x768",
        "ideogram-4.6" => "1024x1024",
        _ => "2720x1536",
    }
}

fn normalize_provider(raw: Option<&str>) -> Result<String, String> {
    let val = raw.unwrap_or("p-image-oss").trim().to_ascii_lowercase();
    if OBJECT_GEN_PROVIDERS.contains(&val.as_str()) {
        Ok(val)
    } else {
        Err(format!(
            "unsupported object generation provider '{val}' (expected one of: {})",
            OBJECT_GEN_PROVIDERS.join(", ")
        ))
    }
}

fn sanitize_no_middot(raw: &str) -> String {
    sanitize_plan_text(raw).trim().to_string()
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

fn validate_safe_id(kind: &str, raw: &str) -> Result<String, String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err(format!("{kind} must not be empty"));
    }
    if trimmed.len() > MAX_OBJECT_ID_LEN {
        return Err(format!(
            "{kind} '{trimmed}' length {} exceeds max {MAX_OBJECT_ID_LEN}",
            trimmed.len()
        ));
    }
    if trimmed.starts_with('-')
        || trimmed.starts_with('.')
        || trimmed.contains("..")
        || trimmed.contains('/')
        || trimmed.contains('\\')
        || contains_middle_dot(trimmed)
        || trimmed.chars().any(char::is_control)
    {
        return Err(format!(
            "invalid {kind} '{trimmed}': disallowed characters or path separators"
        ));
    }
    Ok(trimmed.to_string())
}

fn safe_dir_segment(id: &str, fallback_prefix: &str) -> String {
    let slug = ascii_slug(id);
    if id.is_ascii() && !slug.is_empty() {
        slug.chars().take(64).collect()
    } else {
        let hash8 = &sha256_bytes(id.as_bytes())[..8];
        if slug.is_empty() {
            format!("{fallback_prefix}_{hash8}")
        } else {
            let prefix: String = slug.chars().take(48).collect();
            format!("{prefix}_{hash8}")
        }
    }
}

fn derive_object_id(project: &ProjectV4, explicit_id: Option<&str>, name: &str) -> Result<String, String> {
    if let Some(raw) = explicit_id {
        let id = validate_safe_id("object id", raw)?;
        if project.object(&id).is_some() {
            return Err(format!("object id '{id}' already exists"));
        }
        return Ok(id);
    }
    let base_slug = ascii_slug(name);
    let prefix = if base_slug.is_empty() {
        format!("obj_{}", &sha256_bytes(name.as_bytes())[..6])
    } else {
        format!("obj_{}", base_slug.chars().take(32).collect::<String>())
    };
    if project.object(&prefix).is_none() {
        return validate_safe_id("object id", &prefix);
    }
    for seq in 2u32..=9999 {
        let cand = format!("{prefix}_{seq:02}");
        if project.object(&cand).is_none() {
            return validate_safe_id("object id", &cand);
        }
    }
    Err(format!("could not allocate unique object id for '{name}'"))
}

fn derive_ref_id(explicit_id: Option<&str>, label: &str) -> Result<String, String> {
    if let Some(raw) = explicit_id {
        return validate_safe_id("object ref id", raw);
    }
    let slug = ascii_slug(label);
    let has_non_ascii = !label.is_ascii();
    let derived = if !has_non_ascii && !slug.is_empty() {
        slug.chars().take(48).collect()
    } else {
        let hash8 = &sha256_bytes(label.as_bytes())[..8];
        if slug.is_empty() {
            format!("ref_{hash8}")
        } else {
            format!("{}_{hash8}", slug.chars().take(32).collect::<String>())
        }
    };
    validate_safe_id("object ref id", &derived)
}

/// Validates image header and returns `(ext, sha256, optional (width, height))`.
fn validate_and_probe_image(src_path: &Path) -> Result<(String, String, Option<(u32, u32)>), String> {
    if !src_path.is_file() {
        return Err(format!("object reference image not found: {}", src_path.display()));
    }
    let ext = src_path
        .extension()
        .and_then(|e| e.to_str())
        .map(str::to_ascii_lowercase)
        .filter(|s| ALLOWED_IMAGE_EXTS.contains(&s.as_str()))
        .ok_or_else(|| {
            format!("unsupported image extension for '{}' (expected .png/.jpg/.jpeg/.webp)", src_path.display())
        })?;
    if fs::metadata(src_path).map_err(|e| format!("stat '{}': {e}", src_path.display()))?.len() == 0 {
        return Err(format!("object reference image '{}' is empty (0 bytes)", src_path.display()));
    }
    let mut hdr = [0u8; 32];
    let n = File::open(src_path)
        .and_then(|mut f| f.read(&mut hdr))
        .map_err(|e| format!("read '{}': {e}", src_path.display()))?;
    let header_ok = match ext.as_str() {
        "png" => n >= 8 && &hdr[..8] == b"\x89PNG\r\n\x1a\n",
        "jpg" | "jpeg" => n >= 3 && hdr[0] == 0xFF && hdr[1] == 0xD8 && hdr[2] == 0xFF,
        "webp" => n >= 12 && &hdr[..4] == b"RIFF" && &hdr[8..12] == b"WEBP",
        _ => false,
    };
    if !header_ok {
        return Err(format!("file '{}' does not have a valid {ext} image header", src_path.display()));
    }
    let dims = parse_image_dimensions(&ext, &hdr[..n]);
    let sha = sha256_file(src_path).map_err(|e| format!("hash '{}': {e}", src_path.display()))?;
    Ok((ext, sha, dims))
}

/// Parses PNG IHDR or WebP VP8X/VP8L dimensions from the leading header bytes.
pub fn parse_image_dimensions(ext: &str, hdr: &[u8]) -> Option<(u32, u32)> {
    match ext {
        "png" if hdr.len() >= 24 && &hdr[12..16] == b"IHDR" => {
            let w = u32::from_be_bytes([hdr[16], hdr[17], hdr[18], hdr[19]]);
            let h = u32::from_be_bytes([hdr[20], hdr[21], hdr[22], hdr[23]]);
            if w > 0 && h > 0 { Some((w, h)) } else { None }
        }
        "webp" if hdr.len() >= 30 && &hdr[12..16] == b"VP8X" => {
            let w = (u32::from_le_bytes([hdr[24], hdr[25], hdr[26], 0])) + 1;
            let h = (u32::from_le_bytes([hdr[27], hdr[28], hdr[29], 0])) + 1;
            if w > 0 && h > 0 { Some((w, h)) } else { None }
        }
        "webp" if hdr.len() >= 25 && &hdr[12..16] == b"VP8L" => {
            let b0 = hdr[21] as u32;
            let b1 = hdr[22] as u32;
            let b2 = hdr[23] as u32;
            let b3 = hdr[24] as u32;
            let w = (b0 | ((b1 & 0x3F) << 8)) + 1;
            let h = (((b1 >> 6) | (b2 << 2) | ((b3 & 0x0F) << 10))) + 1;
            if w > 0 && h > 0 { Some((w, h)) } else { None }
        }
        _ => None,
    }
}

fn write_bytes_atomic(dst: &Path, bytes: &[u8]) -> Result<(), String> {
    let parent = dst.parent().unwrap_or_else(|| Path::new("."));
    fs::create_dir_all(parent).map_err(|e| format!("mkdir '{}': {e}", parent.display()))?;
    let name = dst.file_name().and_then(|n| n.to_str()).unwrap_or("tmp");
    let tmp = parent.join(format!(".{name}.tmp.{}.{}", std::process::id(), TMP_FILE_SEQ.fetch_add(1, Ordering::Relaxed)));
    if let Err(e) = fs::write(&tmp, bytes) {
        let _ = fs::remove_file(&tmp);
        return Err(format!("write '{}': {e}", dst.display()));
    }
    if let Err(e) = fs::rename(&tmp, dst) {
        let _ = fs::remove_file(&tmp);
        return Err(format!("finalize '{}': {e}", dst.display()));
    }
    Ok(())
}

fn copy_file_atomic(src: &Path, dst: &Path) -> Result<(), String> {
    let parent = dst.parent().unwrap_or_else(|| Path::new("."));
    fs::create_dir_all(parent).map_err(|e| format!("mkdir '{}': {e}", parent.display()))?;
    let name = dst.file_name().and_then(|n| n.to_str()).unwrap_or("obj_ref");
    let tmp = parent.join(format!(".{name}.tmp.{}.{}", std::process::id(), TMP_FILE_SEQ.fetch_add(1, Ordering::Relaxed)));
    if let Err(e) = fs::copy(src, &tmp) {
        let _ = fs::remove_file(&tmp);
        return Err(format!("copy '{}' -> '{}': {e}", src.display(), dst.display()));
    }
    if let Err(e) = fs::rename(&tmp, dst) {
        let _ = fs::remove_file(&tmp);
        return Err(format!("finalize '{}': {e}", dst.display()));
    }
    Ok(())
}

/// Inserts a new `ObjectAsset` into `project` after validating IDs, links, and text hygiene.
pub fn add_object_in_project(
    project: &mut ProjectV4,
    input: &AddObjectInput,
) -> Result<ObjectAsset, String> {
    let name = sanitize_no_middot(&input.name);
    if name.is_empty() {
        return Err("object name must not be empty".to_string());
    }
    let id = derive_object_id(project, input.id.as_deref(), &name)?;
    let description = sanitize_no_middot(&input.description);
    let prompt = sanitize_no_middot(&input.prompt);
    let linked_set_id = input
        .linked_set_id
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string);
    if let Some(ref sid) = linked_set_id {
        if project.set(sid).is_none() {
            return Err(format!("unknown linked SpatialSet '{sid}'"));
        }
    }
    let mut shot_ids = Vec::new();
    for sid_raw in &input.shot_ids {
        let sid = sid_raw.trim();
        if sid.is_empty() {
            continue;
        }
        if project.shot(sid).is_none() {
            return Err(format!("unknown shot '{sid}' for object '{id}'"));
        }
        if !shot_ids.iter().any(|existing| existing == sid) {
            shot_ids.push(sid.to_string());
        }
    }
    let state_variants: Vec<String> = input
        .state_variants
        .iter()
        .map(|s| sanitize_no_middot(s))
        .filter(|s| !s.is_empty())
        .collect();

    let asset = ObjectAsset {
        id,
        name,
        category: input.category,
        description,
        prompt,
        state_variants,
        reference_images: Vec::new(),
        linked_set_id,
        shot_ids,
        locked: false,
        requests: Vec::new(),
    };
    asset.validate().map_err(|e| e.to_string())?;
    project.objects.push(asset.clone());
    Ok(asset)
}

/// Adds a canonical `ObjectAsset` to the workspace with undo history and atomic save.
pub fn add_object(
    workspace_dir: &Path,
    input: &AddObjectInput,
) -> Result<(ObjectAsset, usize), String> {
    let _lock = WorkspaceLockGuard::acquire(workspace_dir)?;
    let (mut project, mut history) = load_v4_workspace(workspace_dir)?;
    let prev = project.clone();
    let asset = add_object_in_project(&mut project, input)?;
    history.push_undo(format!("Add object: {} ({})", asset.name, asset.id), prev);
    save_v4_workspace_pair_unlocked(workspace_dir, &project, &history)?;
    Ok((asset, history.undo_stack.len()))
}

/// Updates editable metadata fields on an existing `ObjectAsset` with undo history.
pub fn update_object_fields(
    workspace_dir: &Path,
    object_id: &str,
    name: Option<&str>,
    category: Option<ObjectCategory>,
    description: Option<&str>,
    prompt: Option<&str>,
    linked_set_id: Option<Option<&str>>,
) -> Result<(ObjectAsset, usize), String> {
    let _lock = WorkspaceLockGuard::acquire(workspace_dir)?;
    let (mut project, mut history) = load_v4_workspace(workspace_dir)?;
    let prev = project.clone();
    if let Some(Some(sid)) = linked_set_id {
        let trimmed = sid.trim();
        if !trimmed.is_empty() && project.set(trimmed).is_none() {
            return Err(format!("unknown linked SpatialSet '{trimmed}'"));
        }
    }
    let obj = project
        .object_mut(object_id.trim())
        .ok_or_else(|| format!("unknown object '{}'", object_id.trim()))?;
    if let Some(n) = name {
        let clean = sanitize_no_middot(n);
        if clean.is_empty() {
            return Err("object name must not be empty".to_string());
        }
        obj.name = clean;
    }
    if let Some(cat) = category {
        obj.category = cat;
    }
    if let Some(d) = description {
        obj.description = sanitize_no_middot(d);
    }
    if let Some(p) = prompt {
        obj.prompt = sanitize_no_middot(p);
    }
    if let Some(ls) = linked_set_id {
        obj.linked_set_id = ls
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string);
    }
    obj.validate().map_err(|e| e.to_string())?;
    let updated = obj.clone();
    history.push_undo(format!("Edit object: {}", updated.id), prev);
    save_v4_workspace_pair_unlocked(workspace_dir, &project, &history)?;
    Ok((updated, history.undo_stack.len()))
}

/// Copies and registers a verified reference image onto an `ObjectAsset` with undo history.
pub fn add_object_ref_image(
    workspace_dir: &Path,
    input: &ObjectRefInput,
) -> Result<(ObjectRefImage, usize), String> {
    let _lock = WorkspaceLockGuard::acquire(workspace_dir)?;
    let (mut project, mut history) = load_v4_workspace(workspace_dir)?;
    let oid = input.object_id.trim();
    let label = sanitize_no_middot(&input.label);
    if label.is_empty() {
        return Err("object reference image label must not be empty".to_string());
    }
    let obj = project
        .object(oid)
        .ok_or_else(|| format!("unknown object '{oid}'"))?;
    let ref_id = derive_ref_id(input.id.as_deref(), &label)?;
    let is_replace = obj.reference_images.iter().any(|r| r.id == ref_id);
    if is_replace && !input.replace {
        return Err(format!(
            "reference image id '{ref_id}' already exists on object '{oid}' (pass --replace to overwrite)"
        ));
    }

    let (ext, src_sha, dims) = validate_and_probe_image(&input.image)?;
    let safe_obj_dir = safe_dir_segment(oid, "obj");
    let stem = safe_dir_segment(&ref_id, "ref");
    let mut dest_rel = format!("assets/objects/{safe_obj_dir}/{stem}.{ext}");
    let mut dest_abs = workspace_dir.join(&dest_rel);
    let mut needs_copy = true;
    if dest_abs.is_file() {
        if let Ok(existing_sha) = sha256_file(&dest_abs) {
            if existing_sha == src_sha {
                needs_copy = false;
            }
        }
    }
    if needs_copy && dest_abs.exists() {
        loop {
            let seq = history.allocate_asset_seq();
            let rel = format!("assets/objects/{safe_obj_dir}/{stem}_v{seq:04}.{ext}");
            let abs = workspace_dir.join(&rel);
            if !abs.exists() {
                dest_rel = rel;
                dest_abs = abs;
                break;
            }
        }
    }
    if needs_copy {
        copy_file_atomic(&input.image, &dest_abs)?;
    }
    let verified_sha = sha256_file(&dest_abs)
        .map_err(|e| format!("failed verifying copied object ref '{}': {e}", dest_abs.display()))?;
    if verified_sha != src_sha {
        return Err(format!(
            "SHA-256 mismatch after copying '{}': expected {src_sha}, got {verified_sha}",
            dest_abs.display()
        ));
    }

    let entry = ObjectRefImage {
        id: ref_id.clone(),
        label,
        path: dest_rel,
        sha256: verified_sha,
        notes: sanitize_no_middot(&input.notes),
        width: dims.map(|(w, _)| w),
        height: dims.map(|(_, h)| h),
    };
    let prev = project.clone();
    let obj_mut = project
        .object_mut(oid)
        .ok_or_else(|| format!("unknown object '{oid}'"))?;
    if let Some(existing) = obj_mut.reference_images.iter_mut().find(|r| r.id == ref_id) {
        *existing = entry.clone();
    } else {
        obj_mut.reference_images.push(entry.clone());
    }
    obj_mut.validate().map_err(|e| e.to_string())?;
    history.push_undo(format!("Add object ref: {oid} ({ref_id})"), prev);
    save_v4_workspace_pair_unlocked(workspace_dir, &project, &history)?;
    Ok((entry, history.undo_stack.len()))
}

fn allocate_request_id(obj: &ObjectAsset) -> String {
    let mut max_n = 0u64;
    for r in &obj.requests {
        if let Some(rest) = r.id.strip_prefix("req_") {
            if let Ok(n) = rest.parse::<u64>() {
                max_n = max_n.max(n);
            }
        }
    }
    let next = max_n.max(obj.requests.len() as u64).saturating_add(1);
    format!("req_{next:04}")
}

/// Creates a structured generation request and emits a ready-to-run job JSON file under
/// `work/object_requests/<req_id>.json`, recording undo history atomically.
pub fn create_object_gen_request(
    workspace_dir: &Path,
    input: &ObjectGenRequestInput,
) -> Result<(ObjectGenRequest, PathBuf, usize), String> {
    let _lock = WorkspaceLockGuard::acquire(workspace_dir)?;
    let (mut project, mut history) = load_v4_workspace(workspace_dir)?;
    let oid = input.object_id.trim();
    let obj = project
        .object(oid)
        .ok_or_else(|| format!("unknown object '{oid}'"))?;

    let provider = normalize_provider(input.provider.as_deref())?;
    let profile = input
        .profile
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| default_object_profile(&provider))
        .to_string();
    let resolution = input
        .resolution
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| default_object_resolution(&provider))
        .to_string();
    let prompt_raw = input
        .prompt
        .as_deref()
        .filter(|s| !s.trim().is_empty())
        .unwrap_or(if !obj.prompt.trim().is_empty() {
            obj.prompt.as_str()
        } else {
            obj.description.as_str()
        });
    let prompt = sanitize_no_middot(prompt_raw);
    if prompt.is_empty() {
        return Err(format!(
            "object '{oid}' generation request requires a non-empty prompt"
        ));
    }
    let notes = sanitize_no_middot(&input.notes);
    let lico_session = input
        .lico_session
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string);

    let req_seq_id = allocate_request_id(obj);
    let safe_obj = safe_dir_segment(oid, "obj");
    let job_file_name = format!("{safe_obj}_{req_seq_id}.json");
    let job_rel = format!("{OBJECT_REQUESTS_REL_DIR}/{job_file_name}");
    let job_abs = workspace_dir.join(&job_rel);
    let created_at = utc_now_rfc3339();
    let status = if lico_session.is_some() {
        ObjectGenStatus::DispatchedLico
    } else {
        ObjectGenStatus::EmittedJob
    };

    let ref_paths: Vec<serde_json::Value> = obj
        .reference_images
        .iter()
        .map(|r| {
            json!({
                "id": r.id,
                "label": r.label,
                "path": r.path,
                "sha256": r.sha256,
            })
        })
        .collect();
    let job_payload = json!({
        "schema": SCHEMA_OBJECT_GEN_JOB,
        "request_id": req_seq_id,
        "created_at": created_at,
        "object_id": obj.id,
        "object_name": obj.name,
        "category": obj.category.as_str(),
        "provider": provider,
        "profile": profile,
        "resolution": resolution,
        "prompt": prompt,
        "state_variants": obj.state_variants,
        "reference_images": ref_paths,
        "linked_set_id": obj.linked_set_id,
        "shot_ids": obj.shot_ids,
        "status": status.as_str(),
        "lico_session": lico_session,
        "notes": notes,
    });
    let job_bytes = serde_json::to_vec_pretty(&job_payload)
        .map_err(|e| format!("failed serializing object job JSON: {e}"))?;
    write_bytes_atomic(&job_abs, &job_bytes)?;

    let req = ObjectGenRequest {
        id: req_seq_id,
        created_at,
        provider,
        profile,
        prompt,
        resolution,
        status,
        lico_session,
        job_path: Some(job_rel),
        notes,
    };

    let prev = project.clone();
    let obj_mut = project
        .object_mut(oid)
        .ok_or_else(|| format!("unknown object '{oid}'"))?;
    obj_mut.requests.push(req.clone());
    obj_mut.validate().map_err(|e| e.to_string())?;
    history.push_undo(format!("Request object gen: {oid} ({})", req.id), prev);
    save_v4_workspace_pair_unlocked(workspace_dir, &project, &history)?;
    Ok((req, job_abs, history.undo_stack.len()))
}

/// Toggles (or explicitly sets) `locked` on an `ObjectAsset` with undo history.
pub fn toggle_object_lock(
    workspace_dir: &Path,
    object_id: &str,
    explicit_locked: Option<bool>,
) -> Result<(bool, usize), String> {
    let _lock = WorkspaceLockGuard::acquire(workspace_dir)?;
    let (mut project, mut history) = load_v4_workspace(workspace_dir)?;
    let prev = project.clone();
    let oid = object_id.trim();
    let obj = project
        .object_mut(oid)
        .ok_or_else(|| format!("unknown object '{oid}'"))?;
    let next_locked = explicit_locked.unwrap_or(!obj.locked);
    obj.locked = next_locked;
    let label = if next_locked {
        format!("Lock object: {oid}")
    } else {
        format!("Unlock object: {oid}")
    };
    history.push_undo(label, prev);
    save_v4_workspace_pair_unlocked(workspace_dir, &project, &history)?;
    Ok((next_locked, history.undo_stack.len()))
}

/// Links or unlinks a `shot_id` on an `ObjectAsset` with undo history.
pub fn link_object_shot(
    workspace_dir: &Path,
    object_id: &str,
    shot_id: &str,
    unlink: bool,
) -> Result<(bool, Vec<String>, usize), String> {
    let _lock = WorkspaceLockGuard::acquire(workspace_dir)?;
    let (mut project, mut history) = load_v4_workspace(workspace_dir)?;
    let oid = object_id.trim();
    let sid = shot_id.trim();
    if sid.is_empty() {
        return Err("shot id must not be empty".to_string());
    }
    if !unlink && project.shot(sid).is_none() {
        return Err(format!("unknown shot '{sid}' in workspace"));
    }
    let prev = project.clone();
    let obj = project
        .object_mut(oid)
        .ok_or_else(|| format!("unknown object '{oid}'"))?;
    let is_linked = if unlink {
        obj.shot_ids.retain(|s| s != sid);
        false
    } else {
        if !obj.shot_ids.iter().any(|s| s == sid) {
            obj.shot_ids.push(sid.to_string());
        }
        true
    };
    let shot_ids = obj.shot_ids.clone();
    let label = if is_linked {
        format!("Link object {oid} -> {sid}")
    } else {
        format!("Unlink object {oid} <- {sid}")
    };
    history.push_undo(label, prev);
    save_v4_workspace_pair_unlocked(workspace_dir, &project, &history)?;
    Ok((is_linked, shot_ids, history.undo_stack.len()))
}

/// Resolves verified reference master image paths from all `ObjectAsset`s linked to `shot_id`.
pub fn resolve_shot_object_refs(
    workspace_dir: &Path,
    project: Option<&ProjectV4>,
    shot_id: Option<&str>,
    no_object_ref: bool,
) -> Result<(Vec<PathBuf>, ObjectRefInheritanceReport), String> {
    let mut report = ObjectRefInheritanceReport {
        shot_id: shot_id.map(str::to_string),
        suppressed: no_object_ref,
        ..Default::default()
    };
    if no_object_ref {
        return Ok((Vec::new(), report));
    }
    let (Some(proj), Some(sid)) = (project, shot_id) else {
        return Ok((Vec::new(), report));
    };
    let mut seen: BTreeSet<String> = BTreeSet::new();
    let mut paths = Vec::new();
    for obj in &proj.objects {
        if !obj.shot_ids.iter().any(|s| s == sid) {
            continue;
        }
        if obj.reference_images.is_empty() {
            continue;
        }
        let mut used_obj = false;
        for r in &obj.reference_images {
            let abs = crate::v4_pipeline_backends::resolve_workspace_path(workspace_dir, &r.path);
            if !abs.is_file() {
                return Err(format!(
                    "inherited object '{}' reference '{}' file not found on disk: {}",
                    obj.id,
                    r.id,
                    abs.display()
                ));
            }
            let key = r.path.replace('\\', "/");
            if seen.insert(key.clone()) {
                paths.push(PathBuf::from(&r.path));
                report.inherited_ref_ids.push(format!("{}:{}", obj.id, r.id));
                report.inherited_paths.push(key);
                used_obj = true;
            }
        }
        if used_obj {
            report.inherited_object_ids.push(obj.id.clone());
        }
    }
    Ok((paths, report))
}
