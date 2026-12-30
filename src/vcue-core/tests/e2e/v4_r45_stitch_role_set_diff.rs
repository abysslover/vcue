//! R45 Order 4 P1 (`t11`): bidirectional role-set verification between current plan inputs
//! and embedded ComfyUI MP4 graph inputs in `stitch`:
//! 1. Removing voice (`voice: none`) on a normal segment -> refused as stale.
//! 2. Removing 1 of 2 `ref_images` on a normal segment -> refused as stale.
//! 3. Removing all `ref_images` on a normal segment -> refused as stale.
//! 4. Adding `last_image` on a normal segment -> refused as stale.
//! 5. Removing voice on a `reuse_from_video` segment -> succeeds with `metadata_verified: false`
//!    and an explicit note naming `'voice'`.

use serde_json::{json, Value};
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicU64, Ordering};
use vcue_audio::{write_wav_file, WavAudio, WavFormat};
use vcue_core::{create_gen09_sample_project, dispatch, DispatchOptions};
use vcue_model::sha256_file;

static SEQ: AtomicU64 = AtomicU64::new(1);

fn temp_dir(tag: &str) -> PathBuf {
    let n = SEQ.fetch_add(1, Ordering::Relaxed);
    let d = crate::base_temp_dir().join(format!(
        "vcue_r45_stitch_roles_{tag}_{}_{}",
        std::process::id(),
        n
    ));
    let _ = fs::remove_dir_all(&d);
    fs::create_dir_all(&d).expect("mkdir");
    d
}

fn write_png(path: &Path, hex_color: &str) {
    if let Some(p) = path.parent() {
        fs::create_dir_all(p).expect("mkdir png");
    }
    let st = Command::new("ffmpeg")
        .args([
            "-v",
            "error",
            "-y",
            "-f",
            "lavfi",
            "-i",
            &format!("color=c={hex_color}:s=64x64:d=0.1"),
            "-frames:v",
            "1",
            &path.to_string_lossy(),
        ])
        .status()
        .expect("run ffmpeg png");
    assert!(st.success(), "ffmpeg png failed");
}

fn write_wav(path: &Path, secs: f32) {
    if let Some(p) = path.parent() {
        fs::create_dir_all(p).expect("mkdir wav");
    }
    let sr = 24_000usize;
    let n = (sr as f32 * secs) as usize;
    let samples: Vec<f32> = (0..n)
        .map(|i| 0.2 * (2.0 * std::f32::consts::PI * 330.0 * (i as f32 / sr as f32)).sin())
        .collect();
    write_wav_file(
        path,
        &WavAudio {
            sample_rate: sr as u32,
            channels: 1,
            samples,
        },
        WavFormat::Pcm16,
    )
    .expect("write wav");
}

fn mg_name(path: &Path, ext: &str) -> String {
    let sha = sha256_file(path).expect("sha256");
    format!("mg_{}.{ext}", &sha[..20])
}

fn render_mp4_with_prompt(path: &Path, frames: u32, prompt_graph: &Value) {
    if let Some(p) = path.parent() {
        fs::create_dir_all(p).expect("mkdir mp4");
    }
    let status = Command::new("ffmpeg")
        .args([
            "-v",
            "error",
            "-y",
            "-f",
            "lavfi",
            "-i",
            "color=c=#336699:s=64x64:r=24",
            "-frames:v",
            &frames.to_string(),
            "-c:v",
            "libx264",
            "-pix_fmt",
            "yuv420p",
            "-movflags",
            "use_metadata_tags",
            "-metadata",
            &format!("prompt={prompt_graph}"),
            &path.to_string_lossy(),
        ])
        .status()
        .expect("run ffmpeg");
    assert!(status.success(), "ffmpeg render failed");
}

#[test]
fn r45_stitch_bidirectional_role_set_check_rejects_added_or_removed_inputs_and_flags_reused() {
    let ws = temp_dir("roles");
    create_gen09_sample_project(&ws).expect("create sample");

    let f1 = ws.join("inputs/first.png");
    let r0 = ws.join("inputs/ref0.png");
    let r1 = ws.join("inputs/ref1.png");
    let last_extra = ws.join("inputs/last_extra.png");
    let wav = ws.join("inputs/voice.wav");
    write_png(&f1, "#c82828");
    write_png(&r0, "#28c828");
    write_png(&r1, "#2828c8");
    write_png(&last_extra, "#dcdc28");
    write_wav(&wav, 2.5);

    let f1_mg = mg_name(&f1, "png");
    let r0_mg = mg_name(&r0, "png");
    let r1_mg = mg_name(&r1, "png");
    let wav_mg = mg_name(&wav, "wav");

    let graph_full = json!({
        "50": {"class_type": "LoadImage", "inputs": {"image": f1_mg}},
        "60": {"class_type": "LoadImage", "inputs": {"image": r0_mg}},
        "61": {"class_type": "LoadImage", "inputs": {"image": r1_mg}},
        "95": {"class_type": "LoadAudio", "inputs": {"audio": wav_mg}},
        "7": {
            "class_type": "MiniMaxH3ReferenceToVideo",
            "inputs": {
                "prompt": "Role check seg.",
                "length": 56,
                "noise_seed": 7,
                "ref_images.ref_image_0": ["60", 0],
                "ref_images.ref_image_1": ["61", 0]
            }
        },
        "80": {"class_type": "MiniMaxH3AddGuide", "inputs": {"image": ["50", 0], "frame_idx": 0}},
        "97": {"class_type": "MiniMaxH3AddGuide", "inputs": {"audio": ["95", 0], "frame_idx": 0}}
    });

    let part_a = ws.join("parts/a.mp4");
    render_mp4_with_prompt(&part_a, 56, &graph_full);

    let opts = DispatchOptions {
        json: true,
        dry_run: false,
        root: Some(ws.clone()),
    };

    let run_stitch = |tag: &str, seg: Value| {
        let plan_path = ws.join(format!("plan_{tag}.json"));
        let out_rel = format!("out_{tag}.mp4");
        let plan = json!({
            "shot_id": "gen09.a1.01",
            "target_frames": 56,
            "fps": 24,
            "segments": [seg]
        });
        fs::write(&plan_path, serde_json::to_vec_pretty(&plan).unwrap()).unwrap();
        dispatch(
            "assemble-segments",
            &json!({
                "mode": "stitch",
                "plan": plan_path.to_string_lossy(),
                "out": out_rel
            }),
            &opts,
        )
    };

    let base_seg = || {
        json!({
            "label": "a",
            "prompt": "Role check seg.",
            "seed": 7,
            "render_frames": 56,
            "first_image": {"kind": "file", "path": "inputs/first.png"},
            "ref_images": ["inputs/ref0.png", "inputs/ref1.png"],
            "voice": {"kind": "file", "path": "inputs/voice.wav"},
            "trim_start": 0,
            "trim_end": 56,
            "part_video": "parts/a.mp4"
        })
    };

    let err_of = |o: &vcue_core::CommandOutcome| -> String {
        o.data
            .get("error")
            .and_then(Value::as_str)
            .unwrap_or(&o.human_text)
            .to_string()
    };

    // Baseline: exact role match succeeds with `metadata_verified: true`.
    let ok_base = run_stitch("base", base_seg());
    assert!(ok_base.ok, "baseline stitch must succeed: {}", err_of(&ok_base));
    assert_eq!(ok_base.data["stitched"]["provenance"]["segments"][0]["metadata_verified"], true);

    // 1. Voice removed (`voice: none`) -> refused as stale!
    let mut s_no_voice = base_seg();
    s_no_voice["voice"] = json!({"kind": "none"});
    let r_no_voice = run_stitch("no_voice", s_no_voice);
    assert!(!r_no_voice.ok, "removing voice must fail stitch");
    let e_nv = err_of(&r_no_voice);
    assert!(e_nv.contains("stale segment video") && e_nv.contains("voice"), "got: {e_nv}");

    // 2. One of two ref_images removed -> refused as stale!
    let mut s_one_ref = base_seg();
    s_one_ref["ref_images"] = json!(["inputs/ref0.png"]);
    let r_one_ref = run_stitch("one_ref", s_one_ref);
    assert!(!r_one_ref.ok, "removing 1 ref image must fail stitch");
    let e_1r = err_of(&r_one_ref);
    assert!(e_1r.contains("stale segment video") && e_1r.contains("ref:1"), "got: {e_1r}");

    // 3. All ref_images removed -> refused as stale!
    let mut s_no_refs = base_seg();
    s_no_refs["ref_images"] = json!([]);
    let r_no_refs = run_stitch("no_refs", s_no_refs);
    assert!(!r_no_refs.ok, "removing all ref images must fail stitch");
    let e_0r = err_of(&r_no_refs);
    assert!(e_0r.contains("stale segment video") && e_0r.contains("ref:"), "got: {e_0r}");

    // 4. Adding last_image -> refused as stale!
    let mut s_add_last = base_seg();
    s_add_last["last_image"] = json!("inputs/last_extra.png");
    let r_add_last = run_stitch("add_last", s_add_last);
    assert!(!r_add_last.ok, "adding last_image must fail stitch");
    let e_al = err_of(&r_add_last);
    assert!(e_al.contains("stale segment video") && e_al.contains("last"), "got: {e_al}");

    // 5. Reused segment (`reuse_from_video`) with voice removed -> succeeds with `metadata_verified: false`!
    let mut s_reuse_nv = base_seg();
    s_reuse_nv["reuse_from_video"] = json!("parts/a.mp4");
    s_reuse_nv["voice"] = json!({"kind": "none"});
    let r_reuse_nv = run_stitch("reuse_no_voice", s_reuse_nv);
    assert!(r_reuse_nv.ok, "reused segment with removed voice must succeed: {}", err_of(&r_reuse_nv));
    let seg0 = &r_reuse_nv.data["stitched"]["provenance"]["segments"][0];
    assert_eq!(seg0["metadata_verified"], false, "reused mismatch must set metadata_verified=false");
    let note = seg0["verification_note"].as_str().unwrap_or("");
    assert!(note.contains("voice"), "expected note mentioning extra 'voice', got: {note}");

    let _ = fs::remove_dir_all(&ws);
}
