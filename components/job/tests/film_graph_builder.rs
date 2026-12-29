//! Unit, contract, and optional env-gated real-video comparison tests for `film_graph_builder`.
//!
//! Zero episode-specific prompts or media live in this file. When `VCUE_GEN09_COMPARE_DIR` is
//! set in the environment, `compare_real_embedded_film_graphs_from_env` reads embedded `prompt`
//! JSON from existing MP4 files via `ffprobe`, reconstructs each graph with `build_film_graph`,
//! and asserts exact equality (ignoring uploaded filenames, `filename_prefix`, and server-added
//! `is_changed`).

use serde_json::{json, Value};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::process::Command;
use vcue_job::{
    build_film_graph, is_valid_h3_frame_count, normalize_graph_for_comparison,
    validate_compiled_comfy_graph, FilmGraphSpec, FL2VA_LORA_4STEP, FL2VA_LORA_8STEP, FL2VA_UNET,
    H3_AUDIO_VAE, H3_CLIP_NAME, H3_VIDEO_VAE, REF2VA_LORA_4STEP, REF2VA_LORA_8STEP, REF2VA_UNET,
};

#[test]
fn h3_frame_count_grid_validation() {
    for k in 0..20u32 {
        assert!(is_valid_h3_frame_count(5 + 17 * k));
    }
    for bad in [0, 1, 4, 6, 21, 23, 59, 72, 74, 89, 91, 96, 120] {
        assert!(!is_valid_h3_frame_count(bad), "expected {bad} to be invalid");
    }
}

#[test]
fn ref2va_full_combination_conditioning_chain_and_nodes() {
    let mut spec = FilmGraphSpec::new("A calm forest clearing in soft morning mist.", 42, 672, 384, 141, 4);
    spec.first_image = Some("first.png".into());
    spec.last_image = Some("last.png".into());
    spec.guide_video = Some("guide.mp4".into());
    spec.ref_images = vec![
        "ref0.png".into(),
        "ref1.png".into(),
        "ref2.png".into(),
        "ref3.png".into(),
        "ref4.png".into(),
    ];
    spec.voice_audio = Some("voice.wav".into());

    let g = build_film_graph(&spec).expect("valid full ref2va graph");
    assert_eq!(g["1"]["inputs"]["unet_name"], REF2VA_UNET);
    assert_eq!(g["2"]["inputs"]["lora_name"], REF2VA_LORA_4STEP);
    assert_eq!(g["3"]["inputs"]["shift_video"], 6.0);
    assert_eq!(g["3"]["inputs"]["shift_audio"], 3.0);
    assert_eq!(g["4"]["inputs"]["clip_name"], H3_CLIP_NAME);
    assert_eq!(g["5"]["inputs"]["vae_name"], H3_VIDEO_VAE);

    assert_eq!(g["50"]["class_type"], "LoadImage");
    assert_eq!(g["51"]["class_type"], "LoadImage");
    assert_eq!(g["60"]["class_type"], "LoadVideo");
    assert_eq!(g["61"]["class_type"], "GetVideoComponents");
    assert_eq!(g["61"]["inputs"]["video"], json!(["60", 0]));

    for i in 0..5 {
        let nid = format!("7{i}");
        assert_eq!(g[&nid]["class_type"], "LoadImage");
        assert_eq!(g["7"]["inputs"][format!("ref_images.ref_image_{i}")], json!([nid, 0]));
    }
    assert_eq!(g["7"]["class_type"], "MiniMaxH3ReferenceToVideo");
    assert_eq!(g["7"]["inputs"]["ref_videos.ref_video_0"], json!(["61", 0]));
    assert_eq!(g["7"]["inputs"]["ref_image_size"], "match");
    assert_eq!(g["7"]["inputs"]["width"], 672);
    assert_eq!(g["7"]["inputs"]["height"], 384);
    assert_eq!(g["7"]["inputs"]["length"], 141);

    // Exact chain: 7 -> 80 (frame_idx 0) -> 81 (frame_idx n-1) -> 97 (frame_idx 0) -> 8
    assert_eq!(g["80"]["inputs"]["positive"], json!(["7", 0]));
    assert_eq!(g["80"]["inputs"]["image"], json!(["50", 0]));
    assert_eq!(g["80"]["inputs"]["frame_idx"], 0);
    assert_eq!(g["81"]["inputs"]["positive"], json!(["80", 0]));
    assert_eq!(g["81"]["inputs"]["image"], json!(["51", 0]));
    assert_eq!(g["81"]["inputs"]["frame_idx"], 140);
    assert_eq!(g["95"]["class_type"], "LoadAudio");
    assert_eq!(g["96"]["inputs"]["vae_name"], H3_AUDIO_VAE);
    assert_eq!(g["97"]["inputs"]["positive"], json!(["81", 0]));
    assert_eq!(g["97"]["inputs"]["audio_vae"], json!(["96", 0]));
    assert_eq!(g["97"]["inputs"]["audio"], json!(["95", 0]));
    assert_eq!(g["97"]["inputs"]["frame_idx"], 0);
    assert_eq!(g["8"]["inputs"]["conditioning"], json!(["97", 0]));
    assert_eq!(g["10"]["inputs"]["steps"], 4);
    assert_eq!(g["11"]["inputs"]["noise_seed"], 42);
    assert_eq!(g["18"]["inputs"]["fps"], 24.0);
    assert_eq!(g["19"]["inputs"]["format"], "auto");
    assert_eq!(g["19"]["inputs"]["codec"], "auto");
}

#[test]
fn fl2va_modes_and_8step_lora_selection() {
    // 1. No inputs -> FL2VA 4-step
    let spec_empty = FilmGraphSpec::new("Rain over wooden rooftops.", 7, 896, 512, 90, 4);
    let g_empty = build_film_graph(&spec_empty).expect("fl2va empty");
    assert_eq!(g_empty["1"]["inputs"]["unet_name"], FL2VA_UNET);
    assert_eq!(g_empty["2"]["inputs"]["lora_name"], FL2VA_LORA_4STEP);
    assert_eq!(g_empty["7"]["class_type"], "MiniMaxH3ImageToVideo");
    assert!(g_empty.get("50").is_none());
    assert!(g_empty.get("51").is_none());
    assert!(g_empty.get("80").is_none());
    assert!(g_empty.get("81").is_none());
    assert!(g_empty.get("95").is_none());
    assert_eq!(g_empty["8"]["inputs"]["conditioning"], json!(["7", 0]));

    // 2. First + last + voice -> FL2VA 8-step
    let mut spec_fl = FilmGraphSpec::new("Clouds drifting past a ridge.", 9, 1344, 768, 73, 8);
    spec_fl.first_image = Some("a.png".into());
    spec_fl.last_image = Some("b.png".into());
    spec_fl.voice_audio = Some("v.wav".into());
    let g_fl = build_film_graph(&spec_fl).expect("fl2va 8-step");
    assert_eq!(g_fl["1"]["inputs"]["unet_name"], FL2VA_UNET);
    assert_eq!(g_fl["2"]["inputs"]["lora_name"], FL2VA_LORA_8STEP);
    assert_eq!(g_fl["7"]["class_type"], "MiniMaxH3ImageToVideo");
    assert_eq!(g_fl["7"]["inputs"]["first_frame"], json!(["50", 0]));
    assert_eq!(g_fl["7"]["inputs"]["last_frame"], json!(["51", 0]));
    assert!(g_fl.get("80").is_none());
    assert!(g_fl.get("81").is_none());
    assert_eq!(g_fl["97"]["inputs"]["positive"], json!(["7", 0]));
    assert_eq!(g_fl["8"]["inputs"]["conditioning"], json!(["97", 0]));
    assert_eq!(g_fl["10"]["inputs"]["steps"], 8);

    // 3. Ref2VA 8-step with last + ref (no first, no voice)
    let mut spec_ref8 = FilmGraphSpec::new("Evening courtyard.", 15, 768, 1344, 56, 8);
    spec_ref8.last_image = Some("end.png".into());
    spec_ref8.ref_images = vec!["r0.png".into()];
    let g_ref8 = build_film_graph(&spec_ref8).expect("ref2va 8-step");
    assert_eq!(g_ref8["1"]["inputs"]["unet_name"], REF2VA_UNET);
    assert_eq!(g_ref8["2"]["inputs"]["lora_name"], REF2VA_LORA_8STEP);
    assert!(g_ref8.get("80").is_none());
    assert_eq!(g_ref8["81"]["inputs"]["positive"], json!(["7", 0]));
    assert_eq!(g_ref8["81"]["inputs"]["frame_idx"], 55);
    assert_eq!(g_ref8["8"]["inputs"]["conditioning"], json!(["81", 0]));
}

#[test]
fn refuses_invalid_specs_and_broken_compiled_graphs() {
    // Empty prompt
    assert!(build_film_graph(&FilmGraphSpec::new("   ", 1, 672, 384, 90, 4)).is_err());
    // Unsubstituted placeholder in prompt
    assert!(build_film_graph(&FilmGraphSpec::new("hello {{prompt}}", 1, 672, 384, 90, 4)).is_err());
    // Non 5+17k frames
    assert!(build_film_graph(&FilmGraphSpec::new("ok", 1, 672, 384, 59, 4)).is_err());
    assert!(build_film_graph(&FilmGraphSpec::new("ok", 1, 672, 384, 96, 4)).is_err());
    // >5 refs
    let mut too_many = FilmGraphSpec::new("ok", 1, 672, 384, 90, 4);
    too_many.ref_images = (0..6).map(|i| format!("r{i}.png")).collect();
    assert!(build_film_graph(&too_many).is_err());
    // Empty filename
    let mut empty_ref = FilmGraphSpec::new("ok", 1, 672, 384, 90, 4);
    empty_ref.first_image = Some("   ".into());
    assert!(build_film_graph(&empty_ref).is_err());

    // validate_compiled_comfy_graph catches empty LoadImage/LoadVideo/LoadAudio & remaining {{
    let bad_empty_img = json!({
        "5": { "class_type": "LoadImage", "inputs": { "image": "" } }
    });
    assert!(validate_compiled_comfy_graph(&bad_empty_img).is_err());

    let bad_empty_vid = json!({
        "60": { "class_type": "LoadVideo", "inputs": { "file": "   " } }
    });
    assert!(validate_compiled_comfy_graph(&bad_empty_vid).is_err());

    let bad_empty_aud = json!({
        "95": { "class_type": "LoadAudio", "inputs": { "audio": "" } }
    });
    assert!(validate_compiled_comfy_graph(&bad_empty_aud).is_err());

    let bad_placeholder = json!({
        "2": { "class_type": "CLIPTextEncode", "inputs": { "text": "prefix {{unreplaced}}" } }
    });
    assert!(validate_compiled_comfy_graph(&bad_placeholder).is_err());

    // 20-step final mode refusals: refs, guide, missing first, missing voice, invalid steps
    let mut s20 = FilmGraphSpec::new("Calm dawn.", 100, 1344, 768, 56, 20);
    s20.first_image = Some("a.png".into());
    s20.voice_audio = Some("v.wav".into());
    assert!(build_film_graph(&s20).is_ok());

    let mut with_ref = s20.clone();
    with_ref.ref_images = vec!["r0.png".into()];
    assert!(build_film_graph(&with_ref).is_err(), "20-step must refuse ref_images");

    let mut with_guide = s20.clone();
    with_guide.guide_video = Some("g.mp4".into());
    assert!(build_film_graph(&with_guide).is_err(), "20-step must refuse guide_video");

    let mut no_first = s20.clone();
    no_first.first_image = None;
    assert!(build_film_graph(&no_first).is_err(), "20-step must refuse missing first_image");

    let mut no_voice = s20.clone();
    no_voice.voice_audio = None;
    assert!(build_film_graph(&no_voice).is_err(), "20-step must refuse missing voice_audio");

    for bad_steps in [0, 1, 12, 16, 24] {
        let mut sb = s20.clone();
        sb.steps = bad_steps;
        assert!(build_film_graph(&sb).is_err(), "steps={bad_steps} must be refused");
    }
}

/// Canonicalize a ComfyUI graph by recursively inlining every `[node_id, output_idx]` edge
/// from the root `SaveVideo` node so two graphs with different arbitrary node IDs are compared
/// strictly on `class_type`, links, and literal values (ignoring prompt/media/seed/dims/prefix).
fn canonical_from_save_video(graph: &Value) -> Value {
    let nodes = graph.as_object().expect("graph object");
    let (save_id, _) = nodes
        .iter()
        .find(|(_, v)| v.get("class_type").and_then(Value::as_str) == Some("SaveVideo"))
        .expect("SaveVideo node");
    fn expand(nodes: &serde_json::Map<String, Value>, id: &str) -> Value {
        let node = nodes.get(id).expect("linked node exists");
        let ct = node["class_type"].as_str().unwrap();
        let mut inputs = serde_json::Map::new();
        for (k, v) in node["inputs"].as_object().unwrap() {
            let norm = if let Some(arr) = v.as_array() {
                if arr.len() == 2 && arr[0].is_string() && arr[1].is_u64() {
                    json!({ "link_from": expand(nodes, arr[0].as_str().unwrap()), "out": arr[1] })
                } else {
                    v.clone()
                }
            } else {
                match (ct, k.as_str()) {
                    ("LoadImage", "image") | ("LoadAudio", "audio") | ("LoadVideo", "file") => json!("<MEDIA>"),
                    ("SaveVideo", "filename_prefix") => json!("<PREFIX>"),
                    ("RandomNoise", "noise_seed") => json!("<SEED>"),
                    ("MiniMaxH3ImageToVideo" | "MiniMaxH3ReferenceToVideo", "prompt") => json!("<PROMPT>"),
                    ("MiniMaxH3ImageToVideo" | "MiniMaxH3ReferenceToVideo", "width") => json!("<W>"),
                    ("MiniMaxH3ImageToVideo" | "MiniMaxH3ReferenceToVideo", "height") => json!("<H>"),
                    ("MiniMaxH3ImageToVideo" | "MiniMaxH3ReferenceToVideo", "length") => json!("<LEN>"),
                    _ => v.clone(),
                }
            };
            inputs.insert(k.clone(), norm);
        }
        json!({ "class_type": ct, "inputs": inputs })
    }
    expand(nodes, save_id)
}

#[test]
fn steps_20_final_matches_reference_topology_and_last_frame_delta() {
    // Reference structure mirroring video_final_first_frame_audio.json (node IDs 1,4,5,150,3,7,400,405,406,8,9,10,11,12,14,18,19)
    let reference = json!({
        "1": { "class_type": "UNETLoader", "inputs": { "unet_name": "minimax_h3_fl2va_pruned_int8_convrot.safetensors", "weight_dtype": "default" } },
        "4": { "class_type": "CLIPLoader", "inputs": { "clip_name": "H3/qwen3vl_32b_h3_ultra_uncensored_heretic_int8_convrot.safetensors", "type": "minimax", "device": "default" } },
        "5": { "class_type": "VAELoader", "inputs": { "vae_name": "minimax_h3_video_vae_fp16.safetensors" } },
        "150": { "class_type": "LoadImage", "inputs": { "image": "ref_first.png" } },
        "3": { "class_type": "MiniMaxH3SigmaShift", "inputs": { "model": ["1", 0], "shift_video": 12.0, "shift_audio": 3.0 } },
        "7": { "class_type": "MiniMaxH3ImageToVideo", "inputs": { "clip": ["4", 0], "vae": ["5", 0], "prompt": "p", "width": 1344, "height": 768, "length": 56, "first_frame": ["150", 0] } },
        "400": { "class_type": "LoadAudio", "inputs": { "audio": "ref_voice.wav" } },
        "405": { "class_type": "VAELoader", "inputs": { "vae_name": "minimax_h3_audio_vae_fp32.safetensors" } },
        "406": { "class_type": "MiniMaxH3AddGuide", "inputs": { "positive": ["7", 0], "latent": ["7", 1], "audio_vae": ["405", 0], "audio": ["400", 0], "frame_idx": 0 } },
        "8": { "class_type": "BasicGuider", "inputs": { "model": ["3", 0], "conditioning": ["406", 0] } },
        "9": { "class_type": "KSamplerSelect", "inputs": { "sampler_name": "euler" } },
        "10": { "class_type": "BasicScheduler", "inputs": { "model": ["3", 0], "scheduler": "simple", "steps": 20, "denoise": 1.0 } },
        "11": { "class_type": "RandomNoise", "inputs": { "noise_seed": 12345 } },
        "12": { "class_type": "SamplerCustomAdvanced", "inputs": { "noise": ["11", 0], "guider": ["8", 0], "sampler": ["9", 0], "sigmas": ["10", 0], "latent_image": ["7", 1] } },
        "14": { "class_type": "VAEDecodeTiled", "inputs": { "samples": ["12", 0], "vae": ["5", 0], "tile_size": 512, "overlap": 64, "temporal_size": 32, "temporal_overlap": 8 } },
        "18": { "class_type": "CreateVideo", "inputs": { "images": ["14", 0], "fps": 24.0 } },
        "19": { "class_type": "SaveVideo", "inputs": { "video": ["18", 0], "filename_prefix": "out", "format": "auto", "format.codec": "auto" } }
    });

    let mut spec = FilmGraphSpec::new("Warm morning hilltop breeze.", 2026122988, 1344, 768, 56, 20);
    spec.first_image = Some("mg_aaaaaaaaaaaaaaaaaaaa.png".into());
    spec.voice_audio = Some("mg_bbbbbbbbbbbbbbbbbbbb.wav".into());
    let built = build_film_graph(&spec).expect("20-step first+voice graph");

    assert_eq!(built.as_object().unwrap().len(), 17);
    assert!(built.get("2").is_none(), "20-step final graph must have NO LoraLoaderModelOnly");
    assert_eq!(canonical_from_save_video(&built), canonical_from_save_video(&reference));

    // Adding last_image adds ONLY LoadImage ("51") + MiniMaxH3ImageToVideo.last_frame
    let mut spec_last = spec.clone();
    spec_last.last_image = Some("mg_cccccccccccccccccccc.png".into());
    let built_last = build_film_graph(&spec_last).expect("20-step first+last+voice graph");
    assert_eq!(built_last.as_object().unwrap().len(), 18);
    assert_eq!(built_last["51"], json!({ "class_type": "LoadImage", "inputs": { "image": "mg_cccccccccccccccccccc.png" } }));
    assert_eq!(built_last["7"]["inputs"]["last_frame"], json!(["51", 0]));

    let mut stripped = built_last.clone();
    stripped.as_object_mut().unwrap().remove("51");
    stripped["7"]["inputs"].as_object_mut().unwrap().remove("last_frame");
    assert_eq!(stripped, built, "only LoadImage(51) and last_frame input may differ");
}

#[test]
fn steps_4_and_8_graphs_match_frozen_pre_0036_baseline_exactly() {
    // Frozen pre-0.0.36 baseline for 4-step FL2VA (first + voice)
    let mut s4 = FilmGraphSpec::new("Quiet dusk light.", 11, 672, 384, 56, 4);
    s4.first_image = Some("first.png".into());
    s4.voice_audio = Some("voice.wav".into());
    let g4 = build_film_graph(&s4).expect("4-step fl2va");
    let expected_4 = json!({
        "1": { "class_type": "UNETLoader", "inputs": { "unet_name": FL2VA_UNET, "weight_dtype": "default" } },
        "2": { "class_type": "LoraLoaderModelOnly", "inputs": { "model": ["1", 0], "lora_name": FL2VA_LORA_4STEP, "strength_model": 1.0 } },
        "3": { "class_type": "MiniMaxH3SigmaShift", "inputs": { "model": ["2", 0], "shift_video": 6.0, "shift_audio": 3.0 } },
        "4": { "class_type": "CLIPLoader", "inputs": { "clip_name": H3_CLIP_NAME, "type": "minimax", "device": "default" } },
        "5": { "class_type": "VAELoader", "inputs": { "vae_name": H3_VIDEO_VAE } },
        "50": { "class_type": "LoadImage", "inputs": { "image": "first.png" } },
        "7": { "class_type": "MiniMaxH3ImageToVideo", "inputs": { "clip": ["4", 0], "vae": ["5", 0], "prompt": "Quiet dusk light.", "width": 672, "height": 384, "length": 56, "first_frame": ["50", 0] } },
        "95": { "class_type": "LoadAudio", "inputs": { "audio": "voice.wav" } },
        "96": { "class_type": "VAELoader", "inputs": { "vae_name": H3_AUDIO_VAE } },
        "97": { "class_type": "MiniMaxH3AddGuide", "inputs": { "positive": ["7", 0], "latent": ["7", 1], "audio_vae": ["96", 0], "audio": ["95", 0], "frame_idx": 0 } },
        "8": { "class_type": "BasicGuider", "inputs": { "model": ["3", 0], "conditioning": ["97", 0] } },
        "9": { "class_type": "KSamplerSelect", "inputs": { "sampler_name": "res_multistep" } },
        "10": { "class_type": "BasicScheduler", "inputs": { "model": ["3", 0], "scheduler": "simple", "steps": 4, "denoise": 1.0 } },
        "11": { "class_type": "RandomNoise", "inputs": { "noise_seed": 11 } },
        "12": { "class_type": "SamplerCustomAdvanced", "inputs": { "noise": ["11", 0], "guider": ["8", 0], "sampler": ["9", 0], "sigmas": ["10", 0], "latent_image": ["7", 1] } },
        "14": { "class_type": "VAEDecodeTiled", "inputs": { "samples": ["12", 0], "vae": ["5", 0], "tile_size": 512, "overlap": 64, "temporal_size": 32, "temporal_overlap": 8 } },
        "18": { "class_type": "CreateVideo", "inputs": { "images": ["14", 0], "fps": 24.0 } },
        "19": { "class_type": "SaveVideo", "inputs": { "video": ["18", 0], "filename_prefix": "mg_film", "format": "auto", "codec": "auto" } }
    });
    assert_eq!(g4, expected_4, "4-step FL2VA graph JSON must remain byte-identical to pre-0.0.36");

    // Frozen pre-0.0.36 baseline for 8-step Ref2VA (first + ref0 + voice)
    let mut s8 = FilmGraphSpec::new("Quiet dusk light.", 22, 672, 384, 73, 8);
    s8.first_image = Some("first.png".into());
    s8.ref_images = vec!["ref0.png".into()];
    s8.voice_audio = Some("voice.wav".into());
    let g8 = build_film_graph(&s8).expect("8-step ref2va");
    let expected_8 = json!({
        "1": { "class_type": "UNETLoader", "inputs": { "unet_name": REF2VA_UNET, "weight_dtype": "default" } },
        "2": { "class_type": "LoraLoaderModelOnly", "inputs": { "model": ["1", 0], "lora_name": REF2VA_LORA_8STEP, "strength_model": 1.0 } },
        "3": { "class_type": "MiniMaxH3SigmaShift", "inputs": { "model": ["2", 0], "shift_video": 6.0, "shift_audio": 3.0 } },
        "4": { "class_type": "CLIPLoader", "inputs": { "clip_name": H3_CLIP_NAME, "type": "minimax", "device": "default" } },
        "5": { "class_type": "VAELoader", "inputs": { "vae_name": H3_VIDEO_VAE } },
        "50": { "class_type": "LoadImage", "inputs": { "image": "first.png" } },
        "70": { "class_type": "LoadImage", "inputs": { "image": "ref0.png" } },
        "7": { "class_type": "MiniMaxH3ReferenceToVideo", "inputs": { "clip": ["4", 0], "vae": ["5", 0], "ref_image_size": "match", "ref_images.ref_image_0": ["70", 0], "prompt": "Quiet dusk light.", "width": 672, "height": 384, "length": 73 } },
        "80": { "class_type": "MiniMaxH3AddGuide", "inputs": { "positive": ["7", 0], "latent": ["7", 1], "vae": ["5", 0], "image": ["50", 0], "frame_idx": 0 } },
        "95": { "class_type": "LoadAudio", "inputs": { "audio": "voice.wav" } },
        "96": { "class_type": "VAELoader", "inputs": { "vae_name": H3_AUDIO_VAE } },
        "97": { "class_type": "MiniMaxH3AddGuide", "inputs": { "positive": ["80", 0], "latent": ["7", 1], "audio_vae": ["96", 0], "audio": ["95", 0], "frame_idx": 0 } },
        "8": { "class_type": "BasicGuider", "inputs": { "model": ["3", 0], "conditioning": ["97", 0] } },
        "9": { "class_type": "KSamplerSelect", "inputs": { "sampler_name": "res_multistep" } },
        "10": { "class_type": "BasicScheduler", "inputs": { "model": ["3", 0], "scheduler": "simple", "steps": 8, "denoise": 1.0 } },
        "11": { "class_type": "RandomNoise", "inputs": { "noise_seed": 22 } },
        "12": { "class_type": "SamplerCustomAdvanced", "inputs": { "noise": ["11", 0], "guider": ["8", 0], "sampler": ["9", 0], "sigmas": ["10", 0], "latent_image": ["7", 1] } },
        "14": { "class_type": "VAEDecodeTiled", "inputs": { "samples": ["12", 0], "vae": ["5", 0], "tile_size": 512, "overlap": 64, "temporal_size": 32, "temporal_overlap": 8 } },
        "18": { "class_type": "CreateVideo", "inputs": { "images": ["14", 0], "fps": 24.0 } },
        "19": { "class_type": "SaveVideo", "inputs": { "video": ["18", 0], "filename_prefix": "mg_film", "format": "auto", "codec": "auto" } }
    });
    assert_eq!(g8, expected_8, "8-step Ref2VA graph JSON must remain byte-identical to pre-0.0.36");
}

fn ffprobe_embedded_prompt(mp4: &Path) -> Option<Value> {
    let out = Command::new("ffprobe")
        .args([
            "-v",
            "quiet",
            "-show_entries",
            "format_tags=prompt",
            "-of",
            "default=nw=1:nk=1",
        ])
        .arg(mp4)
        .output()
        .ok()?;
    if !out.status.success() {
        return None;
    }
    let text = String::from_utf8(out.stdout).ok()?;
    let trimmed = text.trim();
    if trimmed.is_empty() {
        return None;
    }
    serde_json::from_str(trimmed).ok()
}

fn spec_from_embedded_graph(embedded: &Value) -> Option<(String, FilmGraphSpec)> {
    let nodes = embedded.as_object()?;
    let n7 = nodes.get("7")?.as_object()?;
    let class7 = n7.get("class_type")?.as_str()?;
    if class7 != "MiniMaxH3ReferenceToVideo" && class7 != "MiniMaxH3ImageToVideo" {
        return None;
    }
    // Skip graphs using controlnet (directive: control is not ported)
    if nodes.contains_key("90") || nodes.contains_key("93") {
        return None;
    }
    let in7 = n7.get("inputs")?.as_object()?;
    let prompt = in7.get("prompt")?.as_str()?.to_string();
    let width = in7.get("width")?.as_u64()? as u32;
    let height = in7.get("height")?.as_u64()? as u32;
    let frames = in7.get("length")?.as_u64()? as u32;
    let steps = nodes.get("10")?.get("inputs")?.get("steps")?.as_u64()? as u32;
    let seed = nodes.get("11")?.get("inputs")?.get("noise_seed")?.as_u64()?;

    let first_image = nodes
        .get("50")
        .and_then(|n| n.get("inputs"))
        .and_then(|i| i.get("image"))
        .and_then(Value::as_str)
        .map(str::to_string);
    let last_image = nodes
        .get("51")
        .and_then(|n| n.get("inputs"))
        .and_then(|i| i.get("image"))
        .and_then(Value::as_str)
        .map(str::to_string);
    let guide_video = nodes
        .get("60")
        .and_then(|n| n.get("inputs"))
        .and_then(|i| i.get("file"))
        .and_then(Value::as_str)
        .map(str::to_string);
    let voice_audio = nodes
        .get("95")
        .and_then(|n| n.get("inputs"))
        .and_then(|i| i.get("audio"))
        .and_then(Value::as_str)
        .map(str::to_string);

    let mut ref_images = Vec::new();
    for idx in 0..5 {
        let key = format!("7{idx}");
        if let Some(img) = nodes
            .get(&key)
            .and_then(|n| n.get("inputs"))
            .and_then(|i| i.get("image"))
            .and_then(Value::as_str)
        {
            ref_images.push(img.to_string());
        } else {
            break;
        }
    }

    let mut combo_parts = Vec::new();
    if first_image.is_some() {
        combo_parts.push("first".to_string());
    }
    if last_image.is_some() {
        combo_parts.push("last".to_string());
    }
    if guide_video.is_some() {
        combo_parts.push("guide".to_string());
    }
    if !ref_images.is_empty() {
        combo_parts.push(format!("refs={}", ref_images.len()));
    }
    if voice_audio.is_some() {
        combo_parts.push("voice".to_string());
    }
    if combo_parts.is_empty() {
        combo_parts.push("none".to_string());
    }
    combo_parts.push(format!("steps={steps}"));
    combo_parts.push(if class7 == "MiniMaxH3ReferenceToVideo" {
        "ref2va".to_string()
    } else {
        "fl2va".to_string()
    });
    let combo_key = combo_parts.join("+");

    let spec = FilmGraphSpec {
        prompt,
        seed,
        width,
        height,
        frames,
        steps,
        first_image,
        last_image,
        guide_video,
        ref_images,
        voice_audio,
        filename_prefix: "vcue_compare".to_string(),
    };
    Some((combo_key, spec))
}

fn collect_mp4_files(dir: &Path, out: &mut Vec<PathBuf>) {
    let Ok(rd) = std::fs::read_dir(dir) else {
        return;
    };
    let mut entries: Vec<PathBuf> = rd.filter_map(|e| e.ok().map(|e| e.path())).collect();
    entries.sort();
    for p in entries {
        if p.is_dir() {
            collect_mp4_files(&p, out);
        } else if p.extension().and_then(|e| e.to_str()) == Some("mp4") {
            out.push(p);
        }
    }
}

#[test]
fn compare_real_embedded_film_graphs_from_env() {
    let Ok(base_str) = std::env::var("VCUE_GEN09_COMPARE_DIR") else {
        return;
    };
    let base = PathBuf::from(base_str);
    assert!(base.is_dir(), "VCUE_GEN09_COMPARE_DIR does not exist: {}", base.display());

    let mut candidates = Vec::new();
    for sub in ["films_try/r3", "talk", "films", "films_old", "films_v1", "films_try", "try_direct"] {
        let p = base.join(sub);
        if p.is_dir() {
            collect_mp4_files(&p, &mut candidates);
        }
    }
    if let Some(parent) = base.parent() {
        let sibling_out = parent.join("00009_motion_guide_compare/out");
        if sibling_out.is_dir() {
            collect_mp4_files(&sibling_out, &mut candidates);
        }
    }
    let mut seen_paths = std::collections::BTreeSet::new();
    candidates.retain(|p| seen_paths.insert(p.clone()));

    let mut compared_by_combo: BTreeMap<String, String> = BTreeMap::new();
    let mut talk_matches: Vec<String> = Vec::new();
    let mut r3_matches: Vec<String> = Vec::new();
    let mut total_compared = 0usize;
    let mut skipped_non_grid = 0usize;

    for mp4 in &candidates {
        let Some(embedded) = ffprobe_embedded_prompt(mp4) else {
            continue;
        };
        let Some((combo_key, spec)) = spec_from_embedded_graph(&embedded) else {
            continue;
        };
        if !is_valid_h3_frame_count(spec.frames) {
            skipped_non_grid += 1;
            continue;
        }
        let rel = mp4
            .strip_prefix(&base)
            .map(|r| r.display().to_string())
            .unwrap_or_else(|_| mp4.display().to_string());
        let is_talk_sample = rel.starts_with("talk/") && talk_matches.len() < 4;
        let is_r3_sample = rel.starts_with("films_try/r3/") && r3_matches.len() < 4;
        let already_have = compared_by_combo.contains_key(&combo_key);
        if already_have && !rel.starts_with("films/") && !is_talk_sample && !is_r3_sample {
            continue;
        }
        let built = build_film_graph(&spec).unwrap_or_else(|e| {
            panic!("build_film_graph failed for {rel} ({combo_key}): {e}");
        });
        let norm_embedded = normalize_graph_for_comparison(&embedded);
        let norm_built = normalize_graph_for_comparison(&built);
        assert_eq!(
            norm_built, norm_embedded,
            "graph mismatch for {rel} ({combo_key})"
        );
        if rel.starts_with("talk/") && talk_matches.len() < 4 {
            talk_matches.push(format!("[{combo_key}] {rel}"));
        }
        if rel.starts_with("films_try/r3/") && r3_matches.len() < 4 {
            r3_matches.push(format!("[{combo_key}] {rel}"));
        }
        compared_by_combo.entry(combo_key).or_insert(rel);
        total_compared += 1;
    }

    eprintln!(
        "=== Film Graph Comparison Summary: {total_compared} files verified across {} combinations (skipped_non_5_plus_17k={skipped_non_grid}) ===",
        compared_by_combo.len()
    );
    for (combo, sample) in &compared_by_combo {
        eprintln!("  MATCH [{combo}] <- {sample}");
    }
    for m in &r3_matches {
        eprintln!("  R3_MATCH {m}");
    }
    for m in &talk_matches {
        eprintln!("  TALK_MATCH {m}");
    }
    assert!(
        compared_by_combo.len() >= 5,
        "expected at least 5 distinct film input combinations, found {}",
        compared_by_combo.len()
    );
}
