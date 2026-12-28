//! High-level blocking operations for `ProjectV4`:
//! - Shared `SpatialSet` CRUD (with undo snapshots & reference cleanup)
//! - Per-shot `ShotBlocking` updates and progressive guidance mode switching
//! - Real-time spatial geometry evaluation and canonical 4-view sheet routing
//! - 2D animatic keyframe import (non-clobbering `_imp_` copies), MP4 rendering, and V2V clip normalization
//! - Headless Blender 4.x/5.x `.blend` build/render, detached GUI launch, and user-edited `.blend` reimport

use crate::v4_plan_text::sanitize_plan_text;
use serde::{Deserialize, Serialize};
use std::fs;
use std::path::{Path, PathBuf};
use vcue_block::{
    evaluate_spatial_blocking, find_blender_bin, BlenderCharacter, BlenderProp, BlenderSceneSpec,
    BlenderSetElement, SpatialEvalReport,
};
use vcue_model::{
    CharacterPlacement, FileRef, GuidanceMode, PosePreset, ProjectHistoryV4, ProjectV4,
    ShotBlocking, SpatialSet,
};
use vcue_splice::{
    normalize_2d_clip_for_v2v, render_2d_animatic_mp4, Animatic2DRequest, Animatic2DResult,
};

pub use crate::v4_blocking_blender::{
    merge_blender_reimport_result, merge_blender_render_result, open_shot_in_blender_gui,
    prepare_blender_reimport_plan, prepare_blender_render_plan, reimport_blender_passes_for_shot,
    render_blender_passes_for_shot, require_blender_bin, run_blender_reimport_detached,
    run_blender_render_detached, DetachedBlenderReimportPlan, DetachedBlenderRenderPlan,
    DetachedBlenderRenderResult,
};

const MAX_BLENDER_PASS_WIDTH: u32 = 512;

/// Local Blender executable discovery summary for `/api/state`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BlenderDiscoveryInfo {
    pub found: bool,
    pub path: Option<String>,
    pub version: Option<String>,
    pub configured: Option<String>,
}

/// UI metadata for a parametric mannequin pose preset.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PosePresetInfo {
    pub id: String,
    pub description: String,
}

/// Parse canonical `GuidanceMode` string (`none`, `animatic_2d`, `stage_3d`, `blender_3d`).
pub fn parse_guidance_mode(raw: &str) -> Result<GuidanceMode, String> {
    match raw.trim().to_ascii_lowercase().as_str() {
        "none" => Ok(GuidanceMode::None),
        "animatic_2d" | "animatic2d" | "2d" => Ok(GuidanceMode::Animatic2D),
        "stage_3d" | "stage3d" | "3d" => Ok(GuidanceMode::Stage3D),
        "blender_3d" | "blender3d" | "blender" => Ok(GuidanceMode::Blender3D),
        other => Err(format!(
            "invalid guidance mode '{other}' (expected none, animatic_2d, stage_3d, or blender_3d)"
        )),
    }
}

/// Return all canonical mannequin pose presets with descriptions for UI dropdowns.
pub fn pose_presets_catalog() -> Vec<PosePresetInfo> {
    PosePreset::all_presets()
        .iter()
        .map(|p| PosePresetInfo {
            id: p.as_str().to_string(),
            description: p.description().to_string(),
        })
        .collect()
}

/// Discover local Blender 4.x/5.x executable with deterministic priority.
pub fn discover_blender(
    configured: Option<&str>,
    workspace_dir: Option<&Path>,
) -> BlenderDiscoveryInfo {
    let cfg_clean = configured
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToOwned::to_owned);
    let found_info = find_blender_bin(cfg_clean.as_deref().map(Path::new), workspace_dir);
    match found_info {
        Some(info) => BlenderDiscoveryInfo {
            found: true,
            path: Some(info.path.to_string_lossy().into_owned()),
            version: Some(info.version),
            configured: cfg_clean,
        },
        None => BlenderDiscoveryInfo {
            found: false,
            path: None,
            version: None,
            configured: cfg_clean,
        },
    }
}

pub(crate) fn resolve_shot_id(project: &ProjectV4, shot_idx: usize) -> Result<String, String> {
    if let Some(id) = project.chapter.shot_ids.get(shot_idx) {
        return Ok(id.clone());
    }
    project
        .shots
        .get(shot_idx)
        .map(|s| s.id.clone())
        .ok_or_else(|| {
            format!(
                "shot_idx {shot_idx} out of bounds (len={})",
                project.shots.len()
            )
        })
}

/// Build a sensible default `ShotBlocking` populated from `shot.sheet_ids` and first available set.
pub fn default_shot_blocking_for_shot(project: &ProjectV4, shot_id: &str) -> ShotBlocking {
    let set_id = project.sets.first().map(|s| s.id.clone());
    let ground_y = project.sets.first().map(|s| s.ground_y).unwrap_or(0.0);
    let mut characters = Vec::new();
    if let Some(shot) = project.shot(shot_id) {
        let count = shot.sheet_ids.len();
        for (idx, sheet_id) in shot.sheet_ids.iter().enumerate() {
            let label = project
                .sheet(sheet_id)
                .map(|s| s.character_id.clone())
                .unwrap_or_else(|| sheet_id.clone());
            let x = if count <= 1 {
                0.0
            } else {
                let span = (count - 1) as f32 * 0.9;
                -0.5 * span + (idx as f32) * 0.9
            };
            characters.push(CharacterPlacement {
                character_id: sheet_id.clone(),
                label,
                start_pos: [x, ground_y, 0.0],
                end_pos: [x, ground_y, 0.0],
                ..CharacterPlacement::default()
            });
        }
    }
    ShotBlocking {
        mode: GuidanceMode::None,
        set_id,
        characters,
        ..ShotBlocking::default()
    }
}

pub(crate) fn blocking_render_dims(project: &ProjectV4) -> (u32, u32) {
    let pw = project.chapter.width.max(64);
    let ph = project.chapter.height.max(64);
    let scale = (MAX_BLENDER_PASS_WIDTH as f32 / pw as f32).min(1.0);
    let w = (((pw as f32 * scale).round() as u32).max(64)) & !1;
    let h = (((ph as f32 * scale).round() as u32).max(64)) & !1;
    (w, h)
}

fn build_scene_spec_for_shot_ref(
    project: &ProjectV4,
    shot: &vcue_model::Shot,
    width: u32,
    height: u32,
) -> BlenderSceneSpec {
    let fallback = ShotBlocking::default();
    let blk = shot.blocking.as_ref().unwrap_or(&fallback);
    let set_opt = blk.set_id.as_deref().and_then(|id| project.set(id));
    let ground_y = set_opt.map(|s| s.ground_y).unwrap_or(0.0);

    let elements: Vec<BlenderSetElement> = set_opt
        .map(|set| {
            set.elements
                .iter()
                .map(|el| BlenderSetElement {
                    id: el.id.clone(),
                    name: el.name.clone(),
                    kind: el.kind.as_str().to_string(),
                    position: el.position,
                    size: el.size,
                    yaw_deg: el.yaw_deg,
                    is_hidden_volume: el.is_hidden_volume,
                })
                .collect()
        })
        .unwrap_or_default();

    let characters: Vec<BlenderCharacter> = blk
        .characters
        .iter()
        .map(|ch| BlenderCharacter {
            id: ch.character_id.clone(),
            label: ch.label.clone(),
            pos: ch.start_pos,
            yaw_deg: ch.start_yaw_deg,
            pose: ch.start_pose.as_str().to_string(),
            height_m: ch.height_m,
            end_pos: Some(ch.end_pos),
            end_yaw_deg: Some(ch.end_yaw_deg),
            end_pose: Some(ch.end_pose.as_str().to_string()),
            pose_name: ch.pose_name.clone(),
            phase: ch.phase,
            pose_bones_deg: ch.pose_bones_deg.clone(),
            ground_contacts: ch.ground_contacts.clone(),
            head_drop_m: ch.head_drop_m,
            look_at_m: ch.look_at_m,
            mannequin: ch.mannequin.clone(),
            color_rgb: ch.color_rgb,
            end_pose_name: ch.end_pose_name.clone(),
            end_pose_bones_deg: ch.end_pose_bones_deg.clone(),
        })
        .collect();

    let props: Vec<BlenderProp> = blk
        .props
        .iter()
        .map(|pr| BlenderProp {
            id: pr.id.clone(),
            label: pr.label.clone(),
            pos_m: pr.pos_m,
            size_m: pr.size_m,
            yaw_deg: pr.yaw_deg,
            color_rgb: pr.color_rgb,
            attach: pr.attach.clone(),
            support: pr.support.clone(),
        })
        .collect();

    BlenderSceneSpec {
        shot_id: shot.id.clone(),
        ground_y,
        elements,
        characters,
        props,
        camera_pos: blk.camera.start_pos,
        camera_look_at: blk.camera.start_look_at,
        end_camera_pos: Some(blk.camera.end_pos),
        end_camera_look_at: Some(blk.camera.end_look_at),
        focal_mm: blk.camera.focal_mm,
        sun_azimuth_deg: blk.lighting.sun_azimuth_deg,
        sun_elevation_deg: blk.lighting.sun_elevation_deg,
        rainbow_enabled: blk.lighting.rainbow_arc,
        rainbow_mode: blk.lighting.rainbow_mode.clone(),
        width: width.max(64),
        height: height.max(64),
    }
}

/// Convert `ShotBlocking` + referenced `SpatialSet` at `shot_idx` into a `BlenderSceneSpec`.
pub fn build_blender_scene_spec(
    project: &ProjectV4,
    shot_idx: usize,
    width: u32,
    height: u32,
) -> Result<BlenderSceneSpec, String> {
    let shot_id = resolve_shot_id(project, shot_idx)?;
    let shot = project
        .shot(&shot_id)
        .ok_or_else(|| format!("unknown shot_id '{shot_id}'"))?;
    Ok(build_scene_spec_for_shot_ref(project, shot, width, height))
}

fn evaluate_shot_ref_with_prev(
    project: &ProjectV4,
    shot: &vcue_model::Shot,
    prev_shot: Option<&vcue_model::Shot>,
) -> SpatialEvalReport {
    let spec = build_scene_spec_for_shot_ref(
        project,
        shot,
        project.chapter.width,
        project.chapter.height,
    );
    let rainbow_arc = shot
        .blocking
        .as_ref()
        .map(|b| b.lighting.rainbow_arc)
        .unwrap_or(false);
    let prev_cam = match (prev_shot.and_then(|s| s.blocking.as_ref()), shot.blocking.as_ref()) {
        (Some(prev_b), Some(curr_b)) => {
            let same_set = match (&prev_b.set_id, &curr_b.set_id) {
                (Some(a), Some(b)) => a == b,
                (None, None) => {
                    prev_b.mode != GuidanceMode::None && curr_b.mode != GuidanceMode::None
                }
                _ => false,
            };
            same_set.then_some(prev_b.camera.end_pos)
        }
        _ => None,
    };
    evaluate_spatial_blocking(&spec, prev_cam, rainbow_arc)
}

/// Evaluate spatial blocking constraints and 4-view character routing for `shot_idx`.
pub fn evaluate_shot_blocking(project: &ProjectV4, shot_idx: usize) -> SpatialEvalReport {
    let Some(shot) = project.shots.get(shot_idx) else {
        return SpatialEvalReport {
            all_passed: true,
            checks: Vec::new(),
            routed_views: Vec::new(),
            prompt_spatial_hint: String::new(),
        };
    };
    let prev = shot_idx.checked_sub(1).and_then(|i| project.shots.get(i));
    evaluate_shot_ref_with_prev(project, shot, prev)
}

/// Evaluate spatial blocking for every shot in `project.shots` (strictly 1-to-1 aligned).
pub fn evaluate_all_shots_blocking(project: &ProjectV4) -> Vec<SpatialEvalReport> {
    (0..project.shots.len())
        .map(|idx| evaluate_shot_blocking(project, idx))
        .collect()
}

fn sanitize_spatial_set(mut set: SpatialSet) -> Result<SpatialSet, String> {
    set.id = sanitize_plan_text(set.id.trim());
    if set.id.is_empty() {
        return Err("set.id must not be empty".to_string());
    }
    set.name = sanitize_plan_text(set.name.trim());
    if set.name.is_empty() {
        set.name = set.id.clone();
    }
    set.description = sanitize_plan_text(set.description.trim());
    for (idx, el) in set.elements.iter_mut().enumerate() {
        el.id = sanitize_plan_text(el.id.trim());
        if el.id.is_empty() {
            el.id = format!("el_{:02}", idx + 1);
        }
        el.name = sanitize_plan_text(el.name.trim());
        if el.name.is_empty() {
            el.name = el.id.clone();
        }
        el.notes = sanitize_plan_text(el.notes.trim());
    }
    Ok(set)
}

/// Add or replace a shared `SpatialSet` in `project.sets` with undo snapshot.
pub fn upsert_spatial_set(
    project: &mut ProjectV4,
    history: &mut ProjectHistoryV4,
    set: SpatialSet,
) -> Result<String, String> {
    let clean = sanitize_spatial_set(set)?;
    let set_id = clean.id.clone();
    let prev = project.clone();
    if let Some(existing) = project.set_mut(&set_id) {
        *existing = clean;
    } else {
        project.sets.push(clean);
    }
    if let Err(e) = project.validate() {
        *project = prev;
        return Err(format!("set upsert failed project validation: {e}"));
    }
    history.push_undo(format!("Upsert set: {set_id}"), prev);
    Ok(set_id)
}

/// Delete a shared `SpatialSet` from `project.sets`, clearing any shot `blocking.set_id`
/// references to it and pushing an undo snapshot. Returns count of cleared shot references.
pub fn delete_spatial_set(
    project: &mut ProjectV4,
    history: &mut ProjectHistoryV4,
    set_id: &str,
) -> Result<usize, String> {
    let target = set_id.trim();
    if target.is_empty() {
        return Err("set_id must not be empty".to_string());
    }
    let Some(pos) = project.sets.iter().position(|s| s.id == target) else {
        return Err(format!("unknown set_id '{target}'"));
    };
    let prev = project.clone();
    project.sets.remove(pos);
    let mut cleared = 0usize;
    for shot in &mut project.shots {
        if let Some(blk) = shot.blocking.as_mut() {
            if blk.set_id.as_deref() == Some(target) {
                blk.set_id = None;
                cleared += 1;
            }
        }
    }
    history.push_undo(format!("Delete set: {target}"), prev);
    Ok(cleared)
}

/// Switch a shot's progressive `GuidanceMode`, auto-initializing `ShotBlocking` if absent.
pub fn set_shot_guidance_mode(
    project: &mut ProjectV4,
    history: &mut ProjectHistoryV4,
    shot_idx: usize,
    mode: GuidanceMode,
) -> Result<String, String> {
    let shot_id = resolve_shot_id(project, shot_idx)?;
    let prev = project.clone();
    let starter = default_shot_blocking_for_shot(project, &shot_id);
    let shot = project
        .shot_mut(&shot_id)
        .ok_or_else(|| format!("unknown shot_id '{shot_id}'"))?;
    let blk = shot.blocking.get_or_insert(starter);
    blk.mode = mode;
    history.push_undo(
        format!("Set blocking mode ({shot_id} -> {})", mode.as_str()),
        prev,
    );
    Ok(shot_id)
}

/// Replace a shot's `ShotBlocking` struct, validating set references and pushing undo.
pub fn update_shot_blocking(
    project: &mut ProjectV4,
    history: &mut ProjectHistoryV4,
    shot_idx: usize,
    mut blocking: ShotBlocking,
) -> Result<String, String> {
    let shot_id = resolve_shot_id(project, shot_idx)?;
    if let Some(ref sid) = blocking.set_id {
        let trimmed = sid.trim();
        if trimmed.is_empty() {
            blocking.set_id = None;
        } else if project.set(trimmed).is_none() {
            return Err(format!("blocking.set_id references unknown set '{trimmed}'"));
        }
    }
    blocking.notes = sanitize_plan_text(blocking.notes.trim());
    blocking.lighting.mood = sanitize_plan_text(blocking.lighting.mood.trim());
    for ch in &mut blocking.characters {
        ch.label = sanitize_plan_text(ch.label.trim());
        ch.custom_pose_note = sanitize_plan_text(ch.custom_pose_note.trim());
    }

    let prev = project.clone();
    let shot = project
        .shot_mut(&shot_id)
        .ok_or_else(|| format!("unknown shot_id '{shot_id}'"))?;
    shot.blocking = Some(blocking);
    if let Err(e) = project.validate() {
        *project = prev;
        return Err(format!("shot blocking update failed validation: {e}"));
    }
    history.push_undo(format!("Update blocking: {shot_id}"), prev);
    Ok(shot_id)
}

fn sanitize_filename_stem(raw: &str, fallback: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    for ch in raw.chars() {
        if ch.is_ascii_alphanumeric() || ch == '_' || ch == '-' {
            out.push(ch);
        } else if !out.ends_with('_') {
            out.push('_');
        }
    }
    let trimmed = out.trim_matches('_');
    if trimmed.is_empty() {
        fallback.to_string()
    } else {
        trimmed.to_string()
    }
}

fn copy_unique_blocking_keyframe(
    workspace_dir: &Path,
    history: &mut ProjectHistoryV4,
    src_path: &Path,
) -> Result<(PathBuf, String), String> {
    if !src_path.is_file() {
        return Err(format!("keyframe source file not found: {}", src_path.display()));
    }
    let dest_dir = workspace_dir.join("blocking").join("keyframes");
    fs::create_dir_all(&dest_dir)
        .map_err(|e| format!("failed to create {}: {e}", dest_dir.display()))?;
    let stem = sanitize_filename_stem(
        src_path
            .file_stem()
            .and_then(|s| s.to_str())
            .unwrap_or("keyframe"),
        "keyframe",
    );
    let ext = src_path
        .extension()
        .and_then(|e| e.to_str())
        .map(|s| s.to_ascii_lowercase())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| "png".to_string());

    let (dest_abs, rel) = loop {
        let seq = history.allocate_asset_seq();
        let name = format!("{stem}_imp_{seq:04}.{ext}");
        let abs = dest_dir.join(&name);
        if !abs.exists() {
            break (abs, format!("blocking/keyframes/{name}"));
        }
    };
    fs::copy(src_path, &dest_abs)
        .map_err(|e| format!("failed to copy keyframe to {}: {e}", dest_abs.display()))?;
    Ok((dest_abs, rel))
}

/// Copy a 2D keyframe image safely into `blocking/keyframes/` via unique `_imp_` path and
/// append it to `shot.blocking.animatic_2d.keyframes` with undo snapshot.
pub fn add_2d_keyframe(
    workspace_dir: &Path,
    project: &mut ProjectV4,
    history: &mut ProjectHistoryV4,
    shot_idx: usize,
    src_path: &Path,
) -> Result<FileRef, String> {
    let shot_id = resolve_shot_id(project, shot_idx)?;
    let (dest_abs, rel) = copy_unique_blocking_keyframe(workspace_dir, history, src_path)?;
    let fref = FileRef::from_file(&dest_abs, rel)
        .map_err(|e| format!("failed hashing imported keyframe: {e}"))?;

    let prev = project.clone();
    let mut starter = default_shot_blocking_for_shot(project, &shot_id);
    starter.mode = GuidanceMode::Animatic2D;
    let shot = project
        .shot_mut(&shot_id)
        .ok_or_else(|| format!("unknown shot_id '{shot_id}'"))?;
    let blk = shot.blocking.get_or_insert(starter);
    blk.animatic_2d.keyframes.push(fref.clone());
    history.push_undo(format!("Add 2D keyframe ({shot_id})"), prev);
    Ok(fref)
}

/// Remove a 2D keyframe by `index` from `shot.blocking.animatic_2d.keyframes` with undo.
pub fn remove_2d_keyframe(
    project: &mut ProjectV4,
    history: &mut ProjectHistoryV4,
    shot_idx: usize,
    index: usize,
) -> Result<FileRef, String> {
    let shot_id = resolve_shot_id(project, shot_idx)?;
    let prev = project.clone();
    let shot = project
        .shot_mut(&shot_id)
        .ok_or_else(|| format!("unknown shot_id '{shot_id}'"))?;
    let blk = shot
        .blocking
        .as_mut()
        .ok_or_else(|| format!("shot '{shot_id}' has no blocking spec"))?;
    if index >= blk.animatic_2d.keyframes.len() {
        return Err(format!(
            "keyframe index {index} out of bounds (len={})",
            blk.animatic_2d.keyframes.len()
        ));
    }
    let removed = blk.animatic_2d.keyframes.remove(index);
    history.push_undo(format!("Remove 2D keyframe ({shot_id} #{index})"), prev);
    Ok(removed)
}

fn allocate_unique_rel_path(
    workspace_dir: &Path,
    history: &mut ProjectHistoryV4,
    subdir: &str,
    prefix: &str,
    ext: &str,
) -> Result<(PathBuf, String), String> {
    let dir = workspace_dir.join(subdir);
    fs::create_dir_all(&dir).map_err(|e| format!("failed to create {}: {e}", dir.display()))?;
    loop {
        let seq = history.allocate_asset_seq();
        let name = format!("{prefix}_{seq:04}.{ext}");
        let abs = dir.join(&name);
        if !abs.exists() {
            return Ok((abs, format!("{subdir}/{name}")));
        }
    }
}

/// Lock-free execution plan for normalizing an external 2D V2V clip via ffmpeg.
#[derive(Debug, Clone)]
pub struct DetachedClip2DPlan {
    pub shot_id: String,
    pub src_path: PathBuf,
    pub out_abs: PathBuf,
    pub rel: String,
    pub width: u32,
    pub height: u32,
    pub fps: u32,
    pub duration_frames: u32,
    pub min_asset_seq: u64,
}

/// Lock-free execution plan for rendering a 2D animatic MP4 via ffmpeg.
#[derive(Debug, Clone)]
pub struct DetachedAnimatic2DPlan {
    pub shot_id: String,
    pub req: Animatic2DRequest,
    pub rel: String,
    pub min_asset_seq: u64,
}

pub fn prepare_2d_clip_plan(
    workspace_dir: &Path,
    project: &ProjectV4,
    history: &mut ProjectHistoryV4,
    shot_idx: usize,
    src_path: &Path,
) -> Result<DetachedClip2DPlan, String> {
    let shot_id = resolve_shot_id(project, shot_idx)?;
    let duration_frames = project
        .shot(&shot_id)
        .ok_or_else(|| format!("unknown shot_id '{shot_id}'"))?
        .duration_frames
        .max(1);
    let (out_abs, rel) = allocate_unique_rel_path(
        workspace_dir,
        history,
        "blocking/animatic",
        &format!("{shot_id}_clip"),
        "mp4",
    )?;
    Ok(DetachedClip2DPlan {
        shot_id,
        src_path: src_path.to_path_buf(),
        out_abs,
        rel,
        width: project.chapter.width,
        height: project.chapter.height,
        fps: project.chapter.fps.max(1),
        duration_frames,
        min_asset_seq: history.next_asset_seq,
    })
}

pub fn run_2d_clip_detached(
    plan: &DetachedClip2DPlan,
) -> Result<(Animatic2DResult, FileRef), String> {
    let res = normalize_2d_clip_for_v2v(
        &plan.src_path,
        &plan.out_abs,
        plan.width,
        plan.height,
        plan.fps,
        plan.duration_frames,
    )?;
    let fref = FileRef::from_file(&plan.out_abs, plan.rel.clone())
        .map_err(|e| format!("failed hashing normalized 2D clip: {e}"))?;
    Ok((res, fref))
}

pub fn merge_2d_clip_result(
    project: &mut ProjectV4,
    history: &mut ProjectHistoryV4,
    shot_id: &str,
    fref: FileRef,
) -> Result<(), String> {
    let prev = project.clone();
    let mut starter = default_shot_blocking_for_shot(project, shot_id);
    starter.mode = GuidanceMode::Animatic2D;
    let shot = project
        .shot_mut(shot_id)
        .ok_or_else(|| format!("unknown shot_id '{shot_id}'"))?;
    let blk = shot.blocking.get_or_insert(starter);
    blk.animatic_2d.external_clip = Some(fref);
    history.push_undo(format!("Import 2D clip ({shot_id})"), prev);
    Ok(())
}

/// Normalize an external 2D anime MP4 clip for V2V guidance into a unique `blocking/animatic/`
/// MP4 matching the project's dimensions, FPS, and shot frame count.
pub fn import_2d_clip(
    workspace_dir: &Path,
    project: &mut ProjectV4,
    history: &mut ProjectHistoryV4,
    shot_idx: usize,
    src_path: &Path,
) -> Result<Animatic2DResult, String> {
    let plan = prepare_2d_clip_plan(workspace_dir, project, history, shot_idx, src_path)?;
    let (res, fref) = run_2d_clip_detached(&plan)?;
    merge_2d_clip_result(project, history, &plan.shot_id, fref)?;
    Ok(res)
}

pub fn prepare_2d_animatic_plan(
    workspace_dir: &Path,
    project: &ProjectV4,
    history: &mut ProjectHistoryV4,
    shot_idx: usize,
    motion_pan_zoom: Option<bool>,
) -> Result<DetachedAnimatic2DPlan, String> {
    let shot_id = resolve_shot_id(project, shot_idx)?;
    let shot = project
        .shot(&shot_id)
        .ok_or_else(|| format!("unknown shot_id '{shot_id}'"))?;
    let blk = shot
        .blocking
        .as_ref()
        .ok_or_else(|| format!("shot '{shot_id}' has no blocking spec or 2D keyframes"))?;
    if blk.animatic_2d.keyframes.is_empty() {
        return Err(format!("shot '{shot_id}' has no 2D keyframes to render"));
    }
    let eff_motion = motion_pan_zoom.unwrap_or(blk.animatic_2d.motion_pan_zoom);
    let keyframes: Vec<PathBuf> = blk
        .animatic_2d
        .keyframes
        .iter()
        .map(|k| resolve_path(workspace_dir, &k.path))
        .collect();
    let (out_abs, rel) = allocate_unique_rel_path(
        workspace_dir,
        history,
        "blocking/animatic",
        &format!("{shot_id}_animatic"),
        "mp4",
    )?;
    Ok(DetachedAnimatic2DPlan {
        shot_id,
        req: Animatic2DRequest {
            keyframes,
            out_mp4: out_abs,
            width: project.chapter.width,
            height: project.chapter.height,
            fps: project.chapter.fps.max(1),
            total_frames: shot.duration_frames.max(1),
            motion_pan_zoom: eff_motion,
        },
        rel,
        min_asset_seq: history.next_asset_seq,
    })
}

pub fn run_2d_animatic_detached(
    plan: &DetachedAnimatic2DPlan,
) -> Result<(Animatic2DResult, FileRef), String> {
    let res = render_2d_animatic_mp4(&plan.req)?;
    let fref = FileRef::from_file(&plan.req.out_mp4, plan.rel.clone())
        .map_err(|e| format!("failed hashing rendered 2D animatic: {e}"))?;
    Ok((res, fref))
}

pub fn merge_2d_animatic_result(
    project: &mut ProjectV4,
    history: &mut ProjectHistoryV4,
    shot_id: &str,
    motion_pan_zoom: bool,
    fref: FileRef,
) -> Result<(), String> {
    let prev = project.clone();
    let shot_mut = project
        .shot_mut(shot_id)
        .ok_or_else(|| format!("unknown shot_id '{shot_id}'"))?;
    if let Some(b) = shot_mut.blocking.as_mut() {
        b.animatic_2d.motion_pan_zoom = motion_pan_zoom;
        b.animatic_2d.rendered_animatic = Some(fref);
    }
    history.push_undo(format!("Render 2D animatic ({shot_id})"), prev);
    Ok(())
}

/// Render a 2D animatic MP4 from `shot.blocking.animatic_2d.keyframes` into a unique
/// `blocking/animatic/` path and record it with undo.
pub fn render_2d_animatic(
    workspace_dir: &Path,
    project: &mut ProjectV4,
    history: &mut ProjectHistoryV4,
    shot_idx: usize,
    motion_pan_zoom: Option<bool>,
) -> Result<Animatic2DResult, String> {
    let plan = prepare_2d_animatic_plan(workspace_dir, project, history, shot_idx, motion_pan_zoom)?;
    let (res, fref) = run_2d_animatic_detached(&plan)?;
    merge_2d_animatic_result(project, history, &plan.shot_id, plan.req.motion_pan_zoom, fref)?;
    Ok(res)
}

pub(crate) fn resolve_path(workspace_dir: &Path, rel_or_abs: &str) -> PathBuf {
    let p = Path::new(rel_or_abs);
    if p.is_absolute() {
        p.to_path_buf()
    } else {
        workspace_dir.join(p)
    }
}
