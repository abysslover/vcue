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
    build_and_render_blender_passes_with_end, find_blender_bin, launch_blender_gui,
    render_passes_from_existing_blend_with_end, BlenderPassArtifacts, BlenderSceneSpec,
    SpatialEvalReport,
};
use vcue_model::{FileRef, GuidanceMode, ProjectHistoryV4, ProjectV4};

/// Lock-free execution plan for headless Blender `.blend` build + pass rendering.
#[derive(Debug, Clone)]
pub struct DetachedBlenderRenderPlan {
    pub shot_id: String,
    pub spec: BlenderSceneSpec,
    pub blend_rel: String,
    pub vp_rel: String,
    pub dp_rel: String,
    pub po_rel: String,
    pub end_vp_rel: String,
    pub end_dp_rel: String,
    pub end_po_rel: String,
    pub min_asset_seq: u64,
}

/// Lock-free execution plan for re-rendering passes from an existing `.blend` file.
#[derive(Debug, Clone)]
pub struct DetachedBlenderReimportPlan {
    pub shot_id: String,
    pub blend_rel: String,
    pub vp_rel: String,
    pub dp_rel: String,
    pub po_rel: String,
    pub end_vp_rel: String,
    pub end_dp_rel: String,
    pub end_po_rel: String,
    pub width: u32,
    pub height: u32,
    pub min_asset_seq: u64,
}

/// Outputs produced off-lock by headless Blender pass build or reimport.
#[derive(Debug, Clone)]
pub struct DetachedBlenderRenderResult {
    pub shot_id: String,
    pub artifacts: BlenderPassArtifacts,
    pub blend_ref: FileRef,
    pub vp_ref: FileRef,
    pub dp_ref: FileRef,
    pub po_ref: FileRef,
    pub end_vp_ref: Option<FileRef>,
    pub end_dp_ref: Option<FileRef>,
    pub end_po_ref: Option<FileRef>,
}

fn routed_views_map(report: &SpatialEvalReport) -> BTreeMap<String, String> {
    report
        .routed_views
        .iter()
        .map(|rv| (rv.character_id.clone(), rv.primary_angle.clone()))
        .collect()
}

pub fn require_blender_bin(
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

/// Phase 1 (fast, in-memory): prepare a headless Blender render plan and allocate unique paths.
pub fn prepare_blender_render_plan(
    workspace_dir: &Path,
    project: &ProjectV4,
    history: &mut ProjectHistoryV4,
    shot_idx: usize,
) -> Result<DetachedBlenderRenderPlan, String> {
    let shot_id = resolve_shot_id(project, shot_idx)?;
    let (w, h) = blocking_render_dims(project);
    let spec = build_blender_scene_spec(project, shot_idx, w, h)?;

    let passes_dir = workspace_dir.join("blocking").join("passes");
    fs::create_dir_all(&passes_dir)
        .map_err(|e| format!("failed to create {}: {e}", passes_dir.display()))?;
    let (blend_rel, vp_rel, dp_rel, po_rel, end_vp_rel, end_dp_rel, end_po_rel) = loop {
        let seq = history.allocate_asset_seq();
        let b = format!("blocking/passes/{shot_id}_scene_{seq:04}.blend");
        let v = format!("blocking/passes/{shot_id}_viewport_{seq:04}.png");
        let d = format!("blocking/passes/{shot_id}_depth_{seq:04}.png");
        let p = format!("blocking/passes/{shot_id}_pose_{seq:04}.png");
        let ev = format!("blocking/passes/{shot_id}_viewport_end_{seq:04}.png");
        let ed = format!("blocking/passes/{shot_id}_depth_end_{seq:04}.png");
        let ep = format!("blocking/passes/{shot_id}_pose_end_{seq:04}.png");
        if !workspace_dir.join(&b).exists() && !workspace_dir.join(&v).exists() {
            break (b, v, d, p, ev, ed, ep);
        }
    };
    Ok(DetachedBlenderRenderPlan {
        shot_id,
        spec,
        blend_rel,
        vp_rel,
        dp_rel,
        po_rel,
        end_vp_rel,
        end_dp_rel,
        end_po_rel,
        min_asset_seq: history.next_asset_seq,
    })
}

fn optional_file_ref(abs: Option<&Path>, rel: &str, label: &str) -> Result<Option<FileRef>, String> {
    match abs {
        Some(p) if p.is_file() => FileRef::from_file(p, rel.to_string())
            .map(Some)
            .map_err(|e| format!("failed hashing {label}: {e}")),
        _ => Ok(None),
    }
}

/// Phase 2 (lock-free): spawn headless Blender to build `.blend` + render passes and hash outputs.
pub fn run_blender_render_detached(
    workspace_dir: &Path,
    plan: &DetachedBlenderRenderPlan,
    configured_blender: Option<&str>,
) -> Result<DetachedBlenderRenderResult, String> {
    let blender = require_blender_bin(configured_blender, workspace_dir)?;
    let blend_abs = workspace_dir.join(&plan.blend_rel);
    let vp_abs = workspace_dir.join(&plan.vp_rel);
    let dp_abs = workspace_dir.join(&plan.dp_rel);
    let po_abs = workspace_dir.join(&plan.po_rel);
    let end_vp_abs = workspace_dir.join(&plan.end_vp_rel);
    let end_dp_abs = workspace_dir.join(&plan.end_dp_rel);
    let end_po_abs = workspace_dir.join(&plan.end_po_rel);

    let artifacts = build_and_render_blender_passes_with_end(
        &blender,
        &plan.spec,
        &blend_abs,
        &vp_abs,
        &dp_abs,
        &po_abs,
        &end_vp_abs,
        &end_dp_abs,
        &end_po_abs,
    )?;
    let blend_ref = FileRef::from_file(&blend_abs, plan.blend_rel.clone())
        .map_err(|e| format!("failed hashing blend file: {e}"))?;
    let vp_ref = FileRef::from_file(&vp_abs, plan.vp_rel.clone())
        .map_err(|e| format!("failed hashing viewport pass: {e}"))?;
    let dp_ref = FileRef::from_file(&dp_abs, plan.dp_rel.clone())
        .map_err(|e| format!("failed hashing depth pass: {e}"))?;
    let po_ref = FileRef::from_file(&po_abs, plan.po_rel.clone())
        .map_err(|e| format!("failed hashing pose pass: {e}"))?;
    let end_vp_ref = optional_file_ref(
        artifacts.end_viewport_png.as_deref(),
        &plan.end_vp_rel,
        "end viewport pass",
    )?;
    let end_dp_ref = optional_file_ref(
        artifacts.end_depth_png.as_deref(),
        &plan.end_dp_rel,
        "end depth pass",
    )?;
    let end_po_ref = optional_file_ref(
        artifacts.end_pose_png.as_deref(),
        &plan.end_po_rel,
        "end pose pass",
    )?;
    Ok(DetachedBlenderRenderResult {
        shot_id: plan.shot_id.clone(),
        artifacts,
        blend_ref,
        vp_ref,
        dp_ref,
        po_ref,
        end_vp_ref,
        end_dp_ref,
        end_po_ref,
    })
}

/// Phase 3 (fast, under lock after reload): merge rendered Blender passes into `project` with undo.
pub fn merge_blender_render_result(
    project: &mut ProjectV4,
    history: &mut ProjectHistoryV4,
    res: &DetachedBlenderRenderResult,
) -> Result<(), String> {
    let cur_idx = project
        .shots
        .iter()
        .position(|s| s.id == res.shot_id)
        .ok_or_else(|| format!("unknown shot_id '{}'", res.shot_id))?;
    let eval_report = evaluate_shot_blocking(project, cur_idx);

    let prev = project.clone();
    let mut starter = default_shot_blocking_for_shot(project, &res.shot_id);
    starter.mode = GuidanceMode::Blender3D;
    let shot = project
        .shot_mut(&res.shot_id)
        .ok_or_else(|| format!("unknown shot_id '{}'", res.shot_id))?;
    let blk = shot.blocking.get_or_insert(starter);
    blk.mode = GuidanceMode::Blender3D;
    blk.passes.blend_file = Some(res.blend_ref.clone());
    blk.passes.viewport_png = Some(res.vp_ref.clone());
    blk.passes.depth_png = Some(res.dp_ref.clone());
    blk.passes.pose_png = Some(res.po_ref.clone());
    blk.passes.end_viewport_png = res.end_vp_ref.clone();
    blk.passes.end_depth_png = res.end_dp_ref.clone();
    blk.passes.end_pose_png = res.end_po_ref.clone();
    blk.passes.routed_sheet_views = routed_views_map(&eval_report);
    history.push_undo(format!("Render Blender passes ({})", res.shot_id), prev);
    Ok(())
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
    let plan = prepare_blender_render_plan(workspace_dir, project, history, shot_idx)?;
    let res = run_blender_render_detached(workspace_dir, &plan, configured_blender)?;
    merge_blender_render_result(project, history, &res)?;
    Ok(res.artifacts)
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

/// Phase 1 (fast, in-memory): prepare a headless Blender reimport plan from an existing `.blend`.
pub fn prepare_blender_reimport_plan(
    workspace_dir: &Path,
    project: &ProjectV4,
    history: &mut ProjectHistoryV4,
    shot_idx: usize,
) -> Result<DetachedBlenderReimportPlan, String> {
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

    let (width, height) = blocking_render_dims(project);
    let passes_dir = workspace_dir.join("blocking").join("passes");
    fs::create_dir_all(&passes_dir)
        .map_err(|e| format!("failed to create {}: {e}", passes_dir.display()))?;
    let (vp_rel, dp_rel, po_rel, end_vp_rel, end_dp_rel, end_po_rel) = loop {
        let seq = history.allocate_asset_seq();
        let v = format!("blocking/passes/{shot_id}_reimp_viewport_{seq:04}.png");
        let d = format!("blocking/passes/{shot_id}_reimp_depth_{seq:04}.png");
        let p = format!("blocking/passes/{shot_id}_reimp_pose_{seq:04}.png");
        let ev = format!("blocking/passes/{shot_id}_reimp_viewport_end_{seq:04}.png");
        let ed = format!("blocking/passes/{shot_id}_reimp_depth_end_{seq:04}.png");
        let ep = format!("blocking/passes/{shot_id}_reimp_pose_end_{seq:04}.png");
        if !workspace_dir.join(&v).exists() {
            break (v, d, p, ev, ed, ep);
        }
    };
    Ok(DetachedBlenderReimportPlan {
        shot_id,
        blend_rel,
        vp_rel,
        dp_rel,
        po_rel,
        end_vp_rel,
        end_dp_rel,
        end_po_rel,
        width,
        height,
        min_asset_seq: history.next_asset_seq,
    })
}

/// Phase 2 (lock-free): spawn headless Blender to re-render passes from an existing `.blend`.
pub fn run_blender_reimport_detached(
    workspace_dir: &Path,
    plan: &DetachedBlenderReimportPlan,
    configured_blender: Option<&str>,
) -> Result<DetachedBlenderRenderResult, String> {
    let blender = require_blender_bin(configured_blender, workspace_dir)?;
    let blend_abs = resolve_path(workspace_dir, &plan.blend_rel);
    let vp_abs = workspace_dir.join(&plan.vp_rel);
    let dp_abs = workspace_dir.join(&plan.dp_rel);
    let po_abs = workspace_dir.join(&plan.po_rel);
    let end_vp_abs = workspace_dir.join(&plan.end_vp_rel);
    let end_dp_abs = workspace_dir.join(&plan.end_dp_rel);
    let end_po_abs = workspace_dir.join(&plan.end_po_rel);

    let artifacts = render_passes_from_existing_blend_with_end(
        &blender,
        &blend_abs,
        &vp_abs,
        &dp_abs,
        &po_abs,
        &end_vp_abs,
        &end_dp_abs,
        &end_po_abs,
        plan.width,
        plan.height,
    )?;
    let blend_ref = FileRef::from_file(&blend_abs, plan.blend_rel.clone())
        .map_err(|e| format!("failed hashing blend file: {e}"))?;
    let vp_ref = FileRef::from_file(&vp_abs, plan.vp_rel.clone())
        .map_err(|e| format!("failed hashing viewport pass: {e}"))?;
    let dp_ref = FileRef::from_file(&dp_abs, plan.dp_rel.clone())
        .map_err(|e| format!("failed hashing depth pass: {e}"))?;
    let po_ref = FileRef::from_file(&po_abs, plan.po_rel.clone())
        .map_err(|e| format!("failed hashing pose pass: {e}"))?;
    let end_vp_ref = optional_file_ref(
        artifacts.end_viewport_png.as_deref(),
        &plan.end_vp_rel,
        "end viewport pass",
    )?;
    let end_dp_ref = optional_file_ref(
        artifacts.end_depth_png.as_deref(),
        &plan.end_dp_rel,
        "end depth pass",
    )?;
    let end_po_ref = optional_file_ref(
        artifacts.end_pose_png.as_deref(),
        &plan.end_po_rel,
        "end pose pass",
    )?;
    Ok(DetachedBlenderRenderResult {
        shot_id: plan.shot_id.clone(),
        artifacts,
        blend_ref,
        vp_ref,
        dp_ref,
        po_ref,
        end_vp_ref,
        end_dp_ref,
        end_po_ref,
    })
}

/// Phase 3 (fast, under lock after reload): merge reimported Blender passes into `project`.
pub fn merge_blender_reimport_result(
    project: &mut ProjectV4,
    history: &mut ProjectHistoryV4,
    res: &DetachedBlenderRenderResult,
) -> Result<(), String> {
    let cur_idx = project
        .shots
        .iter()
        .position(|s| s.id == res.shot_id)
        .ok_or_else(|| format!("unknown shot_id '{}'", res.shot_id))?;
    let eval_report = evaluate_shot_blocking(project, cur_idx);

    let prev = project.clone();
    let shot = project
        .shot_mut(&res.shot_id)
        .ok_or_else(|| format!("unknown shot_id '{}'", res.shot_id))?;
    if let Some(blk) = shot.blocking.as_mut() {
        blk.passes.blend_file = Some(res.blend_ref.clone());
        blk.passes.viewport_png = Some(res.vp_ref.clone());
        blk.passes.depth_png = Some(res.dp_ref.clone());
        blk.passes.pose_png = Some(res.po_ref.clone());
        blk.passes.end_viewport_png = res.end_vp_ref.clone();
        blk.passes.end_depth_png = res.end_dp_ref.clone();
        blk.passes.end_pose_png = res.end_po_ref.clone();
        blk.passes.routed_sheet_views = routed_views_map(&eval_report);
    }
    history.push_undo(format!("Reimport Blender passes ({})", res.shot_id), prev);
    Ok(())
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
    let plan = prepare_blender_reimport_plan(workspace_dir, project, history, shot_idx)?;
    let res = run_blender_reimport_detached(workspace_dir, &plan, configured_blender)?;
    merge_blender_reimport_result(project, history, &res)?;
    Ok(res.artifacts)
}
