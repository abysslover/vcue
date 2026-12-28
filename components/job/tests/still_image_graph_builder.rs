//! Unit, contract, and env-gated real-PNG/job comparison tests for `still_image_graph_builder`.
//!
//! Zero episode-specific prompts or media live in this file. When `VCUE_GEN09_COMPARE_DIR` is
//! set in the environment, `compare_real_still_jobs_and_pngs_from_env` reads `jobs/*.json` still
//! entries (with 1, 2, and 3 reference images) AND the produced PNGs' embedded `prompt` JSON,
//! builds the graph with `build_still_image_graph`, and asserts 100% normalized equality.

use serde_json::{json, Value};
use std::collections::BTreeMap;
use std::fs;
use std::path::PathBuf;
use vcue_job::{
    build_still_image_graph, extract_png_embedded_prompt, normalize_graph_for_comparison,
    StillImageGraphSpec, DEFAULT_STILL_HEIGHT, DEFAULT_STILL_STEPS, DEFAULT_STILL_WIDTH,
    STILL_CLIP, STILL_LORA, STILL_UNET, STILL_VAE,
};

#[test]
fn still_graph_supports_1_2_3_and_4_reference_images() {
    for count in [1usize, 2, 3, 4] {
        let imgs: Vec<String> = (1..=count).map(|i| format!("img_{i}.png")).collect();
        let spec = StillImageGraphSpec::new("Keep photograph. Change lighting.", imgs, 601);
        let g = build_still_image_graph(&spec).expect("valid still graph");

        assert_eq!(g["1"]["inputs"]["unet_name"], STILL_UNET);
        assert_eq!(g["2"]["inputs"]["lora_name"], STILL_LORA);
        assert_eq!(g["2"]["inputs"]["strength_model"], 1.0);
        assert_eq!(g["3"]["inputs"]["clip_name"], STILL_CLIP);
        assert_eq!(g["3"]["inputs"]["type"], "qwen_image");
        assert_eq!(g["4"]["inputs"]["vae_name"], STILL_VAE);
        assert_eq!(g["5"]["inputs"]["shift"], 3.1);

        for i in 1..=count {
            let nid = format!("1{i}");
            assert_eq!(g[&nid]["class_type"], "LoadImage");
            assert_eq!(g[&nid]["inputs"]["image"], format!("img_{i}.png"));
            assert_eq!(g["20"]["inputs"][format!("image{i}")], json!([nid, 0]));
        }
        assert!(g["20"]["inputs"].get(format!("image{}", count + 1)).is_none());
        assert_eq!(
            g["21"]["inputs"]["reference_latents_method"],
            "index_timestep_zero"
        );
        assert_eq!(g["23"]["inputs"]["text"], "");
        assert_eq!(g["24"]["inputs"]["width"], DEFAULT_STILL_WIDTH);
        assert_eq!(g["24"]["inputs"]["height"], DEFAULT_STILL_HEIGHT);
        assert_eq!(g["24"]["inputs"]["batch_size"], 1);
        assert_eq!(g["25"]["inputs"]["seed"], 601);
        assert_eq!(g["25"]["inputs"]["steps"], DEFAULT_STILL_STEPS);
        assert_eq!(g["25"]["inputs"]["cfg"], 1.0);
        assert_eq!(g["25"]["inputs"]["sampler_name"], "euler");
        assert_eq!(g["25"]["inputs"]["scheduler"], "simple");
        assert_eq!(g["25"]["inputs"]["denoise"], 1.0);
        assert_eq!(g["26"]["class_type"], "VAEDecode");
        assert_eq!(g["27"]["class_type"], "SaveImage");
    }
}

#[test]
fn still_graph_custom_dimensions_and_refusals() {
    let mut spec = StillImageGraphSpec::new("Portrait study.", vec!["a.png".into()], 7);
    spec.width = 768;
    spec.height = 1344;
    let g = build_still_image_graph(&spec).expect("custom dims");
    assert_eq!(g["24"]["inputs"]["width"], 768);
    assert_eq!(g["24"]["inputs"]["height"], 1344);

    assert!(build_still_image_graph(&StillImageGraphSpec::new("   ", vec!["a.png".into()], 1)).is_err());
    assert!(build_still_image_graph(&StillImageGraphSpec::new("bad {{var}}", vec!["a.png".into()], 1)).is_err());
    assert!(build_still_image_graph(&StillImageGraphSpec::new("ok", vec!["".into()], 1)).is_err());
    let mut zero_dim = StillImageGraphSpec::new("ok", vec!["a.png".into()], 1);
    zero_dim.width = 0;
    assert!(build_still_image_graph(&zero_dim).is_err());
}

#[test]
fn compare_real_still_jobs_and_pngs_from_env() {
    let Ok(base_str) = std::env::var("VCUE_GEN09_COMPARE_DIR") else {
        return;
    };
    let base = PathBuf::from(base_str);
    let jobs_dir = base.join("jobs");
    assert!(jobs_dir.is_dir(), "jobs dir missing under {}", base.display());

    let mut job_files: Vec<PathBuf> = fs::read_dir(&jobs_dir)
        .unwrap()
        .filter_map(|e| e.ok().map(|e| e.path()))
        .filter(|p| p.extension().and_then(|e| e.to_str()) == Some("json"))
        .collect();
    job_files.sort();

    // Map ref_count (1, 2, 3) -> matched (job_file, out_png)
    let mut matched_by_refs: BTreeMap<usize, Vec<(String, String)>> = BTreeMap::new();
    let mut total_compared = 0usize;

    for jf in &job_files {
        let Ok(raw) = fs::read_to_string(jf) else {
            continue;
        };
        let Ok(items) = serde_json::from_str::<Vec<Value>>(&raw) else {
            continue;
        };
        let jf_name = jf
            .file_name()
            .and_then(|s| s.to_str())
            .unwrap_or("")
            .to_string();

        for item in &items {
            if item.get("make").and_then(Value::as_str) != Some("still") {
                continue;
            }
            let Some(out_rel) = item.get("out").and_then(Value::as_str) else {
                continue;
            };
            let out_abs = base.join(out_rel);
            if !out_abs.is_file() {
                continue;
            }
            let Some(args) = item.get("args").and_then(Value::as_object) else {
                continue;
            };
            let Some(prompt) = args.get("prompt").and_then(Value::as_str) else {
                continue;
            };
            let Some(seed) = args.get("seed").and_then(Value::as_u64) else {
                continue;
            };
            let Some(images_arr) = args.get("images").and_then(Value::as_array) else {
                continue;
            };
            let ref_count = images_arr.len();
            if matched_by_refs
                .get(&ref_count)
                .map(|v| v.len() >= 5)
                .unwrap_or(false)
            {
                continue;
            }
            let Ok(png_bytes) = fs::read(&out_abs) else {
                continue;
            };
            let Some(embedded) = extract_png_embedded_prompt(&png_bytes) else {
                continue;
            };
            // Ensure this PNG was actually produced by this job's seed (not overwritten later by a different job)
            if embedded["25"]["inputs"]["seed"].as_u64() != Some(seed) {
                continue;
            }
            if embedded["20"]["inputs"]["prompt"].as_str() != Some(prompt) {
                continue;
            }
            // Skip head() outputs (which add node "6" LoraLoaderModelOnly for BFS Head V5)
            if embedded.get("6").is_some() {
                continue;
            }

            let width = args
                .get("w")
                .and_then(Value::as_u64)
                .map(|v| v as u32)
                .unwrap_or(DEFAULT_STILL_WIDTH);
            let height = args
                .get("h")
                .and_then(Value::as_u64)
                .map(|v| v as u32)
                .unwrap_or(DEFAULT_STILL_HEIGHT);
            let placeholder_imgs: Vec<String> = (1..=ref_count)
                .map(|i| format!("placeholder_{i}.png"))
                .collect();
            let mut spec = StillImageGraphSpec::new(prompt, placeholder_imgs, seed);
            spec.width = width;
            spec.height = height;
            let built = build_still_image_graph(&spec).unwrap_or_else(|e| {
                panic!("build_still_image_graph failed for {jf_name} -> {out_rel}: {e}")
            });

            assert_eq!(
                normalize_graph_for_comparison(&built),
                normalize_graph_for_comparison(&embedded),
                "still graph mismatch for job {jf_name} -> {out_rel} (refs={ref_count})"
            );
            matched_by_refs
                .entry(ref_count)
                .or_default()
                .push((jf_name.clone(), out_rel.to_string()));
            total_compared += 1;
        }
    }

    eprintln!("=== Still Graph Comparison Summary: {total_compared} PNGs verified ===");
    for (refs, list) in &matched_by_refs {
        for (jf, out_rel) in list {
            eprintln!("  MATCH [refs={refs}] job=jobs/{jf} -> {out_rel}");
        }
    }
    for required in [1usize, 2, 3] {
        assert!(
            matched_by_refs.contains_key(&required),
            "expected at least 1 real still comparison for refs={required}"
        );
    }
}
