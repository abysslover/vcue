//! Order 4 (Stage 1b) E2E tests:
//! - Rain guide video generator (`streaks.py` / `rain2.py`): determinism, video & still bases,
//!   prompt injection before `summary:`.
//! - Speech span detection (`talk.py`), H3 `5+17k` segment bounds, 20ms tail fade-out, all-zero
//!   silent WAVs, and verification that silent-WAV segment graphs retain voice node `97`.
//! - Two-part mid-pinned trim math (`parts.py` / `g5_parts.py` / `myparts.py` / `parts3.py`),
//!   negative-cut refusal, partial re-render (`OLD:SEED`) reuse, stitching + exact frame count
//!   and seam frame verification, and full per-segment provenance take registration (no auto-approve).
//! - Optional env-var-gated comparison (`VCUE_GEN09_COMPARE_DIR`) re-stitching existing real
//!   `talk.py` and `parts.py`/`rain2.py` segment files (0 GPU usage, 0 Chapter 9 files in repo).

use serde_json::{json, Value};
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicUsize, Ordering};
use vcue_audio::{read_wav_file, write_wav_file, WavAudio, WavFormat};
use vcue_core::v4_sample::*;
use vcue_core::*;
use vcue_job::{build_film_graph, normalize_graph_for_comparison, FilmGraphSpec};
use vcue_splice::{
    apply_rain_streaks_rgb24, compute_psnr_db, find_ffmpeg_bin, generate_rain_guide_mp4,
    inject_rain_guide_prompt, probe_video_info, read_rgb_png, run_generate_synthetic_test_mp4,
    write_rgb_png, RainGuideBase, RainGuideConfig, RgbFrame, RAIN_GUIDE_PROMPT_LINE,
};

fn temp_ws(tag: &str) -> PathBuf {
    static N: AtomicUsize = AtomicUsize::new(1);
    let d = crate::base_temp_dir().join(format!(
        "vcue_order4_{tag}_{}_{}",
        std::process::id(),
        N.fetch_add(1, Ordering::SeqCst)
    ));
    let _ = fs::remove_dir_all(&d);
    fs::create_dir_all(&d).unwrap();
    d
}

fn invoke_cli(args: &[&str]) -> CommandOutcome {
    let owned: Vec<String> = args.iter().map(|s| (*s).to_string()).collect();
    vcue_core::commands::run_cli_outcome(&owned)
}

#[test]
fn rain_guide_video_is_deterministic_supports_video_and_still_bases_and_injects_prompt() {
    // 1. Prompt injection places RAIN_GUIDE_PROMPT_LINE before summary:
    let base_prompt = "scene line.\naction line.\n\nsummary: short summary.";
    let injected = inject_rain_guide_prompt(base_prompt).unwrap();
    assert!(injected.contains(RAIN_GUIDE_PROMPT_LINE));
    assert!(injected.find(RAIN_GUIDE_PROMPT_LINE).unwrap() < injected.find("summary:").unwrap());
    assert!(inject_rain_guide_prompt("no marker here").is_err());

    // 2. Deterministic RGB24 rain streaks: identical seed -> identical bytes; different seed -> differs
    let cfg11 = RainGuideConfig {
        width: 128,
        height: 64,
        fps: 24,
        alpha: 0.28,
        count: 120,
        seed: 11,
    };
    let mut buf_a = vec![40u8; 128 * 64 * 3 * 5];
    let mut buf_b = vec![40u8; 128 * 64 * 3 * 5];
    let mut buf_c = vec![40u8; 128 * 64 * 3 * 5];
    apply_rain_streaks_rgb24(&mut buf_a, 5, &cfg11).unwrap();
    apply_rain_streaks_rgb24(&mut buf_b, 5, &cfg11).unwrap();
    let cfg12 = RainGuideConfig { seed: 12, ..cfg11.clone() };
    apply_rain_streaks_rgb24(&mut buf_c, 5, &cfg12).unwrap();
    assert_eq!(buf_a, buf_b, "same seed must produce bit-identical rain streaks");
    assert_ne!(buf_a, buf_c, "different seeds must produce distinct rain streaks");

    // 3. End-to-end MP4 generation from BOTH video base and still-image base via CLI + Rust API
    let ws = temp_ws("rain_guide");
    let ffmpeg = find_ffmpeg_bin().unwrap();
    let base_mp4 = ws.join("base_seg.mp4");
    run_generate_synthetic_test_mp4(&ffmpeg, &base_mp4, 160, 96, 24, 1).unwrap();

    let guide_from_vid = ws.join("guides/rain_from_vid.mp4");
    let res_vid = generate_rain_guide_mp4(
        &RainGuideBase::Video { path: base_mp4.clone() },
        &guide_from_vid,
        &RainGuideConfig {
            width: 672,
            height: 384,
            fps: 24,
            alpha: 0.28,
            count: 520,
            seed: 11,
        },
    )
    .unwrap();
    assert_eq!((res_vid.width, res_vid.height, res_vid.frame_count), (672, 384, 24));
    assert!(guide_from_vid.is_file());

    // Still image base via CLI `vcue rain-guide`
    let base_png = ws.join("base.png");
    let frame = RgbFrame::filled(64, 36, [60, 70, 80]);
    write_rgb_png(&base_png, &frame).unwrap();
    let ws_s = ws.display().to_string();
    let out_still_guide = ws.join("guides/rain_from_still.mp4");
    let cli = invoke_cli(&[
        "rain-guide",
        "--root",
        &ws_s,
        "--base-image",
        "base.png",
        "--frames",
        "8",
        "--alpha",
        "0.32",
        "--count",
        "520",
        "--seed",
        "7",
        "--out",
        "guides/rain_from_still.mp4",
    ]);
    assert!(cli.ok, "rain-guide CLI failed: {}", cli.human_text);
    let probed = probe_video_info(&ffmpeg, &out_still_guide).unwrap();
    assert_eq!((probed.width, probed.height, probed.frame_count), (672, 384, 8));
}

#[test]
fn talk_speech_detection_fade_silence_wav_and_voice_node_97_in_silent_graph() {
    let ws = temp_ws("talk_audio");
    // Synthesize 48kHz stereo WAV: 24f silence (0..24), 48f speech (24..72), 48f silence (72..120)
    let sr = 48_000u32;
    let spf = (sr / 24) as usize;
    let total_f = 120usize;
    let mut samples = vec![0.0f32; total_f * spf * 2];
    for f in 24..72 {
        for s in 0..spf {
            let idx = (f * spf + s) * 2;
            let v = 0.25 * (((f * spf + s) as f32) * 0.05).sin();
            samples[idx] = v;
            samples[idx + 1] = v;
        }
    }
    let wav_path = ws.join("voice.wav");
    write_wav_file(&wav_path, &WavAudio { sample_rate: sr, channels: 2, samples }, WavFormat::Pcm16).unwrap();

    // 1. Speech span detection (threshold 0.01) & talk.py bounds
    let span = detect_speech_frame_span(&wav_path, 24, 0.01).unwrap().expect("speech found");
    assert_eq!((span.first_loud_frame, span.last_loud_frame), (24, 71));
    let bounds = plan_talk_segment_bounds(120, &span, None).unwrap();
    assert_eq!(bounds.len(), 3); // l, a, b
    assert_eq!(bounds[0].label, "l");
    assert_eq!((bounds[0].timeline_start, bounds[0].timeline_end, bounds[0].lead_overlap), (0, 22, 0));
    assert_eq!(bounds[0].render_frames, 22); // 5 + 17*1
    assert_eq!(bounds[1].label, "a");
    assert_eq!(bounds[1].lead_overlap, 1);
    assert_eq!(bounds[1].trim_start, 1);
    assert_eq!(bounds[2].label, "b");
    assert_eq!(bounds[2].lead_overlap, 1);
    assert_eq!(bounds.iter().map(|b| b.trim_end - b.trim_start).sum::<u32>(), 120);

    // 2. Speech slice has 20ms tail fade-out down to 0
    let speech_out = ws.join("seg_a.wav");
    write_talk_speech_wav(&wav_path, &speech_out, 21, 71, 24, 20.0).unwrap();
    let sp_wav = read_wav_file(&speech_out).unwrap();
    let tail_abs_max = sp_wav.samples[sp_wav.samples.len() - 4..]
        .iter()
        .map(|v| v.abs())
        .fold(0.0f32, f32::max);
    assert!(tail_abs_max < 0.01, "20ms fade-out tail must decay near 0, got {tail_abs_max}");

    // 3. Silent WAV is all zeros and generates a ComfyUI graph WITH node 97 (MiniMaxH3AudioConditioning)!
    let silent_path = ws.join("quiet_39.wav");
    write_silent_wav(&silent_path, 39, 4, 24).unwrap();
    let silent = read_wav_file(&silent_path).unwrap();
    assert!(silent.samples.iter().all(|&s| s == 0.0), "silent WAV must be exact digital silence");

    let mut spec = FilmGraphSpec::new("Lips stay closed.", 11, 672, 384, 39, 4);
    spec.first_image = Some("first.png".into());
    spec.voice_audio = Some("quiet_39.wav".into());
    let graph = build_film_graph(&spec).unwrap();
    assert_eq!(graph["95"]["class_type"], "LoadAudio", "silent WAV segment graph MUST contain LoadAudio node 95");
    assert_eq!(graph["96"]["class_type"], "VAELoader", "silent WAV segment graph MUST contain audio VAELoader node 96");
    assert_eq!(graph["97"]["class_type"], "MiniMaxH3AddGuide", "silent WAV segment graph MUST contain voice guide node 97");

    // 4. Two-part mid-pin trim validation (rejects negative cut!)
    assert_eq!(plan_two_part_mid_pin_trims(124, 90, 180).unwrap(), [(33, 124), (1, 90)]);
    assert!(plan_two_part_mid_pin_trims(56, 56, 120).is_err(), "negative cut must be refused");
}

#[test]
fn segmented_plan_partial_reuse_stitch_frame_verification_and_full_provenance_registration() {
    let ws = temp_ws("stitch_reg");
    create_gen09_sample_project(&ws).unwrap();
    let (mut proj, hist) = v4_workflow::load_v4_workspace(&ws).unwrap();
    // Target 95 frames = part A (56f, cut front 16 -> keep 40f) + part B (56f, cut front 1 -> keep 55f)
    proj.shot_mut(SAMPLE_SHOT1_ID).unwrap().duration_frames = 95;
    v4_workflow::save_v4_workspace_pair(&ws, &proj, &hist).unwrap();
    let orig_approved = proj.shot(SAMPLE_SHOT1_ID).unwrap().approved_take_id.clone();

    let ffmpeg = find_ffmpeg_bin().unwrap();
    fs::create_dir_all(ws.join("parts")).unwrap();
    fs::create_dir_all(ws.join("pose")).unwrap();
    write_rgb_png(&ws.join("pose/first.png"), &RgbFrame::filled(64, 36, [10, 20, 30])).unwrap();
    write_rgb_png(&ws.join("pose/mid.png"), &RgbFrame::filled(64, 36, [40, 50, 60])).unwrap();
    write_rgb_png(&ws.join("pose/end.png"), &RgbFrame::filled(64, 36, [70, 80, 90])).unwrap();

    // Pre-existing OLD part A & part B (exact 56f H3 parts matching render_frames=56)
    let old_a = ws.join("parts/old_11_a.mp4");
    let part_b = ws.join("parts/new_22_b.mp4");
    for (p, col) in [(&old_a, "red"), (&part_b, "blue")] {
        let st = Command::new(&ffmpeg)
            .args(["-y", "-v", "error", "-f", "lavfi", "-i", &format!("color=c={col}:s=160x96:r=24"), "-frames:v", "56", "-c:v", "libx264", "-pix_fmt", "yuv420p"])
            .arg(p)
            .status()
            .expect("ffmpeg 56f");
        assert!(st.success());
    }

    let [(a_start, a_end), (b_start, b_end)] = plan_two_part_mid_pin_trims(56, 56, 95).unwrap();
    assert_eq!((a_start, a_end, b_start, b_end), (16, 56, 1, 56));

    let plan = SegmentedFilmPlan {
        shot_id: SAMPLE_SHOT1_ID.to_string(),
        target_frames: 95,
        fps: 24,
        segments: vec![
            SegmentSpec {
                label: "a".to_string(),
                prompt: "Part A moves to middle pose.".to_string(),
                seed: 11,
                render_frames: 56,
                steps: 4,
                width: 672,
                height: 384,
                first_image: Some(SegmentFirstImage::File { path: "pose/first.png".into() }),
                last_image: Some("pose/mid.png".into()),
                ref_images: vec!["pose/first.png".into()],
                guide_video: None,
                guide_slice: None,
                rain_guide_prompt: false,
                voice: SegmentVoice::GenerateSilenceWav { out_path: "work/quiet_56.wav".into(), extra_frames: 0 },
                trim_start: a_start,
                trim_end: a_end,
                part_video: "parts/new_22_a.mp4".into(),
                reuse_from_video: Some("parts/old_11_a.mp4".into()),
            },
            SegmentSpec {
                label: "b".to_string(),
                prompt: "Part B finishes from middle pose to end.".to_string(),
                seed: 22,
                render_frames: 56,
                steps: 4,
                width: 672,
                height: 384,
                first_image: Some(SegmentFirstImage::File { path: "pose/mid.png".into() }),
                last_image: Some("pose/end.png".into()),
                ref_images: vec!["pose/mid.png".into()],
                guide_video: None,
                guide_slice: None,
                rain_guide_prompt: false,
                voice: SegmentVoice::GenerateSilenceWav { out_path: "work/quiet_56.wav".into(), extra_frames: 0 },
                trim_start: b_start,
                trim_end: b_end,
                part_video: "parts/new_22_b.mp4".into(),
                reuse_from_video: None,
            },
        ],
    };

    // 1. emit-jobs reuses old_11_a -> parts/new_22_a.mp4 (0 jobs emitted since part_b also exists)
    let jobs = build_segmented_film_jobs(&ws, &plan, true).unwrap();
    assert!(jobs.is_empty(), "reused part A + existing part B should emit 0 jobs: {jobs:?}");
    assert!(ws.join("parts/new_22_a.mp4").is_file(), "OLD:SEED reuse must populate new_22_a.mp4");

    // Remove part_b briefly to verify emit-jobs emits ONLY part B with silent WAV generated!
    let part_b_bytes = fs::read(&part_b).unwrap();
    fs::remove_file(&part_b).unwrap();
    let jobs_only_b = build_segmented_film_jobs(&ws, &plan, true).unwrap();
    assert_eq!(jobs_only_b.len(), 1);
    assert_eq!(jobs_only_b[0].out, "parts/new_22_b.mp4");
    assert!(ws.join("work/quiet_56.wav").is_file(), "silent WAV must be generated");
    assert!(jobs_only_b[0].args["voice"].as_str().unwrap().ends_with("quiet_56.wav"));
    fs::write(&part_b, &part_b_bytes).unwrap();

    // 2. Stitch + register via CLI `vcue assemble-segments --mode stitch`
    let plan_path = ws.join("plan.json");
    fs::write(&plan_path, serde_json::to_string_pretty(&plan).unwrap()).unwrap();
    let ws_s = ws.display().to_string();
    let stitch_out = invoke_cli(&[
        "assemble-segments",
        "--root",
        &ws_s,
        "--mode",
        "stitch",
        "--plan",
        "plan.json",
        "--out",
        "stitched/final_22.mp4",
        "--shot",
        SAMPLE_SHOT1_ID,
    ]);
    assert!(stitch_out.ok, "stitch CLI failed: {}", stitch_out.human_text);
    assert_eq!(stitch_out.data["stitched"]["frame_count"], json!(95));
    assert_eq!(stitch_out.data["stitched"]["seam_frames"], json!([40]));
    assert_eq!(stitch_out.data["registered"]["approved_take_id_unchanged"], json!(true));

    // Verify full multi-segment provenance recorded in Take.recipe AND provenance JSON!
    let (proj_after, _) = v4_workflow::load_v4_workspace(&ws).unwrap();
    assert_eq!(proj_after.shot(SAMPLE_SHOT1_ID).unwrap().approved_take_id, orig_approved);
    let take_id = stitch_out.data["registered"]["take_id"].as_str().unwrap();
    let take = proj_after.take(take_id).expect("registered take");
    let recipe = take.recipe.as_ref().expect("recipe recorded");
    assert_eq!(recipe.engine, "comfyui:minimax_h3_segmented");
    assert!(recipe.prompt.contains("Part A moves to middle pose.") && recipe.prompt.contains("seed=11") && recipe.prompt.contains("trim=16..56"));
    assert!(recipe.prompt.contains("Part B finishes from middle pose to end.") && recipe.prompt.contains("seed=22") && recipe.prompt.contains("trim=1..56"));
    let roles: Vec<&str> = recipe.role_inputs.iter().map(|r| r.role.as_str()).collect();
    assert!(roles.contains(&"seg:a:video:trim=16..56"));
    assert!(roles.contains(&"seg:b:video:trim=1..56"));
    assert!(roles.contains(&"seg:a:first") && roles.contains(&"seg:b:last") && roles.contains(&"seg:b:voice"));

    // Verify sequential frame extraction helper (`talk.py` handoff)
    let extracted_png = ws.join("parts/handoff_last.png");
    extract_segment_frame_png(&old_a, 55, &extracted_png).unwrap();
    assert!(extracted_png.is_file());
}

fn read_frame_rgb(scratch: &Path, mp4: &Path, idx: u32, tag: &str) -> RgbFrame {
    let png = scratch.join(format!("cmp_{tag}_{idx}.png"));
    extract_segment_frame_png(mp4, idx, &png).unwrap();
    read_rgb_png(&png).unwrap()
}

fn extract_embedded_prompt_from_mp4(mp4: &Path) -> Option<Value> {
    let out = Command::new("ffprobe")
        .args(["-v", "error", "-show_entries", "format_tags=prompt", "-of", "default=nw=1:nk=1"])
        .arg(mp4)
        .output()
        .ok()?;
    if !out.status.success() {
        return None;
    }
    let s = String::from_utf8_lossy(&out.stdout).trim().to_string();
    serde_json::from_str::<Value>(&s).ok()
}

/// Env-var-gated acceptance criterion 5 verification against EXISTING read-only Chapter 9 segment
/// files (`VCUE_GEN09_COMPARE_DIR=.../00012_gen09_draft`):
/// 1. Re-stitches existing `talk/a4.02a/52_{l,a,b}.mp4` and compares frame count & seam frames
///    against `talk/a4.02a/52.mp4` (`talk.py` output).
/// 2. Re-stitches existing `films_try/r3/part/gen09.a2.03b_44_{a,b}.mp4` and compares frame count
///    & seam frames against `films_try/r3/gen09.a2.03b_44.mp4` (`myparts.py` + `rain2.py` output).
/// 3. Verifies `jobs/g2_rg3.json` graphs for `gen09.a2.03b_44_a.mp4` and `_44_b.mp4` match
///    `build_film_graph` AND include audio node `97` (for silent WAV) AND rain guide prompt line.
#[test]
fn compare_real_gen09_talk_parts_and_rain_guide_when_env_set() {
    let Ok(dir_str) = std::env::var("VCUE_GEN09_COMPARE_DIR") else {
        return;
    };
    let cmp_dir = PathBuf::from(dir_str);
    assert!(cmp_dir.is_dir(), "VCUE_GEN09_COMPARE_DIR missing: {}", cmp_dir.display());
    let ffmpeg = find_ffmpeg_bin().unwrap();
    let ws = temp_ws("real_compare");

    // 1. talk.py re-stitch comparison: talk/a5.05/60_{l,a,b}.mp4 vs talk/a5.05/60.mp4
    let talk_ref = cmp_dir.join("talk/a5.05/60.mp4");
    let talk_voice = cmp_dir.join("voice/a5.05.wav");
    if talk_ref.is_file() && talk_voice.is_file() {
        let ref_info = probe_video_info(&ffmpeg, &talk_ref).unwrap();
        let span = detect_speech_frame_span(&talk_voice, 24, 0.01).unwrap().unwrap();
        let bounds = plan_talk_segment_bounds(ref_info.frame_count, &span, None).unwrap();
        eprintln!("talk a5.05/60: ref={}f span={span:?} bounds={bounds:?}", ref_info.frame_count);
        let segs: Vec<SegmentSpec> = bounds
            .iter()
            .map(|b| SegmentSpec {
                label: b.label.clone(),
                prompt: format!("talk segment {}", b.label),
                seed: 60,
                render_frames: b.render_frames,
                steps: 4,
                width: 672,
                height: 384,
                first_image: None,
                last_image: None,
                ref_images: vec![],
                guide_video: None,
                guide_slice: None,
                rain_guide_prompt: false,
                voice: SegmentVoice::None,
                trim_start: b.trim_start,
                trim_end: b.trim_end,
                part_video: cmp_dir.join(format!("talk/a5.05/60_{}.mp4", b.label)).display().to_string(),
                reuse_from_video: None,
            })
            .collect();
        let plan = SegmentedFilmPlan {
            shot_id: "a5.05".into(),
            target_frames: ref_info.frame_count,
            fps: 24,
            segments: segs,
        };
        let out_mp4 = ws.join("talk_a5_05_60.mp4");
        let rep = stitch_segmented_film(&ws, &plan, &out_mp4, false).unwrap();
        assert_eq!(rep.frame_count, ref_info.frame_count, "talk.py frame count must match exactly");
        for &seam in &rep.seam_frames {
            for idx in [seam.saturating_sub(1), seam] {
                let a = read_frame_rgb(&ws, &talk_ref, idx, "talk_ref");
                let b = read_frame_rgb(&ws, &out_mp4, idx, "talk_out");
                let psnr = compute_psnr_db(&a, &b).unwrap();
                eprintln!("talk a5.05/60 seam frame {idx}: PSNR={psnr:.2} dB");
                assert!(psnr >= 38.0, "talk.py seam frame {idx} PSNR too low: {psnr:.2} dB");
            }
        }
    }

    // 2. parts.py / rain2.py re-stitch comparison: gen09.a2.03b_44_{a,b}.mp4 vs gen09.a2.03b_44.mp4
    let parts_ref = cmp_dir.join("films_try/r3/gen09.a2.03b_44.mp4");
    let part_a = cmp_dir.join("films_try/r3/part/gen09.a2.03b_44_a.mp4");
    let part_b = cmp_dir.join("films_try/r3/part/gen09.a2.03b_44_b.mp4");
    if parts_ref.is_file() && part_a.is_file() && part_b.is_file() {
        let ref_info = probe_video_info(&ffmpeg, &parts_ref).unwrap();
        let a_info = probe_video_info(&ffmpeg, &part_a).unwrap();
        let b_info = probe_video_info(&ffmpeg, &part_b).unwrap();
        let [(a_s, a_e), (b_s, b_e)] =
            plan_two_part_mid_pin_trims(a_info.frame_count, b_info.frame_count, ref_info.frame_count).unwrap();
        let plan = SegmentedFilmPlan {
            shot_id: "a2.03b".into(),
            target_frames: ref_info.frame_count,
            fps: 24,
            segments: vec![
                SegmentSpec {
                    label: "a".into(), prompt: "a".into(), seed: 44, render_frames: a_info.frame_count,
                    steps: 4, width: 672, height: 384, first_image: None, last_image: None,
                    ref_images: vec![], guide_video: None, guide_slice: None, rain_guide_prompt: false, voice: SegmentVoice::None,
                    trim_start: a_s, trim_end: a_e, part_video: part_a.display().to_string(),
                    reuse_from_video: None,
                },
                SegmentSpec {
                    label: "b".into(), prompt: "b".into(), seed: 44, render_frames: b_info.frame_count,
                    steps: 4, width: 672, height: 384, first_image: None, last_image: None,
                    ref_images: vec![], guide_video: None, guide_slice: None, rain_guide_prompt: false, voice: SegmentVoice::None,
                    trim_start: b_s, trim_end: b_e, part_video: part_b.display().to_string(),
                    reuse_from_video: None,
                },
            ],
        };
        let out_mp4 = ws.join("parts_a2_03b_44.mp4");
        let rep = stitch_segmented_film(&ws, &plan, &out_mp4, false).unwrap();
        assert_eq!(rep.frame_count, ref_info.frame_count, "parts.py frame count must match exactly");
        for &seam in &rep.seam_frames {
            for idx in [seam.saturating_sub(1), seam] {
                let a = read_frame_rgb(&ws, &parts_ref, idx, "parts_ref");
                let b = read_frame_rgb(&ws, &out_mp4, idx, "parts_out");
                let psnr = compute_psnr_db(&a, &b).unwrap();
                assert!(psnr >= 38.0, "parts.py seam frame {idx} PSNR too low: {psnr:.2} dB");
            }
        }
    }

    // 3. jobs/g2_rg3.json rain-guide + silent-WAV graph comparison against embedded MP4 graphs
    let rg3_path = cmp_dir.join("jobs/g2_rg3.json");
    if rg3_path.is_file() {
        let jobs: Vec<Value> = serde_json::from_str(&fs::read_to_string(&rg3_path).unwrap()).unwrap();
        let mut matched = 0usize;
        for j in &jobs {
            let out_rel = j["out"].as_str().unwrap_or("");
            if !out_rel.contains("gen09.a2.03b_44_") {
                continue;
            }
            let mp4 = cmp_dir.join(out_rel);
            let Some(embedded) = extract_embedded_prompt_from_mp4(&mp4) else {
                continue;
            };
            let a = &j["args"];
            let prompt = a["prompt"].as_str().unwrap();
            assert!(prompt.contains(RAIN_GUIDE_PROMPT_LINE), "g2_rg3 prompt missing rain guide line");
            let spec = FilmGraphSpec {
                prompt: prompt.to_string(),
                seed: a["seed"].as_u64().unwrap(),
                width: a["w"].as_u64().unwrap() as u32,
                height: a["h"].as_u64().unwrap() as u32,
                frames: a["n"].as_u64().unwrap() as u32,
                steps: a.get("steps").and_then(Value::as_u64).unwrap_or(4) as u32,
                first_image: a.get("first").and_then(Value::as_str).map(|_| "first.png".into()),
                last_image: a.get("last").and_then(Value::as_str).map(|_| "last.png".into()),
                guide_video: a.get("guide").and_then(Value::as_str).map(|_| "guide.mp4".into()),
                ref_images: a["refs"].as_array().unwrap().iter().enumerate().map(|(i, _)| format!("r{i}.png")).collect(),
                voice_audio: a.get("voice").and_then(Value::as_str).map(|_| "quiet.wav".into()),
                filename_prefix: "cmp".into(),
            };
            let built = build_film_graph(&spec).unwrap();
            assert!(built.get("97").is_some(), "silent WAV rain-guide segment must include voice node 97");
            assert_eq!(
                normalize_graph_for_comparison(&built),
                normalize_graph_for_comparison(&embedded),
                "graph mismatch for {out_rel}"
            );
            matched += 1;
        }
        assert_eq!(matched, 2, "must compare both gen09.a2.03b_44_a.mp4 and _44_b.mp4");
    }
}
