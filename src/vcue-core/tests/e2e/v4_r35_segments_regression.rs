//! R35 Order 4 regression tests covering all 2 P1s and 4 P2s:
//! - P1-1: Existing `SliceSpeechWav` and `guide_slice` files are verified against requested slice
//!         content & length (refusing stale slices, 9s silence, or 73f guides for 56f segments),
//!         and conflicting write paths within a plan (silence vs speech, etc.) are refused.
//! - P1-2: Reused (`reuse_from_video`) and pre-existing `part_video` segments prepare missing
//!         side files / tolerate missing reused inputs honestly, and `ready_to_stitch` matches
//!         `stitch`'s exact preflight checks.
//! - P2-1: Regenerating an earlier segment with a different visual/seed causes `stitch` (and
//!         `emit-jobs` `ready_to_stitch`) to reject stale downstream handoff seams and name the
//!         stale segment chain to re-render.
//! - P2-2: `extracted_png` never overwrites an existing image whose pixels differ (`pics/mine.png`).
//! - P2-3: Duplicate path checks normalize `./parts/a.mp4` and `parts/a.mp4` to the same path.
//! - P2-4: `detect-speech` reports `slice_start_frame`, `last_loud_frame`, and per-segment
//!         guide `start_frame`.

use serde_json::json;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicUsize, Ordering};
use vcue_audio::{write_wav_file, WavAudio, WavFormat};
use vcue_core::v4_sample::create_gen09_sample_project;
use vcue_core::*;
use vcue_model::sha256_file;

fn temp_ws(tag: &str) -> PathBuf {
    static N: AtomicUsize = AtomicUsize::new(1);
    let d = crate::base_temp_dir().join(format!(
        "vcue_r35_{tag}_{}_{}",
        std::process::id(),
        N.fetch_add(1, Ordering::SeqCst)
    ));
    let _ = fs::remove_dir_all(&d);
    fs::create_dir_all(&d).unwrap();
    d
}

fn gen_solid_mp4(path: &Path, color: &str, frames: u32) {
    if let Some(p) = path.parent() {
        fs::create_dir_all(p).unwrap();
    }
    let st = Command::new("ffmpeg")
        .args([
            "-y", "-v", "error", "-f", "lavfi",
            "-i", &format!("color=c={color}:s=128x96:r=24"),
            "-frames:v", &frames.to_string(),
            "-c:v", "libx264", "-pix_fmt", "yuv420p",
        ])
        .arg(path)
        .status()
        .expect("run ffmpeg");
    assert!(st.success(), "ffmpeg failed for {}", path.display());
}

fn gen_solid_png(path: &Path, color: &str) {
    if let Some(p) = path.parent() {
        fs::create_dir_all(p).unwrap();
    }
    let st = Command::new("ffmpeg")
        .args([
            "-y", "-v", "error", "-f", "lavfi",
            "-i", &format!("color=c={color}:s=128x96:r=24"),
            "-frames:v", "1",
        ])
        .arg(path)
        .status()
        .expect("run ffmpeg png");
    assert!(st.success(), "ffmpeg png failed");
}

fn gen_speech_wav(path: &Path, total_frames: u32, loud_start: u32, loud_end: u32) {
    let sr = 48_000usize;
    let spf = sr / 24;
    let total_samples = (total_frames as usize) * spf;
    let mut samples = vec![0.0f32; total_samples];
    for f in loud_start..=loud_end.min(total_frames.saturating_sub(1)) {
        for i in 0..spf {
            let idx = (f as usize) * spf + i;
            let t = (idx as f32) / (sr as f32);
            samples[idx] = 0.4 * (2.0 * std::f32::consts::PI * 440.0 * t).sin();
        }
    }
    if let Some(p) = path.parent() {
        fs::create_dir_all(p).unwrap();
    }
    write_wav_file(
        path,
        &WavAudio {
            sample_rate: sr as u32,
            channels: 1,
            samples,
        },
        WavFormat::Pcm16,
    )
    .expect("write speech wav");
}

fn base_seg(label: &str, render_frames: u32, trim_start: u32, trim_end: u32, part: &str, first: Option<SegmentFirstImage>, voice: SegmentVoice) -> SegmentSpec {
    SegmentSpec {
        label: label.to_string(),
        prompt: format!("summary:\nscene {label}"),
        seed: 7,
        render_frames,
        steps: 4,
        width: 128,
        height: 96,
        first_image: first,
        last_image: None,
        ref_images: Vec::new(),
        guide_video: None,
        guide_slice: None,
        rain_guide_prompt: false,
        voice,
        trim_start,
        trim_end,
        part_video: part.to_string(),
        reuse_from_video: None,
    }
}

#[test]
fn r35_p1_1_and_p2_2_and_p2_3_stale_side_files_conflicts_and_existing_png_protection() {
    let ws = temp_ws("p1_1");
    let first_png = ws.join("inputs/first.png");
    gen_solid_png(&first_png, "blue");
    let voice_src = ws.join("inputs/speech.wav");
    gen_speech_wav(&voice_src, 120, 12, 65);
    let guide_src = ws.join("inputs/guide73.mp4");
    gen_solid_mp4(&guide_src, "green", 73);

    // 1. SliceSpeechWav: create [18..60], then changing slice to [0..30] on same out_path MUST fail!
    let mut plan = SegmentedFilmPlan {
        shot_id: "s1".to_string(),
        target_frames: 56,
        fps: 24,
        segments: vec![base_seg(
            "a",
            56,
            0,
            56,
            "parts/a.mp4",
            Some(SegmentFirstImage::File { path: "inputs/first.png".into() }),
            SegmentVoice::SliceSpeechWav {
                src_path: "inputs/speech.wav".into(),
                out_path: "work/sp.wav".into(),
                slice_start_frame: 18,
                last_loud_frame: 60,
                fade_out_ms: 20,
            },
        )],
    };
    let rep1 = plan_and_emit_segmented_film_jobs(&ws, &plan, true).expect("initial speech slice");
    assert_eq!(rep1.jobs.len(), 1);
    assert!(ws.join("work/sp.wav").is_file());

    // Change slice window on same out_path -> MUST refuse!
    plan.segments[0].voice = SegmentVoice::SliceSpeechWav {
        src_path: "inputs/speech.wav".into(),
        out_path: "work/sp.wav".into(),
        slice_start_frame: 0,
        last_loud_frame: 30,
        fade_out_ms: 20,
    };
    let err_stale_speech = plan_and_emit_segmented_film_jobs(&ws, &plan, true)
        .expect_err("stale speech slice on same out_path must be refused");
    assert!(err_stale_speech.contains("does not match requested slice"));

    // Replace sp.wav with 9-second silence -> MUST refuse!
    write_silent_wav(&ws.join("work/sp.wav"), 216, 0, 24).unwrap();
    let err_9s = plan_and_emit_segmented_film_jobs(&ws, &plan, true)
        .expect_err("9s silent file at speech slice path must be refused");
    assert!(err_9s.contains("does not match requested slice"));

    // 2. guide_slice: create 56f slice, then put 73f guide there -> MUST refuse!
    plan.segments[0].voice = SegmentVoice::None;
    plan.segments[0].guide_slice = Some(SegmentGuideSlice {
        src_video: "inputs/guide73.mp4".into(),
        start_frame: 3,
        out_path: "work/g.mp4".into(),
    });
    plan_and_emit_segmented_film_jobs(&ws, &plan, true).expect("valid 56f guide slice");
    fs::copy(&guide_src, ws.join("work/g.mp4")).unwrap();
    let err_73 = plan_and_emit_segmented_film_jobs(&ws, &plan, true)
        .expect_err("73f file at 56f guide_slice path must be refused");
    assert!(err_73.contains("73 frames"));

    // 3. Shared write path between silence WAV and speech WAV -> MUST refuse!
    let conflict_plan = SegmentedFilmPlan {
        shot_id: "s1".to_string(),
        target_frames: 111,
        fps: 24,
        segments: vec![
            base_seg(
                "a",
                56,
                0,
                56,
                "parts/a.mp4",
                Some(SegmentFirstImage::File { path: "inputs/first.png".into() }),
                SegmentVoice::GenerateSilenceWav { out_path: "work/shared.wav".into(), extra_frames: 0 },
            ),
            base_seg(
                "b",
                56,
                1,
                56,
                "parts/b.mp4",
                Some(SegmentFirstImage::File { path: "inputs/first.png".into() }),
                SegmentVoice::SliceSpeechWav {
                    src_path: "inputs/speech.wav".into(),
                    out_path: "work/shared.wav".into(),
                    slice_start_frame: 10,
                    last_loud_frame: 40,
                    fade_out_ms: 20,
                },
            ),
        ],
    };
    let err_col = plan_and_emit_segmented_film_jobs(&ws, &conflict_plan, true)
        .expect_err("silence and speech sharing out_path must be refused");
    assert!(err_col.contains("collision"));

    // 4. P2-3: `parts/a.mp4` vs `./parts/a.mp4` MUST be detected as duplicate!
    let dup_plan = SegmentedFilmPlan {
        shot_id: "s1".to_string(),
        target_frames: 111,
        fps: 24,
        segments: vec![
            base_seg("a", 56, 0, 56, "parts/a.mp4", Some(SegmentFirstImage::File { path: "inputs/first.png".into() }), SegmentVoice::None),
            base_seg("b", 56, 1, 56, "./parts/a.mp4", Some(SegmentFirstImage::File { path: "inputs/first.png".into() }), SegmentVoice::None),
        ],
    };
    let err_dup = dup_plan.validate().expect_err("./parts/a.mp4 must duplicate parts/a.mp4");
    assert!(err_dup.contains("duplicates part_video"));

    // 5. P2-2: `extracted_png` MUST refuse to overwrite an existing different image!
    let mine_png = ws.join("pics/mine.png");
    gen_solid_png(&mine_png, "yellow");
    let before_sha = sha256_file(&mine_png).unwrap();
    gen_solid_mp4(&ws.join("parts/a.mp4"), "red", 56);
    let overwrite_plan = SegmentedFilmPlan {
        shot_id: "s1".to_string(),
        target_frames: 111,
        fps: 24,
        segments: vec![
            base_seg("a", 56, 0, 56, "parts/a.mp4", Some(SegmentFirstImage::File { path: "inputs/first.png".into() }), SegmentVoice::None),
            base_seg(
                "b",
                56,
                1,
                56,
                "parts/b.mp4",
                Some(SegmentFirstImage::FromPreviousSegmentLastUsedFrame { extracted_png: "pics/mine.png".into() }),
                SegmentVoice::None,
            ),
        ],
    };
    let err_ow = plan_and_emit_segmented_film_jobs(&ws, &overwrite_plan, true)
        .expect_err("extracted_png must not overwrite existing different pics/mine.png");
    assert!(err_ow.contains("refusing to overwrite"));
    assert_eq!(sha256_file(&mine_png).unwrap(), before_sha, "pics/mine.png must remain untouched");

    let _ = fs::remove_dir_all(&ws);
}

#[test]
fn r35_p1_2_and_p2_1_reused_segments_stitch_cleanly_and_stale_seam_handoff_is_refused() {
    let ws = temp_ws("p1_2_p2_1");
    create_gen09_sample_project(&ws).unwrap();
    let first_png = ws.join("inputs/first.png");
    gen_solid_png(&first_png, "blue");
    let old_a = ws.join("old/a.mp4");
    let old_b = ws.join("old/b.mp4");
    gen_solid_mp4(&old_a, "red", 56);
    gen_solid_mp4(&old_b, "red", 56);

    // 1. P1-2: Reused segments with silence WAV + handoff PNG MUST prepare missing side files
    //    and report `ready_to_stitch: true` ONLY when `stitch` actually passes!
    let mut seg_a = base_seg(
        "a",
        56,
        0,
        56,
        "parts/a.mp4",
        Some(SegmentFirstImage::File { path: "inputs/first.png".into() }),
        SegmentVoice::GenerateSilenceWav { out_path: "work/qa.wav".into(), extra_frames: 0 },
    );
    seg_a.reuse_from_video = Some("old/a.mp4".into());
    let mut seg_b = base_seg(
        "b",
        56,
        1,
        56,
        "parts/b.mp4",
        Some(SegmentFirstImage::FromPreviousSegmentLastUsedFrame { extracted_png: "work/h.png".into() }),
        SegmentVoice::None,
    );
    seg_b.reuse_from_video = Some("old/b.mp4".into());
    let plan = SegmentedFilmPlan {
        shot_id: "s1".to_string(),
        target_frames: 111,
        fps: 24,
        segments: vec![seg_a, seg_b],
    };

    let em = plan_and_emit_segmented_film_jobs(&ws, &plan, true).expect("emit reused");
    assert!(em.ready_to_stitch, "reused plan should be ready_to_stitch: {}", em.next_step);
    assert!(ws.join("work/qa.wav").is_file(), "reused segment silence WAV should be prepared");
    assert!(ws.join("work/h.png").is_file(), "reused segment handoff PNG should be prepared");
    let st = stitch_segmented_film(&ws, &plan, &ws.join("out1.mp4"), false).expect("stitch reused");
    assert_eq!(st.frame_count, 111);

    // 2. Also verify already-standing parts (no reuse_from_video) where qa.wav was removed:
    //    emit-jobs restores qa.wav and stitch succeeds!
    fs::remove_file(ws.join("work/qa.wav")).unwrap();
    let mut plan_no_reuse = plan.clone();
    plan_no_reuse.segments[0].reuse_from_video = None;
    plan_no_reuse.segments[1].reuse_from_video = None;
    let em2 = plan_and_emit_segmented_film_jobs(&ws, &plan_no_reuse, true).expect("emit standing");
    assert!(em2.ready_to_stitch);
    let st2 = stitch_segmented_film(&ws, &plan_no_reuse, &ws.join("out2.mp4"), false).expect("stitch standing");
    assert_eq!(st2.frame_count, 111);

    // 3. P2-1: Replace parts/a.mp4 with a DIFFERENT color (simulating re-rendered earlier segment
    //    while work/h.png and parts/b.mp4 remain from the old `a`):
    //    BOTH `emit-jobs` (`ready_to_stitch: false`) and `stitch` MUST refuse and name `b`!
    gen_solid_mp4(&ws.join("parts/a.mp4"), "green", 56);
    let em_stale = plan_and_emit_segmented_film_jobs(&ws, &plan_no_reuse, true).expect("emit stale check");
    assert!(
        !em_stale.ready_to_stitch,
        "emit-jobs must report ready_to_stitch=false when seam handoff is stale"
    );
    let err_seam = stitch_segmented_film(&ws, &plan_no_reuse, &ws.join("out3.mp4"), false)
        .expect_err("stitch must refuse stale seam handoff");
    assert!(err_seam.contains("stale seam handoff") && err_seam.contains("b"), "got: {err_seam}");

    let _ = fs::remove_dir_all(&ws);
}

#[test]
fn r35_p2_4_detect_speech_outputs_slice_start_last_loud_and_guide_start_frames() {
    let ws = temp_ws("p2_4");
    let wav = ws.join("voice.wav");
    // Loud speech at frames [13..50] inside a 226-frame shot -> start=11, lead_a=1 -> slice_start_frame=10!
    gen_speech_wav(&wav, 226, 13, 50);

    let opts = DispatchOptions {
        root: Some(ws.clone()),
        dry_run: false,
        json: true,
    };
    let out = dispatch(
        "assemble-segments",
        &json!({ "mode": "detect-speech", "voice": "voice.wav", "frames": 226 }),
        &opts,
    );
    assert!(out.ok, "detect-speech failed: {}", out.human_text);
    assert_eq!(out.data["slice_start_frame"].as_u64(), Some(10));
    assert_eq!(out.data["last_loud_frame"].as_u64(), Some(50));

    let segs = out.data["segments"].as_array().expect("segments array");
    assert!(segs.len() >= 3);
    assert_eq!(segs[0]["label"].as_str(), Some("l"));
    assert_eq!(segs[0]["start_frame"].as_u64(), Some(0));
    assert_eq!(segs[1]["label"].as_str(), Some("a"));
    assert_eq!(segs[1]["start_frame"].as_u64(), Some(10));
    let b_tstart = segs[2]["timeline_start"].as_u64().unwrap();
    let b_lead = segs[2]["lead_overlap"].as_u64().unwrap();
    assert_eq!(segs[2]["start_frame"].as_u64(), Some(b_tstart - b_lead));

    let _ = fs::remove_dir_all(&ws);
}
