//! Headless Blender 4.x/5.x `.blend` scene build/render, detached GUI launch, and
//! user-edited `.blend` pass reimport operations for `ProjectV4`.

use crate::v4_blocking_ops::{
    blocking_render_dims, build_blender_scene_spec, default_shot_blocking_for_shot,
    evaluate_shot_blocking, resolve_path, resolve_shot_id,
};
use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};
use vcue_block::{
    build_and_render_blender_passes, find_blender_bin, launch_blender_gui,
    render_passes_from_existing_blend, BlenderPassArtifacts, SpatialEvalReport,
};
use vcue_model::{FileRef, GuidanceMode, ProjectHistoryV4, ProjectV4};

fn routed_views_map(report: &SpatialEvalReport) -> BTreeMap<String, String> {
    report
        .routed_views
        .iter()
        .map(|rv| (rv.character_id.clone(), rv.primary_angle.clone()))
        .collect()
}

fn require_blender_bin(
    configured_blender: Option<&str>,
    workspace_dir: &Path,
) -> Result<PathBuf, String> {
    let cfg = configured_blender
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(Path::new);
    find_blender_bin(cfg, Some(workspace_dir))
        .map(|info| info.path)
        .ok_or_else(|| {
            "Blender binary not found; configure blender_bin in settings or install Blender 4.x/5.x"
                .to_string()
        })
}

/// Build a parametric `.blend` scene and render `viewport.png`, `depth.png`, and `pose.png`
/// headlessly into unique `blocking/passes/` paths, updating `shot.blocking.passes` with undo.
pub fn render_blender_passes_for_shot(
    workspace_dir: &Path,
    project: &mut ProjectV4,
    history: &mut ProjectHistoryV4,
    shot_idx: usize,
    configured_blender: Option<&str>,
) -> Result<BlenderPassArtifacts, String> {
    let blender = require_blender_bin(configured_blender, workspace_dir)?;
    let shot_id = resolve_shot_id(project, shot_idx)?;
    let (w, h) = blocking_render_dims(project);
    let spec = build_blender_scene_spec(project, shot_idx, w, h)?;

    let passes_dir = workspace_dir.join("blocking").join("passes");
    fs::create_dir_all(&passes_dir)
        .map_err(|e| format!("failed to create {}: {e}", passes_dir.display()))?;
    let seq = history.allocate_asset_seq();
    let blend_rel = format!("blocking/passes/{shot_id}_scene_{seq:04}.blend");
    let vp_rel = format!("blocking/passes/{shot_id}_viewport_{seq:04}.png");
    let dp_rel = format!("blocking/passes/{shot_id}_depth_{seq:04}.png");
    let po_rel = format!("blocking/passes/{shot_id}_pose_{seq:04}.png");

    let blend_abs = workspace_dir.join(&blend_rel);
    let vp_abs = workspace_dir.join(&vp_rel);
    let dp_abs = workspace_dir.join(&dp_rel);
    let po_abs = workspace_dir.join(&po_rel);

    let artifacts =
        build_and_render_blender_passes(&blender, &spec, &blend_abs, &vp_abs, &dp_abs, &po_abs)?;
    let blend_ref = FileRef::from_file(&blend_abs, blend_rel)
        .map_err(|e| format!("failed hashing blend file: {e}"))?;
    let vp_ref = FileRef::from_file(&vp_abs, vp_rel)
        .map_err(|e| format!("failed hashing viewport pass: {e}"))?;
    let dp_ref = FileRef::from_file(&dp_abs, dp_rel)
        .map_err(|e| format!("failed hashing depth pass: {e}"))?;
    let po_ref = FileRef::from_file(&po_abs, po_rel)
        .map_err(|e| format!("failed hashing pose pass: {e}"))?;
    let eval_report = evaluate_shot_blocking(project, shot_idx);

    let prev = project.clone();
    let mut starter = default_shot_blocking_for_shot(project, &shot_id);
    starter.mode = GuidanceMode::Blender3D;
    let shot = project
        .shot_mut(&shot_id)
        .ok_or_else(|| format!("unknown shot_id '{shot_id}'"))?;
    let blk = shot.blocking.get_or_insert(starter);
    blk.mode = GuidanceMode::Blender3D;
    blk.passes.blend_file = Some(blend_ref);
    blk.passes.viewport_png = Some(vp_ref);
    blk.passes.depth_png = Some(dp_ref);
    blk.passes.pose_png = Some(po_ref);
    blk.passes.routed_sheet_views = routed_views_map(&eval_report);
    history.push_undo(format!("Render Blender passes ({shot_id})"), prev);
    Ok(artifacts)
}

/// Launch detached Blender GUI on the shot's `.blend` file (building `.blend` first if missing).
/// Returns `(pid, blend_rel_path)`.
pub fn open_shot_in_blender_gui(
    workspace_dir: &Path,
    project: &mut ProjectV4,
    history: &mut ProjectHistoryV4,
    shot_idx: usize,
    configured_blender: Option<&str>,
) -> Result<(u32, String), String> {
    let blender = require_blender_bin(configured_blender, workspace_dir)?;
    let shot_id = resolve_shot_id(project, shot_idx)?;
    let existing_blend = project
        .shot(&shot_id)
        .and_then(|s| s.blocking.as_ref())
        .and_then(|b| b.passes.blend_file.as_ref())
        .map(|f| f.path.clone())
        .filter(|rel| resolve_path(workspace_dir, rel).is_file());

    let blend_rel = if let Some(rel) = existing_blend {
        rel
    } else {
        let _ = render_blender_passes_for_shot(
            workspace_dir,
            project,
            history,
            shot_idx,
            configured_blender,
        )?;
        project
            .shot(&shot_id)
            .and_then(|s| s.blocking.as_ref())
            .and_then(|b| b.passes.blend_file.as_ref())
            .map(|f| f.path.clone())
            .ok_or_else(|| "failed to locate newly built .blend file".to_string())?
    };

    let blend_abs = resolve_path(workspace_dir, &blend_rel);
    let pid = launch_blender_gui(&blender, &blend_abs)?;
    Ok((pid, blend_rel))
}

/// Re-render `viewport.png`, `depth.png`, and `pose.png` headlessly from an existing (possibly
/// user-edited) `.blend` file into unique `blocking/passes/` paths with undo.
pub fn reimport_blender_passes_for_shot(
    workspace_dir: &Path,
    project: &mut ProjectV4,
    history: &mut ProjectHistoryV4,
    shot_idx: usize,
    configured_blender: Option<&str>,
) -> Result<BlenderPassArtifacts, String> {
    let blender = require_blender_bin(configured_blender, workspace_dir)?;
    let shot_id = resolve_shot_id(project, shot_idx)?;
    let blend_rel = project
        .shot(&shot_id)
        .and_then(|s| s.blocking.as_ref())
        .and_then(|b| b.passes.blend_file.as_ref())
        .map(|f| f.path.clone())
        .ok_or_else(|| format!("shot '{shot_id}' has no existing .blend file to reimport"))?;
    let blend_abs = resolve_path(workspace_dir, &blend_rel);
    if !blend_abs.is_file() {
        return Err(format!(
            "existing .blend file not found on disk: {}",
            blend_abs.display()
        ));
    }

    let (w, h) = blocking_render_dims(project);
    let passes_dir = workspace_dir.join("blocking").join("passes");
    fs::create_dir_all(&passes_dir)
        .map_err(|e| format!("failed to create {}: {e}", passes_dir.display()))?;
    let seq = history.allocate_asset_seq();
    let vp_rel = format!("blocking/passes/{shot_id}_reimp_viewport_{seq:04}.png");
    let dp_rel = format!("blocking/passes/{shot_id}_reimp_depth_{seq:04}.png");
    let po_rel = format!("blocking/passes/{shot_id}_reimp_pose_{seq:04}.png");
    let vp_abs = workspace_dir.join(&vp_rel);
    let dp_abs = workspace_dir.join(&dp_rel);
    let po_abs = workspace_dir.join(&po_rel);

    let artifacts = render_passes_from_existing_blend(
        &blender, &blend_abs, &vp_abs, &dp_abs, &po_abs, w, h,
    )?;
    let blend_ref = FileRef::from_file(&blend_abs, blend_rel)
        .map_err(|e| format!("failed hashing blend file: {e}"))?;
    let vp_ref = FileRef::from_file(&vp_abs, vp_rel)
        .map_err(|e| format!("failed hashing viewport pass: {e}"))?;
    let dp_ref = FileRef::from_file(&dp_abs, dp_rel)
        .map_err(|e| format!("failed hashing depth pass: {e}"))?;
    let po_ref = FileRef::from_file(&po_abs, po_rel)
        .map_err(|e| format!("failed hashing pose pass: {e}"))?;
    let eval_report = evaluate_shot_blocking(project, shot_idx);

    let prev = project.clone();
    let shot = project
        .shot_mut(&shot_id)
        .ok_or_else(|| format!("unknown shot_id '{shot_id}'"))?;
    if let Some(blk) = shot.blocking.as_mut() {
        blk.passes.blend_file = Some(blend_ref);
        blk.passes.viewport_png = Some(vp_ref);
        blk.passes.depth_png = Some(dp_ref);
        blk.passes.pose_png = Some(po_ref);
        blk.passes.routed_sheet_views = routed_views_map(&eval_report);
    }
    history.push_undo(format!("Reimport Blender passes ({shot_id})"), prev);
    Ok(artifacts)
}
