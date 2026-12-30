//! R41 Order-4 segmented film regression tests (`v0.0.15`):
//! - P1 (`t10` & `t8`): Embedded `mg_<sha256_20>.*` media filenames in segment MP4 ComfyUI graphs
//!   are compared against every current input's SHA-256 (`voice`, `first`, `last`, `ref:*`,
//!   `guide_video`). Deleting a stale `sp.wav` or `h_a.png` (or changing `out_path`) without
//!   re-rendering `parts/a.mp4` MUST be refused by `stitch` and marked `ready_to_stitch: false`
//!   by `emit-jobs`, explicitly naming `parts/a.mp4` and the stale segment chain (`a, b`).
//! - P1 (non-`mg_` embedded names): Never claims `metadata_verified: true`; records explicit note.
//! - P2-1: `stitch` allows read-only `part_video` outside `workspace_dir`, while `emit-jobs`
//!   continues to refuse external `part_video` write targets.
//! - P2-2: Reused segment (`reuse_from_video`) with newly generated side files differing from the
//!   embedded graph records `metadata_verified: false` with an explicit mismatch note.

use serde_json::json;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicUsize, Ordering};
use vcue_audio::{write_wav_file, WavAudio, WavFormat};
use vcue_core::{
    commands::{run_cli_outcome, CommandOutcome},
    create_gen09_sample_project,
    segmented_film_assembly::write_talk_speech_wav,
    v4_sample::SAMPLE_SHOT1_ID,
};
use vcue_model::{sha256_file, ProjectV4, PROJECT_V4_FILENAME};
use vcue_splice::find_ffmpeg_bin;

fn temp_ws(tag: &str) -> PathBuf {
    static N: AtomicUsize = AtomicUsize::new(1);
    let d = crate::base_temp_dir().join(format!(
        "vcue_r41_{tag}_{}_{}",
        std::process::id(),
        N.fetch_add(1, Ordering::SeqCst)
    ));
    let _ = fs::remove_dir_all(&d);
    fs::create_dir_all(&d).unwrap();
    d
}

fn invoke_cli(args: &[&str]) -> CommandOutcome {
    let owned: Vec<String> = args.iter().map(|s| (*s).to_string()).collect();
    run_cli_outcome(&owned)
}

fn minimal_png(rgb: [u8; 3]) -> Vec<u8> {
    let raw = [0u8, rgb[0], rgb[1], rgb[2]];
    let mut zlib = vec![0x78, 0x01, 0x01, 4, 0, 0xfb, 0xff];
    zlib.extend_from_slice(&raw);
    let (mut s1, mut s2) = (1u32, 0u32);
    for b in raw {
        s1 = (s1 + b as u32) % 65521;
        s2 = (s2 + s1) % 65521;
    }
    zlib.extend_from_slice(&((s2 << 16) | s1).to_be_bytes());
    let chunk = |tag: &[u8; 4], data: &[u8]| -> Vec<u8> {
        let mut out = (data.len() as u32).to_be_bytes().to_vec();
        out.extend_from_slice(tag);
        out.extend_from_slice(data);
        let mut crc: u32 = 0xffff_ffff;
        for &b in tag.iter().chain(data.iter()) {
            crc ^= b as u32;
            for _ in 0..8 {
                crc = if (crc & 1) != 0 {
                    (crc >> 1) ^ 0xedb8_8320
                } else {
                    crc >> 1
                };
            }
        }
        out.extend_from_slice(&(!crc).to_be_bytes());
        out
    };
    let mut png = b"\x89PNG\r\n\x1a\n".to_vec();
    png.extend_from_slice(&chunk(b"IHDR", &[0, 0, 0, 1, 0, 0, 0, 1, 8, 2, 0, 0, 0]));
    png.extend_from_slice(&chunk(b"IDAT", &zlib));
    png.extend_from_slice(&chunk(b"IEND", &[]));
    png
}

fn make_mp4_with_graph(out: &Path, frames: u32, color: &str, graph_json: Option<&str>) {
    fs::create_dir_all(out.parent().unwrap()).unwrap();
    let ffmpeg = find_ffmpeg_bin().expect("ffmpeg");
    let dur = format!("{:.6}", (frames as f64) / 24.0);
    let mut cmd = Command::new(&ffmpeg);
    cmd.args([
        "-y",
        "-v",
        "error",
        "-f",
        "lavfi",
        "-i",
        &format!("color=c={color}:s=128x128:r=24:d={dur}"),
        "-frames:v",
        &frames.to_string(),
        "-c:v",
        "libx264",
        "-pix_fmt",
        "yuv420p",
    ]);
    if let Some(g) = graph_json {
        cmd.args(["-movflags", "+use_metadata_tags", "-metadata", &format!("prompt={g}")]);
    }
    let st = cmd.arg(out).status().expect("ffmpeg");
    assert!(st.success(), "ffmpeg failed for {}", out.display());
}

fn write_speech_fixture_wav(path: &Path) {
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    let sr = 24000u32;
    let total = sr as usize * 3; // 3 seconds = 72 frames @ 24fps
    let mut samples = vec![0.0f32; total];
    for i in (sr as usize / 6)..(sr as usize * 5 / 2) {
        samples[i] = 0.25 * ((i as f32) * 0.08).sin();
    }
    write_wav_file(
        path,
        &WavAudio {
            sample_rate: sr,
            channels: 1,
            samples,
        },
        WavFormat::Pcm16,
    )
    .expect("write wav");
}

fn setup_ws(tag: &str, target_frames: u32) -> (PathBuf, PathBuf) {
    let ws = temp_ws(tag);
    create_gen09_sample_project(&ws).unwrap();
    let mut proj = ProjectV4::load(ws.join(PROJECT_V4_FILENAME)).unwrap();
    proj.shot_mut(SAMPLE_SHOT1_ID).unwrap().duration_frames = target_frames;
    proj.save_atomic(ws.join(PROJECT_V4_FILENAME)).unwrap();
    let img = ws.join("refs/first.png");
    fs::create_dir_all(img.parent().unwrap()).unwrap();
    fs::write(&img, minimal_png([40, 120, 210])).unwrap();
    (ws, img)
}

#[test]
fn r41_p1_refuses_stale_part_video_when_speech_slice_or_handoff_input_changes() {
    let (ws, img) = setup_ws("p1_stale_inputs", 95);
    let ws_s = ws.display().to_string();
    let img_s = img.display().to_string();
    let img_sha = sha256_file(&img).unwrap();
    let img_mg = format!("mg_{}.png", &img_sha[..20]);

    let src_wav = ws.join("voice/src.wav");
    write_speech_fixture_wav(&src_wav);
    let sp_wav = ws.join("work/sp.wav");
    write_talk_speech_wav(&src_wav, &sp_wav, 7, 50, 24, 50.0).unwrap();
    let old_wav_sha = sha256_file(&sp_wav).unwrap();
    let old_wav_mg = format!("mg_{}.wav", &old_wav_sha[..20]);

    // Segment `a` rendered with old speech slice [7..50]; segment `b` chained via handoff `h_b.png`.
    let g_a = json!({
        "50": {"class_type": "LoadImage", "inputs": {"image": img_mg}},
        "95": {"class_type": "LoadAudio", "inputs": {"audio": old_wav_mg}},
        "7": {"class_type": "MiniMaxH3ReferenceToVideo", "inputs": {"prompt": "Talk A.", "length": 56}},
        "80": {"class_type": "MiniMaxH3AddGuide", "inputs": {"image": ["50", 0], "frame_idx": 0}},
        "97": {"class_type": "MiniMaxH3AddGuide", "inputs": {"audio": ["95", 0], "frame_idx": 0}},
        "11": {"class_type": "RandomNoise", "inputs": {"noise_seed": 41}}
    })
    .to_string();
    make_mp4_with_graph(&ws.join("parts/a.mp4"), 56, "red", Some(&g_a));
    // Extract handoff frame from `parts/a.mp4` for `b`
    vcue_core::segmented_film_assembly::extract_segment_frame_png(
        &ws.join("parts/a.mp4"),
        55,
        &ws.join("work/h_b.png"),
    )
    .unwrap();
    let old_hb_sha = sha256_file(&ws.join("work/h_b.png")).unwrap();
    let old_hb_mg = format!("mg_{}.png", &old_hb_sha[..20]);
    let g_b = json!({
        "50": {"class_type": "LoadImage", "inputs": {"image": old_hb_mg}},
        "51": {"class_type": "LoadImage", "inputs": {"image": img_mg}},
        "7": {"class_type": "MiniMaxH3ImageToVideo", "inputs": {"prompt": "Tail B.", "length": 56, "first_frame": ["50", 0], "last_frame": ["51", 0]}},
        "11": {"class_type": "RandomNoise", "inputs": {"noise_seed": 42}}
    })
    .to_string();
    make_mp4_with_graph(&ws.join("parts/b.mp4"), 56, "blue", Some(&g_b));

    // Case 1 (t10): User edits speech slice [7..50] -> [10..47], deletes old `sp.wav`, keeps stale `parts/a.mp4`.
    fs::remove_file(&sp_wav).unwrap();
    let plan_t10 = json!({
        "shot_id": SAMPLE_SHOT1_ID, "target_frames": 95, "fps": 24,
        "segments": [
            {"label": "a", "prompt": "Talk A.", "seed": 41, "render_frames": 56,
             "first_image": {"kind": "file", "path": img_s},
             "voice": {"kind": "slice_speech_wav", "src_path": "voice/src.wav", "out_path": "work/sp.wav", "slice_start_frame": 10, "last_loud_frame": 47, "fade_out_ms": 50},
             "trim_start": 16, "trim_end": 56, "part_video": "parts/a.mp4"},
            {"label": "b", "prompt": "Tail B.", "seed": 42, "render_frames": 56,
             "first_image": {"kind": "from_previous_segment_last_used_frame", "extracted_png": "work/h_b.png"},
             "last_image": img_s, "voice": {"kind": "none"},
             "trim_start": 1, "trim_end": 56, "part_video": "parts/b.mp4"}
        ]
    });
    fs::write(ws.join("plan_t10.json"), plan_t10.to_string()).unwrap();

    // emit-jobs creates new work/sp.wav, then preflight stitch MUST detect stale parts/a.mp4 -> ready_to_stitch == false!
    let emit_t10 = invoke_cli(&["assemble-segments", "--root", &ws_s, "--mode", "emit-jobs", "--plan", "plan_t10.json", "--out-jobs", "jobs_t10.json"]);
    assert!(emit_t10.ok, "emit-jobs failed unexpectedly: {}", emit_t10.human_text);
    assert_eq!(emit_t10.data["ready_to_stitch"], false, "stale parts/a.mp4 must NOT be ready_to_stitch");
    let next_step = emit_t10.data["next_step"].as_str().unwrap_or("");
    assert!(
        next_step.contains("parts/a.mp4") && next_step.contains("a, b"),
        "next_step must name stale parts/a.mp4 and segment chain a, b; got: {next_step}"
    );

    // Direct stitch MUST refuse and name parts/a.mp4 + a, b!
    let st_t10 = invoke_cli(&["assemble-segments", "--root", &ws_s, "--mode", "stitch", "--plan", "plan_t10.json", "--out", "out_t10.mp4"]);
    assert!(!st_t10.ok, "stitch must refuse stale parts/a.mp4 rendered with old speech WAV");
    assert!(
        st_t10.human_text.contains("parts/a.mp4") && st_t10.human_text.contains("a, b"),
        "stitch error must name parts/a.mp4 and re-render chain a, b; got: {}",
        st_t10.human_text
    );

    // Case 2 (t8): Re-render `parts/a.mp4` with new color (green) + matching new sp.wav, delete ONLY `h_b.png` (leaving stale `parts/b.mp4`).
    let new_wav_sha = sha256_file(&sp_wav).unwrap();
    let new_wav_mg = format!("mg_{}.wav", &new_wav_sha[..20]);
    let g_a_new = json!({
        "50": {"class_type": "LoadImage", "inputs": {"image": img_mg}},
        "95": {"class_type": "LoadAudio", "inputs": {"audio": new_wav_mg}},
        "7": {"class_type": "MiniMaxH3ReferenceToVideo", "inputs": {"prompt": "Talk A.", "length": 56}},
        "80": {"class_type": "MiniMaxH3AddGuide", "inputs": {"image": ["50", 0], "frame_idx": 0}},
        "97": {"class_type": "MiniMaxH3AddGuide", "inputs": {"audio": ["95", 0], "frame_idx": 0}},
        "11": {"class_type": "RandomNoise", "inputs": {"noise_seed": 41}}
    })
    .to_string();
    make_mp4_with_graph(&ws.join("parts/a.mp4"), 56, "green", Some(&g_a_new));
    fs::remove_file(ws.join("work/h_b.png")).unwrap();

    // emit-jobs extracts new green `h_b.png`, then MUST refuse `ready_to_stitch` because `parts/b.mp4` used old red `h_b.png`!
    let emit_t8 = invoke_cli(&["assemble-segments", "--root", &ws_s, "--mode", "emit-jobs", "--plan", "plan_t10.json", "--out-jobs", "jobs_t8.json"]);
    assert!(emit_t8.ok);
    assert_eq!(emit_t8.data["ready_to_stitch"], false, "stale parts/b.mp4 must NOT be ready_to_stitch after handoff changed");
    let st_t8 = invoke_cli(&["assemble-segments", "--root", &ws_s, "--mode", "stitch", "--plan", "plan_t10.json", "--out", "out_t8.mp4"]);
    assert!(!st_t8.ok, "stitch must refuse stale parts/b.mp4 rendered with old handoff image");
    assert!(
        st_t8.human_text.contains("parts/b.mp4"),
        "stitch error must name stale parts/b.mp4; got: {}",
        st_t8.human_text
    );

    let _ = fs::remove_dir_all(&ws);
}

#[test]
fn r41_p1_non_mg_names_and_p2_external_part_video_stitch_and_reused_mismatch_note() {
    let (ws, img) = setup_ws("p2_ext_reuse", 95);
    let ext_dir = temp_ws("p2_ext_parts");
    let ws_s = ws.display().to_string();
    let img_s = img.display().to_string();
    let img_sha = sha256_file(&img).unwrap();
    let img_mg = format!("mg_{}.png", &img_sha[..20]);

    // 1. P2-1: External `part_video` outside workspace_dir -> `stitch` MUST succeed, `emit-jobs` MUST refuse!
    let ext_a = ext_dir.join("ext_a.mp4");
    let ext_b = ext_dir.join("ext_b.mp4");
    let g_ok = json!({
        "50": {"class_type": "LoadImage", "inputs": {"image": img_mg}},
        "51": {"class_type": "LoadImage", "inputs": {"image": img_mg}},
        "7": {"class_type": "MiniMaxH3ImageToVideo", "inputs": {"prompt": "Ext seg.", "length": 56, "first_frame": ["50", 0], "last_frame": ["51", 0]}},
        "11": {"class_type": "RandomNoise", "inputs": {"noise_seed": 77}}
    })
    .to_string();
    make_mp4_with_graph(&ext_a, 56, "red", Some(&g_ok));
    make_mp4_with_graph(&ext_b, 56, "blue", Some(&g_ok));

    let plan_ext = json!({
        "shot_id": SAMPLE_SHOT1_ID, "target_frames": 95, "fps": 24,
        "segments": [
            {"label": "a", "prompt": "Ext seg.", "seed": 77, "render_frames": 56,
             "first_image": {"kind": "file", "path": img_s}, "last_image": img_s,
             "voice": {"kind": "none"}, "trim_start": 16, "trim_end": 56,
             "part_video": ext_a.display().to_string()},
            {"label": "b", "prompt": "Ext seg.", "seed": 77, "render_frames": 56,
             "first_image": {"kind": "file", "path": img_s}, "last_image": img_s,
             "voice": {"kind": "none"}, "trim_start": 1, "trim_end": 56,
             "part_video": ext_b.display().to_string()}
        ]
    });
    fs::write(ws.join("plan_ext.json"), plan_ext.to_string()).unwrap();

    let emit_ext = invoke_cli(&["assemble-segments", "--root", &ws_s, "--mode", "emit-jobs", "--plan", "plan_ext.json", "--out-jobs", "jobs_ext.json"]);
    assert!(!emit_ext.ok, "emit-jobs must still refuse external part_video write paths");
    let st_ext = invoke_cli(&["assemble-segments", "--root", &ws_s, "--mode", "stitch", "--plan", "plan_ext.json", "--out", "out_ext.mp4"]);
    assert!(st_ext.ok, "stitch must allow read-only external part_video: {}", st_ext.human_text);
    assert_eq!(st_ext.data["stitched"]["provenance"]["segments"][0]["metadata_verified"], true);

    // 2. Non-`mg_<20hex>` embedded filename -> succeeds, `metadata_verified == false`, explicit note!
    let g_non_mg = json!({
        "50": {"class_type": "LoadImage", "inputs": {"image": "custom_first.png"}},
        "51": {"class_type": "LoadImage", "inputs": {"image": img_mg}},
        "7": {"class_type": "MiniMaxH3ImageToVideo", "inputs": {"prompt": "Ext seg.", "length": 56, "first_frame": ["50", 0], "last_frame": ["51", 0]}},
        "11": {"class_type": "RandomNoise", "inputs": {"noise_seed": 77}}
    })
    .to_string();
    make_mp4_with_graph(&ws.join("parts/non_mg.mp4"), 56, "yellow", Some(&g_non_mg));
    let plan_non_mg = json!({
        "shot_id": SAMPLE_SHOT1_ID, "target_frames": 95, "fps": 24,
        "segments": [
            {"label": "a", "prompt": "Ext seg.", "seed": 77, "render_frames": 56,
             "first_image": {"kind": "file", "path": img_s}, "last_image": img_s,
             "voice": {"kind": "none"}, "trim_start": 16, "trim_end": 56, "part_video": "parts/non_mg.mp4"},
            {"label": "b", "prompt": "Ext seg.", "seed": 77, "render_frames": 56,
             "first_image": {"kind": "file", "path": img_s}, "last_image": img_s,
             "voice": {"kind": "none"}, "trim_start": 1, "trim_end": 56, "part_video": ext_b.display().to_string()}
        ]
    });
    fs::write(ws.join("plan_non_mg.json"), plan_non_mg.to_string()).unwrap();
    let st_non_mg = invoke_cli(&["assemble-segments", "--root", &ws_s, "--mode", "stitch", "--plan", "plan_non_mg.json", "--out", "out_non_mg.mp4"]);
    assert!(st_non_mg.ok, "non-mg stitch failed: {}", st_non_mg.human_text);
    assert_eq!(st_non_mg.data["stitched"]["provenance"]["segments"][0]["metadata_verified"], false);
    assert!(
        st_non_mg.data["stitched"]["provenance"]["segments"][0]["verification_note"]
            .as_str()
            .unwrap_or("")
            .contains("custom_first.png")
    );

    // 3. P2-2: Reused segment whose embedded graph had a different voice hash than newly generated silence WAV
    //    -> succeeds on reuse_from_video, `metadata_verified == false`, explicit mismatch note!
    let g_reused_old_voice = json!({
        "50": {"class_type": "LoadImage", "inputs": {"image": img_mg}},
        "51": {"class_type": "LoadImage", "inputs": {"image": img_mg}},
        "95": {"class_type": "LoadAudio", "inputs": {"audio": "mg_aaaaaaaaaaaaaaaaaaaa.wav"}},
        "7": {"class_type": "MiniMaxH3ImageToVideo", "inputs": {"prompt": "Orig reused.", "length": 56, "first_frame": ["50", 0], "last_frame": ["51", 0]}},
        "97": {"class_type": "MiniMaxH3AddGuide", "inputs": {"audio": ["95", 0], "frame_idx": 0}},
        "11": {"class_type": "RandomNoise", "inputs": {"noise_seed": 77}}
    })
    .to_string();
    make_mp4_with_graph(&ws.join("parts/reused_a.mp4"), 56, "green", Some(&g_reused_old_voice));
    vcue_core::segmented_film_assembly::write_silent_wav(&ws.join("work/sil_56.wav"), 56, 2, 24)
        .unwrap();
    let plan_reused = json!({
        "shot_id": SAMPLE_SHOT1_ID, "target_frames": 95, "fps": 24,
        "segments": [
            {"label": "a", "prompt": "New prompt.", "seed": 99, "render_frames": 56,
             "first_image": {"kind": "file", "path": img_s}, "last_image": img_s,
             "voice": {"kind": "generate_silence_wav", "out_path": "work/sil_56.wav", "extra_frames": 2},
             "trim_start": 16, "trim_end": 56, "part_video": "parts/reused_a.mp4",
             "reuse_from_video": "parts/reused_a.mp4"},
            {"label": "b", "prompt": "Ext seg.", "seed": 77, "render_frames": 56,
             "first_image": {"kind": "file", "path": img_s}, "last_image": img_s,
             "voice": {"kind": "none"}, "trim_start": 1, "trim_end": 56, "part_video": ext_b.display().to_string()}
        ]
    });
    fs::write(ws.join("plan_reused.json"), plan_reused.to_string()).unwrap();
    let st_reused = invoke_cli(&["assemble-segments", "--root", &ws_s, "--mode", "stitch", "--plan", "plan_reused.json", "--out", "out_reused.mp4"]);
    assert!(st_reused.ok, "reused stitch failed: {}", st_reused.human_text);
    assert_eq!(
        st_reused.data["stitched"]["provenance"]["segments"][0]["metadata_verified"],
        false,
        "reused segment with mismatched regenerated silence WAV must NOT claim metadata_verified=true"
    );
    assert!(
        st_reused.data["stitched"]["provenance"]["segments"][0]["verification_note"]
            .as_str()
            .unwrap_or("")
            .contains("mg_aaaaaaaaaaaaaaaaaaaa.wav")
    );

    let _ = fs::remove_dir_all(&ws);
    let _ = fs::remove_dir_all(&ext_dir);
}
