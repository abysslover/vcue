//! Shot input path collection, ComfyUI `/upload/image` media uploads (including MP4 frame-0
//! PNG extraction via `ffmpeg`), standard ComfyUI API workflow assembly, and safe external
//! workflow template placeholder substitution.

use crate::v4_pipeline_backends::{
    collect_shot_negative_prompts, collect_shot_recipe_inputs, deterministic_seed,
    resolve_workspace_path, slugify_id,
};
use serde_json::{json, Value};
use std::collections::BTreeSet;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::AtomicBool;
use std::time::{SystemTime, UNIX_EPOCH};
use vcue_job::crypto::canonical_json;
use vcue_job::{
    validate_compiled_comfy_graph, validate_downloaded_media, validate_no_forbidden_episode,
    validate_payload_no_forbidden_episode, ComfyUiPayloadBuilder, ComfyUiPayloadRequest,
    ExpectedMediaKind, LiveComfyAdapter, LiveGpuTimeouts, ModelProfile,
};
use vcue_model::{sha256_bytes, sha256_file, FileRef, ProjectV4, QualityTier, Shot};
use vcue_splice::{find_ffmpeg_bin, run_command_cancellable};

pub const WORKSPACE_WORKFLOW_TEMPLATE_FILENAME: &str = "vcue_workflow_template.json";
pub const ENV_VCUE_COMFYUI_WORKFLOW_TEMPLATE: &str = "VCUE_COMFYUI_WORKFLOW_TEMPLATE";
pub const ENV_VCUE_COMFYUI_CHECKPOINT: &str = "VCUE_COMFYUI_CHECKPOINT";

pub(crate) struct PreparedLiveWorkflow {
    pub workflow: Value,
    pub payload_sha256: String,
    pub prompt: String,
    pub seed: u64,
    pub inputs: Vec<FileRef>,
    pub role_inputs: Vec<vcue_model::RoleBoundInput>,
    pub guidance_used: Option<FileRef>,
    pub uploaded_files: Vec<String>,
}

struct TempPathGuard(PathBuf);

impl Drop for TempPathGuard {
    fn drop(&mut self) {
        let _ = fs::remove_file(&self.0);
    }
}

/// Collects EVERY filesystem path referenced by `shot` (workspace, guidance, workflow template,
/// every shot line audio WAV, every referenced character sheet view PNG, every blocking 2D
/// keyframe/animatic/Blender pass, and every recipe input) so original AND canonical symlink
/// targets are verified against `gen_08` before any network call.
pub(crate) fn collect_all_shot_guard_paths(
    workspace_dir: &Path,
    project: &ProjectV4,
    shot: &Shot,
    guidance_abs: Option<&Path>,
    template_abs: Option<&Path>,
) -> Vec<PathBuf> {
    let mut out = vec![workspace_dir.to_path_buf()];
    if let Some(gp) = guidance_abs {
        out.push(gp.to_path_buf());
    }
    if let Some(tp) = template_abs {
        out.push(tp.to_path_buf());
    }
    for sl in &shot.lines {
        if let Some(line) = project.line(&sl.line_id) {
            if let Some(ref audio) = line.audio {
                out.push(PathBuf::from(&audio.path));
                out.push(resolve_workspace_path(workspace_dir, &audio.path));
            }
        }
    }
    for sheet_id in &shot.sheet_ids {
        if let Some(sheet) = project.sheet(sheet_id) {
            for (_, fref) in sheet.views.iter_named() {
                out.push(PathBuf::from(&fref.path));
                out.push(resolve_workspace_path(workspace_dir, &fref.path));
            }
        }
    }
    if let Some(ref blk) = shot.blocking {
        for kf in &blk.animatic_2d.keyframes {
            out.push(PathBuf::from(&kf.path));
            out.push(resolve_workspace_path(workspace_dir, &kf.path));
        }
        for opt in [
            &blk.animatic_2d.external_clip,
            &blk.animatic_2d.rendered_animatic,
            &blk.passes.blend_file,
            &blk.passes.viewport_png,
            &blk.passes.depth_png,
            &blk.passes.pose_png,
        ] {
            if let Some(fref) = opt {
                out.push(PathBuf::from(&fref.path));
                out.push(resolve_workspace_path(workspace_dir, &fref.path));
            }
        }
    }
    for fref in collect_shot_recipe_inputs(project, &shot.id) {
        out.push(PathBuf::from(&fref.path));
        out.push(resolve_workspace_path(workspace_dir, &fref.path));
    }
    out
}

/// Resolves an optional external ComfyUI workflow template JSON in priority order:
/// 1. `explicit_path` from request,
/// 2. `<workspace_dir>/vcue_workflow_template.json`,
/// 3. `$VCUE_COMFYUI_WORKFLOW_TEMPLATE`.
pub(crate) fn resolve_workflow_template_path(
    workspace_dir: &Path,
    explicit_path: Option<&Path>,
) -> Option<PathBuf> {
    if let Some(p) = explicit_path {
        let s = p.to_string_lossy();
        if !s.trim().is_empty() {
            return Some(resolve_workspace_path(workspace_dir, &s));
        }
    }
    let ws_tpl = workspace_dir.join(WORKSPACE_WORKFLOW_TEMPLATE_FILENAME);
    if ws_tpl.is_file() {
        return Some(ws_tpl);
    }
    if let Ok(env_val) = std::env::var(ENV_VCUE_COMFYUI_WORKFLOW_TEMPLATE) {
        let trimmed = env_val.trim();
        if !trimmed.is_empty() {
            return Some(PathBuf::from(trimmed));
        }
    }
    None
}

/// Enforces P1-1: production builds require a real external ComfyUI workflow template JSON
/// rather than falling back to the dummy `video_draft_480p_v1` placeholder graph.
pub fn validate_workflow_template_requirement(
    template_abs: Option<&Path>,
    require_external: bool,
) -> Result<(), String> {
    if require_external && template_abs.is_none() {
        return Err(
            "live GPU submission refused: production mode requires a real external ComfyUI workflow template JSON (--workflow-template, <workspace>/vcue_workflow_template.json, or VCUE_COMFYUI_WORKFLOW_TEMPLATE); fallback dummy graph 'video_draft_480p_v1' is forbidden"
                .to_string(),
        );
    }
    if let Some(p) = template_abs {
        if !p.is_file() {
            return Err(format!("workflow template file not found: {}", p.display()));
        }
    }
    Ok(())
}

/// Computes the canonical prompt text for a shot + optional override (shared between initial
/// submission and resume validation so P1-3 comparisons are exact).
pub(crate) fn compute_effective_prompt(shot: &Shot, prompt_override: Option<&str>) -> String {
    prompt_override
        .map(|p| p.replace('\u{00B7}', " "))
        .filter(|p| !p.trim().is_empty())
        .unwrap_or_else(|| {
            format!(
                "{}: {}",
                shot.title.replace('\u{00B7}', " "),
                shot.direction.replace('\u{00B7}', " ")
            )
        })
}

/// P1-2: Returns `true` ONLY when a `LoadImage` node ID in the compiled ComfyUI prompt graph
/// is actually referenced by at least one other node's input (`["<load_node_id>", <slot>]`).
pub fn is_load_image_wired_in_workflow(workflow: &Value) -> bool {
    let Some(nodes) = workflow.as_object() else {
        return false;
    };
    let load_ids: BTreeSet<&str> = nodes
        .iter()
        .filter_map(|(id, node)| {
            (node.get("class_type").and_then(Value::as_str) == Some("LoadImage"))
                .then_some(id.as_str())
        })
        .collect();
    if load_ids.is_empty() {
        return false;
    }
    for (node_id, node) in nodes {
        let Some(inputs) = node.get("inputs").and_then(Value::as_object) else {
            continue;
        };
        for val in inputs.values() {
            if let Some(arr) = val.as_array() {
                if arr.len() >= 2 {
                    if let (Some(src_id), Some(_slot)) = (arr[0].as_str(), arr[1].as_u64()) {
                        if src_id != node_id.as_str() && load_ids.contains(src_id) {
                            return true;
                        }
                    }
                }
            }
        }
    }
    false
}

/// Shared input & role-input collector for template / standard ComfyUI live GPU jobs so
/// `prepare_and_upload_live_workflow` and `compute_incoming_resume_fingerprint` produce
/// byte-identical deduplicated `inputs` and `role_inputs` (including duplicate sheet views and
/// external `workflow_template` sha256).
pub(crate) fn collect_template_inputs_and_roles(
    workspace_dir: &Path,
    project: &ProjectV4,
    shot_id: &str,
    prompt_file_ref: Option<&FileRef>,
    guidance_ref: Option<&FileRef>,
    template_abs: Option<&Path>,
) -> Result<(Vec<FileRef>, Vec<vcue_model::RoleBoundInput>), String> {
    let mut inputs = Vec::new();
    let mut seen: BTreeSet<(String, String)> = BTreeSet::new();
    let mut role_inputs = Vec::new();
    let mut push_inp = |fref: FileRef| {
        if seen.insert((fref.path.clone(), fref.sha256.clone())) {
            inputs.push(fref);
        }
    };
    for fref in collect_shot_recipe_inputs(project, shot_id) {
        push_inp(fref);
    }
    if let Some(pf) = prompt_file_ref {
        push_inp(pf.clone());
    }
    if let Some(g) = guidance_ref {
        role_inputs.push(vcue_model::RoleBoundInput {
            role: "guidance".to_string(),
            path: g.path.clone(),
            sha256: g.sha256.clone(),
        });
        push_inp(g.clone());
    }
    if let Some(tpl) = template_abs {
        if tpl.is_file() {
            let tpl_sha = sha256_file(tpl)
                .map_err(|e| format!("sha256 workflow template {}: {e}", tpl.display()))?;
            let tpl_rel = tpl
                .strip_prefix(workspace_dir)
                .map(|r| r.to_string_lossy().replace('\\', "/"))
                .unwrap_or_else(|_| tpl.to_string_lossy().replace('\\', "/"));
            role_inputs.push(vcue_model::RoleBoundInput {
                role: "workflow_template".to_string(),
                path: tpl_rel.clone(),
                sha256: tpl_sha.clone(),
            });
            push_inp(FileRef {
                path: tpl_rel,
                sha256: tpl_sha,
            });
        }
    }
    Ok((inputs, role_inputs))
}

/// Validates guidance + sheet inputs, uploads them via `POST /upload/image` (extracting MP4
/// frame 0 PNG via `ffmpeg` when needed for `LoadImage`), builds the real standard ComfyUI API
/// graph (or substitutes placeholders into an external template), and re-scans final JSON.
#[allow(clippy::too_many_arguments)]
pub(crate) fn prepare_and_upload_live_workflow(
    workspace_dir: &Path,
    project: &ProjectV4,
    shot: &Shot,
    profile: &ModelProfile,
    tier: QualityTier,
    prompt_override: Option<&str>,
    prompt_file_ref: Option<FileRef>,
    negative_prompt_extra: &[String],
    seed_opt: Option<u64>,
    guidance_abs: Option<&Path>,
    template_abs: Option<&Path>,
    require_external_template: bool,
    endpoint_url: &str,
    approved_endpoint: &str,
    timeouts: LiveGpuTimeouts,
    cancel: &AtomicBool,
) -> Result<PreparedLiveWorkflow, String> {
    validate_workflow_template_requirement(template_abs, require_external_template)?;
    let prompt = compute_effective_prompt(shot, prompt_override);
    if prompt.trim().is_empty() {
        return Err("live GPU workflow refused: prompt must not be empty".to_string());
    }
    let sheet_abs_opt = first_referenced_sheet_png(workspace_dir, project, shot);
    if let Some(tpl_path) = template_abs {
        // Pre-validate template JSON & placeholders BEFORE uploading any media to ComfyUI.
        let raw = fs::read_to_string(tpl_path)
            .map_err(|e| format!("read workflow template {}: {e}", tpl_path.display()))?;
        let mut dry_tpl: Value = serde_json::from_str(&raw)
            .map_err(|e| format!("parse workflow template JSON {}: {e}", tpl_path.display()))?;
        if !dry_tpl.is_object() {
            return Err("workflow template root must be a JSON object".to_string());
        }
        let dry_ctx = TemplateVars {
            prompt: &prompt,
            negative_prompt: "",
            seed: seed_opt.unwrap_or(1),
            width: profile.width.max(64),
            height: profile.height.max(64),
            frames: shot.duration_frames.max(1),
            fps: profile.fps.max(1),
            steps: profile.steps.max(1),
            model: &profile.model_id,
            guidance_image: if guidance_abs.is_some() { "dry_guidance.png" } else { "" },
            guidance_video: if guidance_abs.is_some() { "dry_guidance.mp4" } else { "" },
            sheet_image: if sheet_abs_opt.is_some() { "dry_sheet.png" } else { "" },
            filename_prefix: "vcue_dry",
        };
        substitute_template_value(&mut dry_tpl, &dry_ctx);
        validate_compiled_comfy_graph(&dry_tpl).map_err(|e| e.to_string())?;
    }

    let mut uploaded_files = Vec::new();
    let mut guidance_image_remote: Option<String> = None;
    let mut guidance_video_remote: Option<String> = None;
    let mut sheet_image_remote: Option<String> = None;

    // 1. Validate & upload optional guidance file (MP4 or PNG) BEFORE POST /prompt.
    //    `guidance_used` is later gated on BOTH upload success AND actual graph wiring (P1-2)!
    let guidance_uploaded = if let Some(g_abs) = guidance_abs {
        let (g_ref, is_mp4) = validate_and_hash_guidance(workspace_dir, g_abs)?;
        let stem = content_addressed_stem(g_abs, &g_ref.sha256);
        if is_mp4 {
            let mp4_name = format!("{stem}.mp4");
            let up_mp4 = LiveComfyAdapter::upload_image(
                endpoint_url,
                approved_endpoint,
                g_abs,
                &mp4_name,
                "video/mp4",
                timeouts,
                cancel,
            )
            .map_err(|e| format!("upload MP4 guidance failed: {e}"))?;
            guidance_video_remote = Some(up_mp4.name.clone());
            uploaded_files.push(up_mp4.name);

            // Extract frame 0 PNG via ffmpeg and upload for LoadImage wiring
            let tmp_png = extract_mp4_frame0_png(workspace_dir, g_abs, cancel)?;
            let _guard = TempPathGuard(tmp_png.clone());
            let frame0_sha = sha256_file(&tmp_png)
                .map_err(|e| format!("sha256 extracted guidance frame 0: {e}"))?;
            let png_name = format!("{stem}_f0_{}.png", &frame0_sha[..10.min(frame0_sha.len())]);
            let up_png = LiveComfyAdapter::upload_image(
                endpoint_url,
                approved_endpoint,
                &tmp_png,
                &png_name,
                "image/png",
                timeouts,
                cancel,
            )
            .map_err(|e| format!("upload guidance frame-0 PNG failed: {e}"))?;
            guidance_image_remote = Some(up_png.name.clone());
            uploaded_files.push(up_png.name);
        } else {
            let png_name = format!("{stem}.png");
            let up_png = LiveComfyAdapter::upload_image(
                endpoint_url,
                approved_endpoint,
                g_abs,
                &png_name,
                "image/png",
                timeouts,
                cancel,
            )
            .map_err(|e| format!("upload PNG guidance failed: {e}"))?;
            guidance_image_remote = Some(up_png.name.clone());
            uploaded_files.push(up_png.name);
        }
        Some(g_ref)
    } else {
        None
    };

    // 2. Upload first referenced character sheet PNG if present on disk
    if let Some(sheet_abs) = first_referenced_sheet_png(workspace_dir, project, shot) {
        validate_no_forbidden_episode("", "", &[sheet_abs.as_path()], &[])
            .map_err(|e| e.to_string())?;
        if let Ok(bytes) = fs::read(&sheet_abs) {
            if validate_downloaded_media(&bytes, ExpectedMediaKind::Png).is_ok() {
                let sha = sha256_bytes(&bytes);
                let name = format!("{}.png", content_addressed_stem(&sheet_abs, &sha));
                let up = LiveComfyAdapter::upload_image(
                    endpoint_url,
                    approved_endpoint,
                    &sheet_abs,
                    &name,
                    "image/png",
                    timeouts,
                    cancel,
                )
                .map_err(|e| format!("upload character sheet image failed: {e}"))?;
                sheet_image_remote = Some(up.name.clone());
                uploaded_files.push(up.name);
            }
        }
    }

    // 3. Assemble prompt, negative prompt, seed, and deduplicated inputs + role_inputs
    let (inputs, role_inputs) = collect_template_inputs_and_roles(
        workspace_dir,
        project,
        &shot.id,
        prompt_file_ref.as_ref(),
        guidance_uploaded.as_ref(),
        template_abs,
    )?;
    let mut negative_prompt = collect_shot_negative_prompts(project, &shot.id);
    for extra in negative_prompt_extra {
        let clean = extra.replace('\u{00B7}', " ");
        if !clean.trim().is_empty() && !negative_prompt.contains(&clean) {
            negative_prompt.push(clean);
        }
    }
    let prompt = compute_effective_prompt(shot, prompt_override);
    if prompt.trim().is_empty() {
        return Err("live GPU workflow refused: prompt must not be empty".to_string());
    }
    let seed = seed_opt.unwrap_or_else(|| deterministic_seed(&shot.id, tier, 1));
    let model_name = std::env::var(ENV_VCUE_COMFYUI_CHECKPOINT)
        .ok()
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| profile.model_id.clone());
    let filename_prefix = format!("vcue_{}_{}", slugify_id(&shot.id), tier.as_str());
    let frames = shot.duration_frames.max(1);

    // 4. Build workflow from optional external template OR standard ComfyUI API graph
    let workflow = if let Some(tpl_path) = template_abs {
        let raw = fs::read_to_string(tpl_path)
            .map_err(|e| format!("read workflow template {}: {e}", tpl_path.display()))?;
        let mut tpl_val: Value = serde_json::from_str(&raw)
            .map_err(|e| format!("parse workflow template JSON {}: {e}", tpl_path.display()))?;
        if !tpl_val.is_object() {
            return Err("workflow template root must be a JSON object".to_string());
        }
        let ctx = TemplateVars {
            prompt: &prompt,
            negative_prompt: &negative_prompt.join(", "),
            seed,
            width: profile.width.max(64),
            height: profile.height.max(64),
            frames,
            fps: profile.fps.max(1),
            steps: profile.steps.max(1),
            model: &model_name,
            guidance_image: guidance_image_remote.as_deref().unwrap_or(""),
            guidance_video: guidance_video_remote.as_deref().unwrap_or(""),
            sheet_image: sheet_image_remote.as_deref().unwrap_or(""),
            filename_prefix: &filename_prefix,
        };
        substitute_template_value(&mut tpl_val, &ctx);
        validate_compiled_comfy_graph(&tpl_val).map_err(|e| e.to_string())?;
        tpl_val
    } else {
        let payload_req = ComfyUiPayloadRequest {
            shot_id: Some(shot.id.clone()),
            prompt: prompt.clone(),
            negative_prompt,
            seed,
            frame_count: frames,
            inputs: inputs.clone(),
        };
        let mut graph = ComfyUiPayloadBuilder::build_payload(profile, &payload_req)
            .map_err(|e| format!("build ComfyUI workflow payload: {e}"))?;
        if let Some(ckpt) = graph.get_mut("1").and_then(|n| n.get_mut("inputs")) {
            ckpt["ckpt_name"] = json!(model_name);
        }
        if let Some(ref img_name) = guidance_image_remote.as_ref().or(sheet_image_remote.as_ref()) {
            if let Some(map) = graph.as_object_mut() {
                map.insert(
                    "5".to_string(),
                    json!({
                        "class_type": "LoadImage",
                        "inputs": {
                            "image": img_name,
                            "upload": "image"
                        }
                    }),
                );
            }
        }
        graph
    };

    let canon_payload = canonical_json(&workflow);
    validate_payload_no_forbidden_episode(&canon_payload).map_err(|e| e.to_string())?;
    let payload_sha256 = sha256_bytes(canon_payload.as_bytes());
    let guidance_used =
        if guidance_uploaded.is_some() && is_load_image_wired_in_workflow(&workflow) {
            guidance_uploaded
        } else {
            None
        };

    Ok(PreparedLiveWorkflow {
        workflow,
        payload_sha256,
        prompt,
        seed,
        inputs,
        role_inputs,
        guidance_used,
        uploaded_files,
    })
}

struct TemplateVars<'a> {
    prompt: &'a str,
    negative_prompt: &'a str,
    seed: u64,
    width: u32,
    height: u32,
    frames: u32,
    fps: u32,
    steps: u32,
    model: &'a str,
    guidance_image: &'a str,
    guidance_video: &'a str,
    sheet_image: &'a str,
    filename_prefix: &'a str,
}

fn substitute_template_value(val: &mut Value, ctx: &TemplateVars<'_>) {
    match val {
        Value::String(s) => match s.as_str() {
            "{{seed}}" => *val = json!(ctx.seed),
            "{{width}}" => *val = json!(ctx.width),
            "{{height}}" => *val = json!(ctx.height),
            "{{frames}}" => *val = json!(ctx.frames),
            "{{fps}}" => *val = json!(ctx.fps),
            "{{steps}}" => *val = json!(ctx.steps),
            _ => {
                let replaced = s
                    .replace("{{prompt}}", ctx.prompt)
                    .replace("{{negative_prompt}}", ctx.negative_prompt)
                    .replace("{{seed}}", &ctx.seed.to_string())
                    .replace("{{width}}", &ctx.width.to_string())
                    .replace("{{height}}", &ctx.height.to_string())
                    .replace("{{frames}}", &ctx.frames.to_string())
                    .replace("{{fps}}", &ctx.fps.to_string())
                    .replace("{{steps}}", &ctx.steps.to_string())
                    .replace("{{model}}", ctx.model)
                    .replace("{{guidance_image}}", ctx.guidance_image)
                    .replace("{{guidance_video}}", ctx.guidance_video)
                    .replace("{{sheet_image}}", ctx.sheet_image)
                    .replace("{{filename_prefix}}", ctx.filename_prefix);
                *s = replaced;
            }
        },
        Value::Array(arr) => {
            for item in arr {
                substitute_template_value(item, ctx);
            }
        }
        Value::Object(map) => {
            for v in map.values_mut() {
                substitute_template_value(v, ctx);
            }
        }
        _ => {}
    }
}

fn content_addressed_stem(path: &Path, sha256: &str) -> String {
    let raw_stem = path
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or("media");
    let clean_stem = slugify_id(raw_stem);
    let short_sha = &sha256[..10.min(sha256.len())];
    format!("{clean_stem}_{short_sha}")
}

fn first_referenced_sheet_png(
    workspace_dir: &Path,
    project: &ProjectV4,
    shot: &Shot,
) -> Option<PathBuf> {
    for sheet_id in &shot.sheet_ids {
        if let Some(sheet) = project.sheet(sheet_id) {
            for (_, fref) in sheet.views.iter_named() {
                let abs = resolve_workspace_path(workspace_dir, &fref.path);
                if abs.is_file() {
                    return Some(abs);
                }
            }
        }
    }
    None
}

fn extract_mp4_frame0_png(
    workspace_dir: &Path,
    mp4_path: &Path,
    cancel: &AtomicBool,
) -> Result<PathBuf, String> {
    let ffmpeg = find_ffmpeg_bin().map_err(|e| format!("locate ffmpeg for frame-0 extract: {e}"))?;
    let pid = std::process::id();
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    let out_path = workspace_dir.join(format!(".vcue_live_guide_f0_{pid}_{nanos}.png"));
    let mut cmd = Command::new(&ffmpeg);
    cmd.args(["-v", "error", "-y", "-i"])
        .arg(mp4_path)
        .args(["-frames:v", "1", "-f", "image2"])
        .arg(&out_path);
    let out = run_command_cancellable(&mut cmd, Some(cancel))
        .map_err(|e| format!("ffmpeg frame-0 extract failed: {e}"))?;
    if !out.status.success() || !out_path.is_file() {
        let _ = fs::remove_file(&out_path);
        return Err(format!(
            "ffmpeg frame-0 extract failed: {}",
            String::from_utf8_lossy(&out.stderr).trim()
        ));
    }
    let bytes = fs::read(&out_path)
        .map_err(|e| format!("read extracted frame 0 {}: {e}", out_path.display()))?;
    if let Err(e) = validate_downloaded_media(&bytes, ExpectedMediaKind::Png) {
        let _ = fs::remove_file(&out_path);
        return Err(format!("invalid extracted frame-0 PNG: {e}"));
    }
    Ok(out_path)
}

pub(crate) fn validate_and_hash_guidance(
    workspace_dir: &Path,
    abs_path: &Path,
) -> Result<(FileRef, bool), String> {
    if !abs_path.is_file() {
        return Err(format!("guidance media file not found: {}", abs_path.display()));
    }
    let bytes = fs::read(abs_path)
        .map_err(|e| format!("read guidance media {}: {e}", abs_path.display()))?;
    if bytes.is_empty() {
        return Err(format!("guidance media file is empty: {}", abs_path.display()));
    }
    let is_png = bytes.len() >= 8 && &bytes[0..8] == b"\x89PNG\r\n\x1a\n";
    let is_mp4 = bytes.len() >= 12 && &bytes[4..8] == b"ftyp";
    if is_png {
        validate_downloaded_media(&bytes, ExpectedMediaKind::Png)
            .map_err(|e| format!("invalid PNG guidance media {}: {e}", abs_path.display()))?;
    } else if is_mp4 {
        validate_downloaded_media(&bytes, ExpectedMediaKind::Mp4)
            .map_err(|e| format!("invalid MP4 guidance media {}: {e}", abs_path.display()))?;
    } else {
        return Err(format!(
            "guidance media '{}' must be a valid MP4 (2D animatic) or PNG (keyframe)",
            abs_path.display()
        ));
    }

    let sha256 = sha256_file(abs_path)
        .map_err(|e| format!("sha256 guidance media {}: {e}", abs_path.display()))?;
    let stored_path = abs_path
        .strip_prefix(workspace_dir)
        .map(|rel| rel.to_string_lossy().replace('\\', "/"))
        .unwrap_or_else(|_| abs_path.to_string_lossy().replace('\\', "/"));

    Ok((
        FileRef {
            path: stored_path,
            sha256,
        },
        is_mp4,
    ))
}

/// Compiles and validates a template or standard workflow without uploading any files (for `--dry-run`).
#[allow(clippy::too_many_arguments)]
pub(crate) fn prepare_non_film_dry_run_workflow(
    workspace_dir: &Path,
    project: &ProjectV4,
    shot: &Shot,
    profile: &ModelProfile,
    tier: QualityTier,
    prompt: &str,
    prompt_file_ref: Option<FileRef>,
    negative_prompt_extra: &[String],
    seed_opt: Option<u64>,
    guidance_abs: Option<&Path>,
    template_abs: Option<&Path>,
) -> Result<PreparedLiveWorkflow, String> {
    if prompt.trim().is_empty() {
        return Err("live GPU workflow refused: prompt must not be empty".to_string());
    }
    let mut guidance_image_remote: Option<String> = None;
    let mut guidance_video_remote: Option<String> = None;
    let guidance_ref = if let Some(g_abs) = guidance_abs {
        let (g_ref, is_mp4) = validate_and_hash_guidance(workspace_dir, g_abs)?;
        let stem = content_addressed_stem(g_abs, &g_ref.sha256);
        if is_mp4 {
            guidance_video_remote = Some(format!("{stem}.mp4"));
            guidance_image_remote = Some(format!("{stem}_f0.png"));
        } else {
            guidance_image_remote = Some(format!("{stem}.png"));
        }
        Some(g_ref)
    } else {
        None
    };
    let sheet_image_remote = first_referenced_sheet_png(workspace_dir, project, shot)
        .and_then(|p| sha256_file(&p).ok().map(|s| format!("{}.png", content_addressed_stem(&p, &s))));

    let mut inputs = collect_shot_recipe_inputs(project, &shot.id);
    if let Some(pf) = prompt_file_ref {
        inputs.push(pf);
    }
    if let Some(ref g) = guidance_ref {
        inputs.push(g.clone());
    }
    let mut negative_prompt = collect_shot_negative_prompts(project, &shot.id);
    for extra in negative_prompt_extra {
        let clean = extra.replace('\u{00B7}', " ");
        if !clean.trim().is_empty() && !negative_prompt.contains(&clean) {
            negative_prompt.push(clean);
        }
    }
    let seed = seed_opt.unwrap_or_else(|| deterministic_seed(&shot.id, tier, 1));
    let model_name = std::env::var(ENV_VCUE_COMFYUI_CHECKPOINT)
        .ok()
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| profile.model_id.clone());
    let filename_prefix = format!("vcue_{}_{}", slugify_id(&shot.id), tier.as_str());
    let frames = shot.duration_frames.max(1);

    let workflow = if let Some(tpl_path) = template_abs {
        let raw = fs::read_to_string(tpl_path)
            .map_err(|e| format!("read workflow template {}: {e}", tpl_path.display()))?;
        let mut tpl_val: Value = serde_json::from_str(&raw)
            .map_err(|e| format!("parse workflow template JSON {}: {e}", tpl_path.display()))?;
        if !tpl_val.is_object() {
            return Err("workflow template root must be a JSON object".to_string());
        }
        let ctx = TemplateVars {
            prompt,
            negative_prompt: &negative_prompt.join(", "),
            seed,
            width: profile.width.max(64),
            height: profile.height.max(64),
            frames,
            fps: profile.fps.max(1),
            steps: profile.steps.max(1),
            model: &model_name,
            guidance_image: guidance_image_remote.as_deref().unwrap_or(""),
            guidance_video: guidance_video_remote.as_deref().unwrap_or(""),
            sheet_image: sheet_image_remote.as_deref().unwrap_or(""),
            filename_prefix: &filename_prefix,
        };
        substitute_template_value(&mut tpl_val, &ctx);
        validate_compiled_comfy_graph(&tpl_val).map_err(|e| e.to_string())?;
        tpl_val
    } else {
        let payload_req = ComfyUiPayloadRequest {
            shot_id: Some(shot.id.clone()),
            prompt: prompt.to_string(),
            negative_prompt,
            seed,
            frame_count: frames,
            inputs: inputs.clone(),
        };
        ComfyUiPayloadBuilder::build_payload(profile, &payload_req)
            .map_err(|e| format!("build ComfyUI workflow payload: {e}"))?
    };

    let canon_payload = canonical_json(&workflow);
    validate_payload_no_forbidden_episode(&canon_payload).map_err(|e| e.to_string())?;
    let payload_sha256 = sha256_bytes(canon_payload.as_bytes());
    let mut role_inputs = Vec::new();
    if let Some(ref g) = guidance_ref {
        role_inputs.push(vcue_model::RoleBoundInput {
            role: "guidance".to_string(),
            path: g.path.clone(),
            sha256: g.sha256.clone(),
        });
    }
    let guidance_used = if guidance_ref.is_some() && is_load_image_wired_in_workflow(&workflow) {
        guidance_ref
    } else {
        None
    };
    Ok(PreparedLiveWorkflow {
        workflow,
        payload_sha256,
        prompt: prompt.to_string(),
        seed,
        inputs,
        role_inputs,
        guidance_used,
        uploaded_files: Vec::new(),
    })
}
