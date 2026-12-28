//! Shot "First Frame" (keyframe) candidate management, human approval gate, and text-only
//! mode helpers for `ProjectV4`.

use crate::v4_pipeline_backends::slugify_id;
use std::fs::{self, File};
use std::io::Read;
use std::path::Path;
use vcue_model::{FileRef, KeyframeCandidate, ProjectHistoryV4, ProjectV4, QualityTier, Recipe, Shot};

fn validate_image_file(path: &Path) -> Result<&'static str, String> {
    if !path.is_file() {
        return Err(format!("image file not found: {}", path.display()));
    }
    let mut file = File::open(path)
        .map_err(|e| format!("failed to open image '{}': {e}", path.display()))?;
    let mut header = [0u8; 16];
    let n = file
        .read(&mut header)
        .map_err(|e| format!("failed to read image header '{}': {e}", path.display()))?;
    if n >= 8 && header[..8] == [0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A] {
        return Ok("png");
    }
    if n >= 3 && header[..3] == [0xFF, 0xD8, 0xFF] {
        return Ok("jpg");
    }
    if n >= 12 && &header[..4] == b"RIFF" && &header[8..12] == b"WEBP" {
        return Ok("webp");
    }
    Err(format!(
        "unsupported or invalid image file '{}': expected PNG, JPEG, or WebP",
        path.display()
    ))
}

/// Validates `image_path` as a real image (PNG/JPEG/WebP), copies it to a unique
/// non-overwriting path under `media/keyframes/` via `history.allocate_asset_seq()`,
/// appends an immutable `KeyframeCandidate` to `shot.first_frames`, selects it
/// (NEVER auto-approves!), and records an undo snapshot.
pub fn attach_shot_first_frame(
    workspace: &Path,
    project: &mut ProjectV4,
    history: &mut ProjectHistoryV4,
    shot_id: &str,
    image_path: &Path,
    recipe: Option<Recipe>,
) -> Result<KeyframeCandidate, String> {
    if project.shot(shot_id).is_none() {
        return Err(format!("unknown shot_id '{shot_id}'"));
    }
    let ext = validate_image_file(image_path)?;
    let slug = slugify_id(shot_id);

    let (cand_id, rel_path, dest_abs) = loop {
        let seq = history.allocate_asset_seq();
        let cid = format!("kf_{slug}_{seq:04}");
        let rel = format!("media/keyframes/{cid}.{ext}");
        let abs = workspace.join(&rel);
        let id_taken = project
            .shot(shot_id)
            .is_some_and(|s| s.first_frames.iter().any(|k| k.id == cid));
        if !id_taken && !abs.exists() {
            break (cid, rel, abs);
        }
    };

    if let Some(parent) = dest_abs.parent() {
        fs::create_dir_all(parent)
            .map_err(|e| format!("create dir '{}': {e}", parent.display()))?;
    }
    fs::copy(image_path, &dest_abs).map_err(|e| {
        format!(
            "copy first-frame image '{}' -> '{}': {e}",
            image_path.display(),
            dest_abs.display()
        )
    })?;

    let fref = FileRef::from_file(&dest_abs, rel_path)
        .map_err(|e| format!("hash first-frame image '{}': {e}", dest_abs.display()))?;

    let candidate = KeyframeCandidate {
        id: cand_id.clone(),
        image: fref,
        recipe,
    };

    let pre_snapshot = project.clone();
    if let Some(shot_mut) = project.shot_mut(shot_id) {
        shot_mut.first_frames.push(candidate.clone());
        shot_mut.selected_first_frame_id = Some(cand_id.clone());
    }
    history.push_undo(format!("첫 프레임 추가 ({shot_id}: {cand_id})"), pre_snapshot);
    Ok(candidate)
}

/// Select an existing first-frame candidate on `shot_id` (with undo snapshot).
pub fn select_shot_first_frame(
    project: &mut ProjectV4,
    history: &mut ProjectHistoryV4,
    shot_id: &str,
    candidate_id: &str,
) -> Result<(), String> {
    let shot = project
        .shot(shot_id)
        .ok_or_else(|| format!("unknown shot_id '{shot_id}'"))?;
    if shot.first_frame(candidate_id).is_none() {
        return Err(format!(
            "unknown first-frame candidate '{candidate_id}' on shot '{shot_id}'"
        ));
    }
    let pre_snapshot = project.clone();
    if let Some(shot_mut) = project.shot_mut(shot_id) {
        shot_mut.selected_first_frame_id = Some(candidate_id.to_string());
    }
    history.push_undo(
        format!("첫 프레임 선택 ({shot_id}: {candidate_id})"),
        pre_snapshot,
    );
    Ok(())
}

/// Explicitly approve a first-frame candidate on `shot_id` (sets `approved_first_frame_id`,
/// `selected_first_frame_id`, and `no_first_frame = false` with an undo snapshot).
pub fn approve_shot_first_frame(
    project: &mut ProjectV4,
    history: &mut ProjectHistoryV4,
    shot_id: &str,
    candidate_id: &str,
) -> Result<(), String> {
    let shot = project
        .shot(shot_id)
        .ok_or_else(|| format!("unknown shot_id '{shot_id}'"))?;
    if shot.first_frame(candidate_id).is_none() {
        return Err(format!(
            "unknown first-frame candidate '{candidate_id}' on shot '{shot_id}'"
        ));
    }
    let pre_snapshot = project.clone();
    if let Some(shot_mut) = project.shot_mut(shot_id) {
        shot_mut.approved_first_frame_id = Some(candidate_id.to_string());
        shot_mut.selected_first_frame_id = Some(candidate_id.to_string());
        shot_mut.no_first_frame = false;
    }
    history.push_undo(
        format!("첫 프레임 승인 ({shot_id}: {candidate_id})"),
        pre_snapshot,
    );
    Ok(())
}

/// Toggle text-only (`no_first_frame`) mode on `shot_id` (with undo snapshot).
pub fn set_shot_no_first_frame(
    project: &mut ProjectV4,
    history: &mut ProjectHistoryV4,
    shot_id: &str,
    no_first_frame: bool,
) -> Result<(), String> {
    if project.shot(shot_id).is_none() {
        return Err(format!("unknown shot_id '{shot_id}'"));
    }
    let pre_snapshot = project.clone();
    if let Some(shot_mut) = project.shot_mut(shot_id) {
        shot_mut.no_first_frame = no_first_frame;
    }
    let label = if no_first_frame {
        format!("첫 프레임 없음(글만으로) 설정 ({shot_id})")
    } else {
        format!("첫 프레임 사용 설정 ({shot_id})")
    };
    history.push_undo(label, pre_snapshot);
    Ok(())
}

/// Enforces the V2 first-frame gate before final/standard/highlight video generation:
/// blocks unless `shot.no_first_frame == true` OR the shot has an approved first frame
/// that is currently selected.
pub fn validate_shot_ready_for_final_video(shot: &Shot) -> Result<(), String> {
    if shot.is_first_frame_ready_for_final_video() {
        return Ok(());
    }
    if shot.first_frames.is_empty() {
        Err(format!(
            "shot '{}' cannot generate final/standard/highlight video without an approved first frame (attach and approve a keyframe, or set no_first_frame=true)",
            shot.id
        ))
    } else if shot.approved_first_frame_id.is_none() {
        Err(format!(
            "shot '{}' has {} first-frame candidate(s) but none is approved (approve a first frame or set no_first_frame=true before final/standard/highlight video)",
            shot.id,
            shot.first_frames.len()
        ))
    } else {
        Err(format!(
            "shot '{}' selected first frame does not match approved first frame (approve selected candidate or re-select approved candidate)",
            shot.id
        ))
    }
}

/// Single shared first-frame approval gate enforced across ALL video generation entry points
/// (CLI `run-stage` / `batch-phase`, Web API `/api/video/mock-shot` & `/api/video/batch-tier`,
/// and Native GUI video/tier generation):
/// - `QualityTier::Draft` is allowed without an approved first frame.
/// - `QualityTier::Standard` and `QualityTier::Highlight` require an approved first frame
///   (currently selected) OR explicit `shot.no_first_frame == true`.
pub fn validate_shot_ready_for_video_tier(shot: &Shot, tier: QualityTier) -> Result<(), String> {
    match tier {
        QualityTier::Draft => Ok(()),
        QualityTier::Standard | QualityTier::Highlight => validate_shot_ready_for_final_video(shot),
    }
}
