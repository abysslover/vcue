//! Batch job emission, `ffmpeg` segment stitching, frame verification, and multi-segment
//! provenance take registration for [`crate::segmented_film_assembly`].

use crate::segmented_film_assembly::{
    write_silent_wav, SegmentFirstImage, SegmentVoice, SegmentedFilmPlan,
};
use crate::still_image_correction::validate_safe_user_output_path;
use crate::v4_pipeline_backends::{resolve_workspace_path, slugify_id};
use crate::v4_workflow::{load_v4_workspace, save_v4_workspace_pair_unlocked};
use crate::v4_workspace_merge::WorkspaceLockGuard;
use serde::{Deserialize, Serialize};
use serde_json::{json, Map, Value};
use std::collections::BTreeSet;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use vcue_job::crypto::canonical_json;
use vcue_job::{build_film_graph, validate_compiled_comfy_graph, FilmGraphSpec, RenderBatchJob};
use vcue_model::{
    save_json_atomic, sha256_bytes, sha256_file, FileRef, QualityTier, Recipe, RoleBoundInput,
    Take, TakeOrigin,
};
use vcue_splice::{find_ffmpeg_bin, probe_video_info};

/// Prepares silent WAVs, handles `OLD:SEED` segment reuse, validates every segment's compiled
/// ComfyUI graph (verifying node `97` audio conditioning is present whenever a WAV or silent WAV
/// is configured), and emits `render-batch-queue`-compatible [`RenderBatchJob`]s for all segments
/// whose `part_video` does not yet exist on disk.
pub fn build_segmented_film_jobs(
    workspace_dir: &Path,
    plan: &SegmentedFilmPlan,
    generate_side_files: bool,
) -> Result<Vec<RenderBatchJob>, String> {
    plan.validate()?;
    let mut jobs = Vec::new();
    for seg in &plan.segments {
        let part_abs = resolve_workspace_path(workspace_dir, &seg.part_video);
        if !part_abs.is_file() {
            if let Some(ref reuse_src) = seg.reuse_from_video {
                let src_abs = resolve_workspace_path(workspace_dir, reuse_src);
                if !src_abs.is_file() {
                    return Err(format!(
                        "segment '{}' reuse_from_video not found: {}",
                        seg.label,
                        src_abs.display()
                    ));
                }
                if generate_side_files {
                    if let Some(parent) = part_abs.parent() {
                        fs::create_dir_all(parent)
                            .map_err(|e| format!("create dir {}: {e}", parent.display()))?;
                    }
                    fs::copy(&src_abs, &part_abs).map_err(|e| {
                        format!(
                            "reuse segment '{}' {} -> {}: {e}",
                            seg.label,
                            src_abs.display(),
                            part_abs.display()
                        )
                    })?;
                }
                continue;
            }
        } else {
            continue;
        }

        let voice_path_opt: Option<String> = match &seg.voice {
            SegmentVoice::None => None,
            SegmentVoice::File { path } => {
                let abs = resolve_workspace_path(workspace_dir, path);
                if !abs.is_file() {
                    return Err(format!(
                        "segment '{}' voice WAV not found: {}",
                        seg.label,
                        abs.display()
                    ));
                }
                Some(abs.display().to_string())
            }
            SegmentVoice::GenerateSilenceWav {
                out_path,
                extra_frames,
            } => {
                let abs = resolve_workspace_path(workspace_dir, out_path);
                if generate_side_files && !abs.is_file() {
                    write_silent_wav(&abs, seg.render_frames, *extra_frames, plan.fps)?;
                }
                Some(abs.display().to_string())
            }
        };

        let first_str = match &seg.first_image {
            None => None,
            Some(SegmentFirstImage::File { path }) => {
                Some(resolve_workspace_path(workspace_dir, path).display().to_string())
            }
            Some(SegmentFirstImage::FromPreviousSegmentLastUsedFrame { extracted_png }) => {
                Some(resolve_workspace_path(workspace_dir, extracted_png).display().to_string())
            }
        };
        let last_str = seg
            .last_image
            .as_ref()
            .map(|p| resolve_workspace_path(workspace_dir, p).display().to_string());
        let guide_str = seg
            .guide_video
            .as_ref()
            .map(|p| resolve_workspace_path(workspace_dir, p).display().to_string());
        let refs_str: Vec<String> = seg
            .ref_images
            .iter()
            .map(|p| resolve_workspace_path(workspace_dir, p).display().to_string())
            .collect();

        let graph_spec = FilmGraphSpec {
            prompt: seg.prompt.clone(),
            seed: seg.seed,
            width: seg.width,
            height: seg.height,
            frames: seg.render_frames,
            steps: seg.steps,
            first_image: first_str.as_ref().map(|_| "first.png".to_string()),
            last_image: last_str.as_ref().map(|_| "last.png".to_string()),
            guide_video: guide_str.as_ref().map(|_| "guide.mp4".to_string()),
            ref_images: (0..refs_str.len()).map(|i| format!("ref_{i}.png")).collect(),
            voice_audio: voice_path_opt.as_ref().map(|_| "voice.wav".to_string()),
            filename_prefix: format!("vcue_seg_{}_{}", slugify_id(&plan.shot_id), slugify_id(&seg.label)),
        };
        let graph = build_film_graph(&graph_spec).map_err(|e| e.to_string())?;
        validate_compiled_comfy_graph(&graph).map_err(|e| e.to_string())?;
        if voice_path_opt.is_some() && graph.get("97").is_none() {
            return Err(format!(
                "internal error: segment '{}' with voice/silence WAV missing node 97 audio conditioning",
                seg.label
            ));
        }

        let mut args = Map::new();
        args.insert("prompt".to_string(), json!(seg.prompt));
        args.insert("seed".to_string(), json!(seg.seed));
        args.insert("w".to_string(), json!(seg.width));
        args.insert("h".to_string(), json!(seg.height));
        args.insert("n".to_string(), json!(seg.render_frames));
        args.insert("steps".to_string(), json!(seg.steps));
        if let Some(f) = first_str {
            args.insert("first".to_string(), json!(f));
        }
        if let Some(l) = last_str {
            args.insert("last".to_string(), json!(l));
        }
        if !refs_str.is_empty() {
            args.insert("refs".to_string(), json!(refs_str));
        }
        if let Some(g) = guide_str {
            args.insert("guide".to_string(), json!(g));
        }
        if let Some(v) = voice_path_opt {
            args.insert("voice".to_string(), json!(v));
        }

        jobs.push(RenderBatchJob {
            out: seg.part_video.clone(),
            make: "film".to_string(),
            args: Value::Object(args),
            shot_id: None,
            tier: None,
        });
    }
    Ok(jobs)
}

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

fn hash_optional_role(
    workspace_dir: &Path,
    role: String,
    raw: &str,
    out: &mut Vec<RoleBoundInput>,
) {
    let abs = resolve_workspace_path(workspace_dir, raw);
    if abs.is_file() {
        if let Ok(sha) = sha256_file(&abs) {
            out.push(RoleBoundInput {
                role,
                path: rel_or_abs(workspace_dir, &abs),
                sha256: sha,
            });
        }
    }
}

/// Stitches all rendered segment MP4s in `plan` using exact `talk.py` / `parts.py` `ffmpeg`
/// trim+concat semantics, verifies exact output frame count with `ffprobe`, and collects complete
/// per-segment provenance (prompts, seeds, trim bounds, input SHA-256s).
pub fn stitch_segmented_film(
    workspace_dir: &Path,
    plan: &SegmentedFilmPlan,
    out_mp4: &Path,
    dry_run: bool,
) -> Result<StitchedFilmReport, String> {
    plan.validate()?;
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
        if seg.trim_end > info.frame_count {
            return Err(format!(
                "segment '{}' trim_end ({}) exceeds actual video frame count ({})",
                seg.label, seg.trim_end, info.frame_count
            ));
        }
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
        if let Some(ref fi) = seg.first_image {
            let p = match fi {
                SegmentFirstImage::File { path } => path.as_str(),
                SegmentFirstImage::FromPreviousSegmentLastUsedFrame { extracted_png } => {
                    extracted_png.as_str()
                }
            };
            hash_optional_role(workspace_dir, format!("seg:{}:first", seg.label), p, &mut role_inputs);
        }
        if let Some(ref li) = seg.last_image {
            hash_optional_role(workspace_dir, format!("seg:{}:last", seg.label), li, &mut role_inputs);
        }
        for (ri, r) in seg.ref_images.iter().enumerate() {
            hash_optional_role(
                workspace_dir,
                format!("seg:{}:ref:{ri}", seg.label),
                r,
                &mut role_inputs,
            );
        }
        if let Some(ref gv) = seg.guide_video {
            hash_optional_role(
                workspace_dir,
                format!("seg:{}:guide_video", seg.label),
                gv,
                &mut role_inputs,
            );
        }
        match &seg.voice {
            SegmentVoice::File { path }
            | SegmentVoice::GenerateSilenceWav { out_path: path, .. } => {
                hash_optional_role(
                    workspace_dir,
                    format!("seg:{}:voice", seg.label),
                    path,
                    &mut role_inputs,
                );
            }
            SegmentVoice::None => {}
        }

        prov_entries.push(SegmentProvenanceEntry {
            label: seg.label.clone(),
            prompt: seg.prompt.clone(),
            seed: seg.seed,
            render_frames: seg.render_frames,
            trim_start: seg.trim_start,
            trim_end: seg.trim_end,
            kept_frames: kept,
            part_video: FileRef {
                path: rel_or_abs(workspace_dir, &part_abs),
                sha256: part_sha,
            },
            inputs: role_inputs,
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
    let concat_inputs: String = (0..part_abs_list.len())
        .map(|i| format!("[v{i}]"))
        .collect();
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
            "-filter_complex",
            &filter_complex,
            "-map",
            "[v]",
            "-r",
            &plan.fps.to_string(),
            "-c:v",
            "libx264",
            "-crf",
            "12",
            "-pix_fmt",
            "yuv420p",
            &tmp_out.to_string_lossy(),
        ])
        .output()
        .map_err(|e| format!("spawn ffmpeg stitch: {e}"))?;
    if !out.status.success() {
        let _ = fs::remove_file(&tmp_out);
        return Err(format!(
            "ffmpeg stitch failed: {}",
            String::from_utf8_lossy(&out.stderr)
        ));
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

/// Registers a stitched segmented MP4 as an unapproved `Take` in `ProjectV4` under workspace lock,
/// recording EVERY segment's prompt, seed, trim range, and input SHA-256s in `Take.recipe` and
/// `work/segment_provenance_<take_id>.json`. Never auto-approves or mutates shot title/direction.
pub fn register_stitched_segmented_take(
    workspace_dir: &Path,
    stitched: &StitchedFilmReport,
    shot_id: &str,
    tier: QualityTier,
) -> Result<RegisteredSegmentedTake, String> {
    let _ws_lock = WorkspaceLockGuard::acquire(workspace_dir)?;
    let (mut project, mut history) = load_v4_workspace(workspace_dir)?;
    let shot = project
        .shot(shot_id)
        .ok_or_else(|| format!("unknown shot_id '{shot_id}'"))?
        .clone();
    let pre_snapshot = project.clone();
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
    let primary_seed = stitched
        .provenance
        .segments
        .first()
        .map(|s| s.seed)
        .unwrap_or(0);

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
    history.push_undo(format!("구간 이어붙이기 등록: {} ({take_id})", shot.id), pre_snapshot);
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
