//! `ffmpeg` segment stitching, frame/metadata verification, and multi-segment provenance take
//! registration for [`crate::segmented_film_assembly`].

use crate::segmented_film_assembly::{SegmentFirstImage, SegmentVoice, SegmentedFilmPlan};
use crate::segmented_film_meta::{
    effective_segment_prompt, extract_mg_sha20_prefix, handoff_png_matches_frame,
    probe_comfy_mp4_metadata, validate_plan_write_paths_no_conflicts, verify_guide_slice_matches,
    verify_silent_wav_file, verify_speech_wav_matches_slice,
};
use crate::still_image_correction::validate_safe_user_output_path;
use crate::v4_pipeline_backends::{resolve_workspace_path, slugify_id};
use crate::v4_workflow::{load_v4_workspace, save_v4_workspace_pair_unlocked};
use crate::v4_workspace_merge::WorkspaceLockGuard;
use serde::{Deserialize, Serialize};
use serde_json::json;
use std::collections::BTreeSet;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use vcue_job::crypto::canonical_json;
use vcue_model::{
    save_json_atomic, sha256_bytes, sha256_file, FileRef, QualityTier, Recipe, RoleBoundInput,
    Take, TakeOrigin,
};
use vcue_splice::{find_ffmpeg_bin, probe_video_info};

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SegmentProvenanceEntry {
    pub label: String,
    pub prompt: String,
    pub seed: u64,
    pub render_frames: u32,
    pub trim_start: u32,
    pub trim_end: u32,
    pub kept_frames: u32,
    pub part_video: FileRef,
    pub inputs: Vec<RoleBoundInput>,
    #[serde(default)]
    pub metadata_verified: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub verification_note: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SegmentAssemblyProvenance {
    pub shot_id: String,
    pub target_frames: u32,
    pub fps: u32,
    pub stitched_sha256: String,
    pub segments: Vec<SegmentProvenanceEntry>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct StitchedFilmReport {
    pub out_path: PathBuf,
    pub width: u32,
    pub height: u32,
    pub frame_count: u32,
    pub sha256: String,
    pub seam_frames: Vec<u32>,
    pub provenance: SegmentAssemblyProvenance,
}

fn rel_or_abs(workspace_dir: &Path, abs: &Path) -> String {
    abs.strip_prefix(workspace_dir)
        .map(|p| p.to_string_lossy().replace('\\', "/"))
        .unwrap_or_else(|_| abs.to_string_lossy().replace('\\', "/"))
}

fn hash_role_input(
    workspace_dir: &Path,
    seg_label: &str,
    role: String,
    raw: &str,
    allow_missing_reused: bool,
    out: &mut Vec<RoleBoundInput>,
    missing_reused: &mut Vec<String>,
) -> Result<bool, String> {
    let abs = resolve_workspace_path(workspace_dir, raw);
    if !abs.is_file() {
        if allow_missing_reused {
            missing_reused.push(role);
            return Ok(false);
        }
        return Err(format!(
            "segment '{seg_label}' required input '{role}' not found: {}",
            abs.display()
        ));
    }
    let sha = sha256_file(&abs)
        .map_err(|e| format!("sha256 segment '{seg_label}' input '{}': {e}", abs.display()))?;
    out.push(RoleBoundInput {
        role,
        path: rel_or_abs(workspace_dir, &abs),
        sha256: sha,
    });
    Ok(true)
}

fn collect_stale_handoff_chain(plan: &SegmentedFilmPlan, start_idx: usize) -> Vec<String> {
    let mut labels = vec![plan.segments[start_idx].label.clone()];
    for s in &plan.segments[start_idx + 1..] {
        if matches!(
            s.first_image,
            Some(SegmentFirstImage::FromPreviousSegmentLastUsedFrame { .. })
        ) {
            labels.push(s.label.clone());
        } else {
            break;
        }
    }
    labels
}

/// Stitches all rendered segment MP4s in `plan` using exact `talk.py` / `parts.py` `ffmpeg`
/// trim+concat semantics, verifies exact frame counts (`== render_frames`), verifies embedded
/// ComfyUI graph metadata (seed, prompt, length) against the plan (recording original values for
/// reused segments and explicit unverified notes when no graph is embedded), requires every
/// declared input file to exist, and collects complete per-segment provenance.
pub fn stitch_segmented_film(
    workspace_dir: &Path,
    plan: &SegmentedFilmPlan,
    out_mp4: &Path,
    dry_run: bool,
) -> Result<StitchedFilmReport, String> {
    plan.validate()?;
    validate_plan_write_paths_no_conflicts(workspace_dir, plan, true)?;
    let out_abs = validate_safe_user_output_path(workspace_dir, out_mp4, "mp4", "--out", &[])?;
    let ffmpeg = find_ffmpeg_bin().map_err(|e| format!("locate ffmpeg: {e}"))?;

    let mut part_abs_list = Vec::with_capacity(plan.segments.len());
    let mut filter_parts = Vec::with_capacity(plan.segments.len());
    let mut seam_frames = Vec::new();
    let mut cursor = 0u32;
    let mut prov_entries = Vec::with_capacity(plan.segments.len());

    for (idx, seg) in plan.segments.iter().enumerate() {
        let part_abs = resolve_workspace_path(workspace_dir, &seg.part_video);
        if !part_abs.is_file() {
            return Err(format!(
                "segment '{}' video not found: {}",
                seg.label,
                part_abs.display()
            ));
        }
        let info = probe_video_info(&ffmpeg, &part_abs)
            .map_err(|e| format!("ffprobe segment '{}' ({}): {e}", seg.label, part_abs.display()))?;
        if info.frame_count != seg.render_frames {
            return Err(format!(
                "segment '{}' video has {} frames, expected plan render_frames={}",
                seg.label, info.frame_count, seg.render_frames
            ));
        }

        let effective_prompt = effective_segment_prompt(seg)?;
        let probed_meta = probe_comfy_mp4_metadata(&ffmpeg, &part_abs)?;
        let (recorded_seed, recorded_prompt, mut metadata_verified, verification_note) =
            match probed_meta.as_ref() {
                Some(meta) => {
                    if let Some(mlen) = meta.length {
                        if mlen != seg.render_frames {
                            return Err(format!(
                                "segment '{}' MP4 embedded graph length ({mlen}) != plan render_frames ({})",
                                seg.label, seg.render_frames
                            ));
                        }
                    }
                    if seg.reuse_from_video.is_some() {
                        let actual_seed = meta.seed.unwrap_or(seg.seed);
                        let actual_prompt = meta.prompt.clone().unwrap_or(effective_prompt.clone());
                        (
                            actual_seed,
                            actual_prompt,
                            true,
                            Some("reused segment: recorded original seed/prompt from embedded ComfyUI graph".to_string()),
                        )
                    } else {
                        if let Some(actual_seed) = meta.seed {
                            if actual_seed != seg.seed {
                                return Err(format!(
                                    "segment '{}' MP4 embedded seed ({actual_seed}) != plan seed ({})",
                                    seg.label, seg.seed
                                ));
                            }
                        }
                        if let Some(ref actual_prompt) = meta.prompt {
                            if actual_prompt.trim() != effective_prompt.trim() {
                                return Err(format!(
                                    "segment '{}' MP4 embedded prompt does not match plan prompt",
                                    seg.label
                                ));
                            }
                        }
                        (seg.seed, effective_prompt, true, None)
                    }
                }
                None => (
                    seg.seed,
                    effective_prompt,
                    false,
                    Some("unverified: no embedded ComfyUI graph in MP4".to_string()),
                ),
            };

        let part_sha = sha256_file(&part_abs)
            .map_err(|e| format!("sha256 {}: {e}", part_abs.display()))?;
        let kept = seg.trim_end - seg.trim_start;
        if idx > 0 {
            seam_frames.push(cursor);
        }
        cursor = cursor.saturating_add(kept);

        filter_parts.push(format!(
            "[{idx}:v]trim=start_frame={}:end_frame={},setpts=N/{}/TB[v{idx}]",
            seg.trim_start, seg.trim_end, plan.fps
        ));
        part_abs_list.push(part_abs.clone());

        let mut role_inputs = Vec::new();
        let mut missing_reused_roles = Vec::new();
        let is_reused = seg.reuse_from_video.is_some();

        if let Some(ref fi) = seg.first_image {
            match fi {
                SegmentFirstImage::File { path } => {
                    hash_role_input(
                        workspace_dir,
                        &seg.label,
                        format!("seg:{}:first", seg.label),
                        path,
                        is_reused,
                        &mut role_inputs,
                        &mut missing_reused_roles,
                    )?;
                }
                SegmentFirstImage::FromPreviousSegmentLastUsedFrame { extracted_png } => {
                    let exists = hash_role_input(
                        workspace_dir,
                        &seg.label,
                        format!("seg:{}:first", seg.label),
                        extracted_png,
                        is_reused,
                        &mut role_inputs,
                        &mut missing_reused_roles,
                    )?;
                    if exists {
                        // P2-1: verify handoff PNG still matches previous segment's current last-used frame!
                        let prev = &plan.segments[idx - 1];
                        let prev_abs = &part_abs_list[idx - 1];
                        let ext_abs = resolve_workspace_path(workspace_dir, extracted_png);
                        if !handoff_png_matches_frame(&ffmpeg, prev_abs, prev.trim_end - 1, &ext_abs)?
                        {
                            let stale_chain = collect_stale_handoff_chain(plan, idx).join(", ");
                            return Err(format!(
                                "stale seam handoff: segment '{}' handoff image '{}' does not match current previous segment '{}' frame {}; remove stale handoff image and re-render segment(s): {stale_chain}",
                                seg.label,
                                extracted_png,
                                prev.label,
                                prev.trim_end - 1
                            ));
                        }
                    }
                }
            }
        }
        if let Some(ref li) = seg.last_image {
            hash_role_input(
                workspace_dir,
                &seg.label,
                format!("seg:{}:last", seg.label),
                li,
                is_reused,
                &mut role_inputs,
                &mut missing_reused_roles,
            )?;
        }
        for (ri, r) in seg.ref_images.iter().enumerate() {
            hash_role_input(
                workspace_dir,
                &seg.label,
                format!("seg:{}:ref:{ri}", seg.label),
                r,
                is_reused,
                &mut role_inputs,
                &mut missing_reused_roles,
            )?;
        }
        if let Some(ref gv) = seg.guide_video {
            let g_abs = resolve_workspace_path(workspace_dir, gv);
            if hash_role_input(
                workspace_dir,
                &seg.label,
                format!("seg:{}:guide_video", seg.label),
                gv,
                is_reused,
                &mut role_inputs,
                &mut missing_reused_roles,
            )? {
                let g_info = probe_video_info(&ffmpeg, &g_abs)
                    .map_err(|e| format!("ffprobe segment '{}' guide_video: {e}", seg.label))?;
                if g_info.frame_count != seg.render_frames {
                    return Err(format!(
                        "segment '{}' guide_video has {} frames, expected render_frames={}",
                        seg.label, g_info.frame_count, seg.render_frames
                    ));
                }
            }
        } else if let Some(ref gs) = seg.guide_slice {
            if hash_role_input(
                workspace_dir,
                &seg.label,
                format!("seg:{}:guide_video", seg.label),
                &gs.out_path,
                is_reused,
                &mut role_inputs,
                &mut missing_reused_roles,
            )? {
                let src_abs = resolve_workspace_path(workspace_dir, &gs.src_video);
                let out_g_abs = resolve_workspace_path(workspace_dir, &gs.out_path);
                if src_abs.is_file() {
                    verify_guide_slice_matches(
                        &ffmpeg,
                        &src_abs,
                        &out_g_abs,
                        gs.start_frame,
                        seg.render_frames,
                    )?;
                }
            }
        }
        match &seg.voice {
            SegmentVoice::File { path } => {
                hash_role_input(
                    workspace_dir,
                    &seg.label,
                    format!("seg:{}:voice", seg.label),
                    path,
                    is_reused,
                    &mut role_inputs,
                    &mut missing_reused_roles,
                )?;
            }
            SegmentVoice::GenerateSilenceWav {
                out_path,
                extra_frames,
            } => {
                if hash_role_input(
                    workspace_dir,
                    &seg.label,
                    format!("seg:{}:voice", seg.label),
                    out_path,
                    is_reused,
                    &mut role_inputs,
                    &mut missing_reused_roles,
                )? {
                    let wav_abs = resolve_workspace_path(workspace_dir, out_path);
                    verify_silent_wav_file(&wav_abs, seg.render_frames, *extra_frames, plan.fps)?;
                }
            }
            SegmentVoice::SliceSpeechWav {
                src_path,
                out_path,
                slice_start_frame,
                last_loud_frame,
                fade_out_ms,
            } => {
                if hash_role_input(
                    workspace_dir,
                    &seg.label,
                    format!("seg:{}:voice", seg.label),
                    out_path,
                    is_reused,
                    &mut role_inputs,
                    &mut missing_reused_roles,
                )? {
                    let src_abs = resolve_workspace_path(workspace_dir, src_path);
                    let wav_abs = resolve_workspace_path(workspace_dir, out_path);
                    if src_abs.is_file() {
                        verify_speech_wav_matches_slice(
                            &src_abs,
                            &wav_abs,
                            *slice_start_frame,
                            *last_loud_frame,
                            plan.fps,
                            *fade_out_ms,
                        )?;
                    }
                }
            }
            SegmentVoice::None => {}
        }

        // R41 P1 & P2-2: verify embedded `mg_<sha256_20>.*` media filenames in the MP4 graph
        // against every current declared input's SHA-256 so stale segment MP4s rendered with older
        // voice/handoff/guide/image inputs are refused with exact re-render instructions, and
        // non-`mg_` or reused mismatched side files never falsely claim `metadata_verified = true`.
        let mut extra_notes: Vec<String> = Vec::new();
        if !missing_reused_roles.is_empty() {
            metadata_verified = false;
            extra_notes.push(format!(
                "reused segment: original input(s) unverified/missing on disk ({})",
                missing_reused_roles.join(", ")
            ));
        }
        if let Some(ref meta) = probed_meta {
            let role_prefix = format!("seg:{}:", seg.label);
            let mut declared_roles: BTreeSet<&str> = BTreeSet::new();
            for ri in &role_inputs {
                let short_role = ri.role.strip_prefix(&role_prefix).unwrap_or(&ri.role);
                declared_roles.insert(short_role);
                let cur20 = &ri.sha256[..20.min(ri.sha256.len())];
                match meta.role_media_names.get(short_role) {
                    Some(emb_name) => match extract_mg_sha20_prefix(emb_name) {
                        Some(emb20) => {
                            if !emb20.eq_ignore_ascii_case(cur20) {
                                if is_reused {
                                    metadata_verified = false;
                                    extra_notes.push(format!(
                                        "reused segment: current '{short_role}' ({cur20}) differs from embedded graph input '{emb_name}'"
                                    ));
                                } else {
                                    let stale_chain = collect_stale_handoff_chain(plan, idx).join(", ");
                                    return Err(format!(
                                        "stale segment video: segment '{}' part_video '{}' was rendered with a different '{}' input (embedded '{emb_name}' != current sha256 prefix '{cur20}' for '{}'); remove '{}' and re-render segment(s): {stale_chain}",
                                        seg.label, seg.part_video, short_role, ri.path, seg.part_video
                                    ));
                                }
                            }
                        }
                        None => {
                            metadata_verified = false;
                            extra_notes.push(format!(
                                "unverified input '{short_role}': embedded filename '{emb_name}' is not mg_<sha256_20>"
                            ));
                        }
                    },
                    None if !is_reused && !meta.role_media_names.is_empty() => {
                        let stale_chain = collect_stale_handoff_chain(plan, idx).join(", ");
                        return Err(format!(
                            "stale segment video: segment '{}' part_video '{}' is missing planned '{}' input ('{}') in embedded ComfyUI graph; remove '{}' and re-render segment(s): {stale_chain}",
                            seg.label, seg.part_video, short_role, ri.path, seg.part_video
                        ));
                    }
                    None => {
                        metadata_verified = false;
                        extra_notes.push(format!(
                            "unverified input '{short_role}': not found in embedded ComfyUI graph"
                        ));
                    }
                }
            }
            let missing_reused_short: BTreeSet<&str> = missing_reused_roles
                .iter()
                .map(|r| r.strip_prefix(&role_prefix).unwrap_or(r.as_str()))
                .collect();
            for (emb_role, emb_name) in &meta.role_media_names {
                if declared_roles.contains(emb_role.as_str())
                    || missing_reused_short.contains(emb_role.as_str())
                {
                    continue;
                }
                if is_reused {
                    metadata_verified = false;
                    extra_notes.push(format!(
                        "reused segment: embedded graph has extra input '{emb_role}' ('{emb_name}') not declared in current plan"
                    ));
                } else {
                    let stale_chain = collect_stale_handoff_chain(plan, idx).join(", ");
                    return Err(format!(
                        "stale segment video: segment '{}' part_video '{}' was rendered with extra '{}' input (embedded '{emb_name}') not in current plan; remove '{}' and re-render segment(s): {stale_chain}",
                        seg.label, seg.part_video, emb_role, seg.part_video
                    ));
                }
            }
        }

        let final_note = if extra_notes.is_empty() {
            verification_note
        } else {
            let suffix = extra_notes.join("; ");
            Some(match verification_note {
                Some(n) => format!("{n}; {suffix}"),
                None => suffix,
            })
        };

        prov_entries.push(SegmentProvenanceEntry {
            label: seg.label.clone(),
            prompt: recorded_prompt,
            seed: recorded_seed,
            render_frames: seg.render_frames,
            trim_start: seg.trim_start,
            trim_end: seg.trim_end,
            kept_frames: kept,
            part_video: FileRef {
                path: rel_or_abs(workspace_dir, &part_abs),
                sha256: part_sha,
            },
            inputs: role_inputs,
            metadata_verified,
            verification_note: final_note,
        });
    }

    if dry_run {
        return Ok(StitchedFilmReport {
            out_path: out_abs,
            width: plan.segments[0].width,
            height: plan.segments[0].height,
            frame_count: plan.target_frames,
            sha256: String::new(),
            seam_frames,
            provenance: SegmentAssemblyProvenance {
                shot_id: plan.shot_id.clone(),
                target_frames: plan.target_frames,
                fps: plan.fps,
                stitched_sha256: String::new(),
                segments: prov_entries,
            },
        });
    }

    if let Some(parent) = out_abs.parent() {
        fs::create_dir_all(parent)
            .map_err(|e| format!("create dir {}: {e}", parent.display()))?;
    }
    let tmp_out = out_abs.with_extension(format!("stitch_tmp_{}.mp4", std::process::id()));
    let concat_inputs: String = (0..part_abs_list.len()).map(|i| format!("[v{i}]")).collect();
    let filter_complex = format!(
        "{};{}concat=n={}:v=1[v]",
        filter_parts.join(";"),
        concat_inputs,
        part_abs_list.len()
    );

    let mut cmd = Command::new(&ffmpeg);
    cmd.args(["-v", "error", "-y"]);
    for p in &part_abs_list {
        cmd.arg("-i").arg(p);
    }
    let out = cmd
        .args([
            "-filter_complex", &filter_complex, "-map", "[v]", "-r", &plan.fps.to_string(),
            "-c:v", "libx264", "-crf", "12", "-pix_fmt", "yuv420p", &tmp_out.to_string_lossy(),
        ])
        .output()
        .map_err(|e| format!("spawn ffmpeg stitch: {e}"))?;
    if !out.status.success() {
        let _ = fs::remove_file(&tmp_out);
        return Err(format!("ffmpeg stitch failed: {}", String::from_utf8_lossy(&out.stderr)));
    }

    let probed = match probe_video_info(&ffmpeg, &tmp_out) {
        Ok(p) => p,
        Err(e) => {
            let _ = fs::remove_file(&tmp_out);
            return Err(format!("ffprobe stitched MP4 failed: {e}"));
        }
    };
    if probed.frame_count != plan.target_frames {
        let _ = fs::remove_file(&tmp_out);
        return Err(format!(
            "stitched MP4 frame count {} != target_frames {}",
            probed.frame_count, plan.target_frames
        ));
    }
    if out_abs.exists() {
        let _ = fs::remove_file(&tmp_out);
        return Err(format!(
            "output '{}' appeared while stitching; refusing to overwrite",
            out_abs.display()
        ));
    }
    fs::rename(&tmp_out, &out_abs)
        .map_err(|e| format!("move stitched MP4 -> {}: {e}", out_abs.display()))?;
    let stitched_sha = sha256_file(&out_abs)
        .map_err(|e| format!("sha256 {}: {e}", out_abs.display()))?;

    let provenance = SegmentAssemblyProvenance {
        shot_id: plan.shot_id.clone(),
        target_frames: plan.target_frames,
        fps: plan.fps,
        stitched_sha256: stitched_sha.clone(),
        segments: prov_entries,
    };

    Ok(StitchedFilmReport {
        out_path: out_abs,
        width: probed.width,
        height: probed.height,
        frame_count: probed.frame_count,
        sha256: stitched_sha,
        seam_frames,
        provenance,
    })
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RegisteredSegmentedTake {
    pub shot_id: String,
    pub take_id: String,
    pub video_rel_path: String,
    pub provenance_rel_path: String,
    pub frame_count: u32,
    pub approved_take_id_unchanged: bool,
}

/// Validates `--shot` against `plan.shot_id` and `vcue_project.json` (`shot` must exist and
/// `shot.duration_frames == plan.target_frames`) BEFORE stitching so failed checks leave no
/// orphan output file on disk.
pub(crate) fn preflight_shot_for_stitch(
    workspace_dir: &Path,
    plan: &SegmentedFilmPlan,
    shot_id: &str,
) -> Result<(), String> {
    if !plan.shot_id.trim().is_empty() && plan.shot_id != shot_id {
        return Err(format!(
            "--shot '{shot_id}' does not match plan shot_id '{}'",
            plan.shot_id
        ));
    }
    let (project, _) = load_v4_workspace(workspace_dir)?;
    let shot = project
        .shot(shot_id)
        .ok_or_else(|| format!("unknown shot_id '{shot_id}'"))?;
    if shot.duration_frames != plan.target_frames {
        return Err(format!(
            "shot '{}' duration_frames ({}) != plan target_frames ({})",
            shot_id, shot.duration_frames, plan.target_frames
        ));
    }
    Ok(())
}

/// Registers a stitched segmented MP4 as an unapproved `Take` in `ProjectV4` under workspace lock,
/// recording EVERY segment's prompt, seed, trim range, and input SHA-256s in `Take.recipe` and
/// `work/segment_provenance_<take_id>.json`. Never auto-approves or mutates shot title/direction.
pub fn register_stitched_segmented_take(
    workspace_dir: &Path,
    stitched: &StitchedFilmReport,
    shot_id: &str,
    tier: QualityTier,
) -> Result<RegisteredSegmentedTake, String> {
    if !stitched.provenance.shot_id.trim().is_empty() && stitched.provenance.shot_id != shot_id {
        return Err(format!(
            "shot_id '{shot_id}' does not match stitched provenance shot_id '{}'",
            stitched.provenance.shot_id
        ));
    }
    let _ws_lock = WorkspaceLockGuard::acquire(workspace_dir)?;
    let (mut project, mut history) = load_v4_workspace(workspace_dir)?;
    let shot = project
        .shot(shot_id)
        .ok_or_else(|| format!("unknown shot_id '{shot_id}'"))?
        .clone();
    if shot.duration_frames != stitched.frame_count {
        return Err(format!(
            "shot '{}' duration_frames ({}) != stitched frame_count ({})",
            shot_id, shot.duration_frames, stitched.frame_count
        ));
    }
    let prev_approved = shot.approved_take_id.clone();

    let shot_slug = slugify_id(shot_id);
    let (video_rel, video_abs) = loop {
        let seq = history.allocate_asset_seq();
        let rel = format!("media/takes/{shot_slug}_seg_{}_{seq:04}.mp4", tier.as_str());
        let abs = workspace_dir.join(&rel);
        if !abs.exists() {
            break (rel, abs);
        }
    };
    let take_id = loop {
        let seq = history.allocate_take_seq(&project);
        let cand = format!("take_{shot_slug}_seg_{}_{seq:04}", tier.as_str());
        if project.take(&cand).is_none() {
            break cand;
        }
    };

    if let Some(parent) = video_abs.parent() {
        fs::create_dir_all(parent)
            .map_err(|e| format!("create dir {}: {e}", parent.display()))?;
    }
    fs::copy(&stitched.out_path, &video_abs)
        .map_err(|e| format!("copy stitched take -> {}: {e}", video_abs.display()))?;
    let final_sha = sha256_file(&video_abs)
        .map_err(|e| format!("sha256 {}: {e}", video_abs.display()))?;

    let prov_rel = format!("work/segment_provenance_{take_id}.json");
    let prov_abs = workspace_dir.join(&prov_rel);
    if let Some(parent) = prov_abs.parent() {
        fs::create_dir_all(parent)
            .map_err(|e| format!("create dir {}: {e}", parent.display()))?;
    }
    save_json_atomic(&prov_abs, &stitched.provenance)
        .map_err(|e| format!("save {}: {e}", prov_abs.display()))?;
    let prov_sha = sha256_file(&prov_abs)
        .map_err(|e| format!("sha256 {}: {e}", prov_abs.display()))?;

    let mut inputs = Vec::new();
    let mut role_inputs = Vec::new();
    let mut seen: BTreeSet<(String, String)> = BTreeSet::new();
    let mut push_fref = |fref: FileRef| {
        if seen.insert((fref.path.clone(), fref.sha256.clone())) {
            inputs.push(fref);
        }
    };
    push_fref(FileRef {
        path: prov_rel.clone(),
        sha256: prov_sha.clone(),
    });
    role_inputs.push(RoleBoundInput {
        role: "segment_provenance".to_string(),
        path: prov_rel.clone(),
        sha256: prov_sha,
    });

    let mut prompt_lines = Vec::with_capacity(stitched.provenance.segments.len());
    for seg in &stitched.provenance.segments {
        prompt_lines.push(format!(
            "[seg:{} seed={} trim={}..{}] {}",
            seg.label, seg.seed, seg.trim_start, seg.trim_end, seg.prompt
        ));
        push_fref(seg.part_video.clone());
        role_inputs.push(RoleBoundInput {
            role: format!("seg:{}:video:trim={}..{}", seg.label, seg.trim_start, seg.trim_end),
            path: seg.part_video.path.clone(),
            sha256: seg.part_video.sha256.clone(),
        });
        for inp in &seg.inputs {
            push_fref(FileRef {
                path: inp.path.clone(),
                sha256: inp.sha256.clone(),
            });
            role_inputs.push(inp.clone());
        }
    }
    let wf_sha = sha256_bytes(canonical_json(&json!(stitched.provenance)).as_bytes());
    let primary_seed = stitched.provenance.segments.first().map(|s| s.seed).unwrap_or(0);

    let take = Take {
        id: take_id.clone(),
        shot_id: shot.id.clone(),
        origin: TakeOrigin::Generated,
        video: FileRef {
            path: video_rel.clone(),
            sha256: final_sha,
        },
        in_frame: 0,
        frame_count: stitched.frame_count.max(1),
        parent_take_id: None,
        repair_id: None,
        recipe: Some(Recipe {
            engine: "comfyui:minimax_h3_segmented".to_string(),
            workflow_sha: wf_sha,
            prompt: prompt_lines.join("\n"),
            seed: primary_seed,
            steps: None,
            inputs,
            role_inputs,
        }),
        quality_tier: Some(tier),
        first_frame_sha256: None,
    };
    project
        .append_take(take)
        .map_err(|e| format!("append segmented take '{take_id}': {e}"))?;
    if stitched.frame_count == shot.duration_frames {
        if let Some(shot_mut) = project.shot_mut(&shot.id) {
            shot_mut.selected_take_id = Some(take_id.clone());
        }
    }
    save_v4_workspace_pair_unlocked(workspace_dir, &project, &history)?;

    let approved_unchanged = project
        .shot(&shot.id)
        .map(|s| s.approved_take_id == prev_approved)
        .unwrap_or(false);
    Ok(RegisteredSegmentedTake {
        shot_id: shot.id,
        take_id,
        video_rel_path: video_rel,
        provenance_rel_path: prov_rel,
        frame_count: stitched.frame_count,
        approved_take_id_unchanged: approved_unchanged,
    })
}
