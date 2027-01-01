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
    build_p_image_oss_graph, build_still_graph_for_provider, build_still_image_graph,
    extract_png_embedded_prompt, format_p_image_upsampler_template,
    normalize_graph_for_comparison, resolve_p_image_dimensions, validate_ideogram46_request,
    Ideogram46EditRequest, Ideogram46Transport, ModelCatalog, ModelStage, PImageOssGraphSpec,
    PImageQuantProfile, RegionBbox, StillImageGraphSpec, StillProviderKind,
    DEFAULT_STILL_HEIGHT, DEFAULT_STILL_STEPS, DEFAULT_STILL_WIDTH, P_IMAGE_4MP_DEFAULT,
    P_IMAGE_8MP_16X9, P_IMAGE_8MP_DEFAULT, P_IMAGE_MANUAL_SIGMAS, P_IMAGE_MAX_IMAGES,
    P_IMAGE_TEXT_ENCODER_BF16, P_IMAGE_TEXT_ENCODER_FP8, P_IMAGE_TEXT_ENCODER_INT8,
    P_IMAGE_TEXT_ENCODER_W4A8, P_IMAGE_UNET_BF16, P_IMAGE_UNET_FP8, P_IMAGE_UNET_INT8,
    P_IMAGE_UNET_W4A8, P_IMAGE_UPSAMPLER_BF16, P_IMAGE_UPSAMPLER_W4A8, P_IMAGE_VAE_BF16,
    P_IMAGE_VAE_INT8, STILL_CLIP, STILL_LORA, STILL_UNET, STILL_VAE,
};
use vcue_model::QualityTier;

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

#[test]
fn p_image_oss_graph_contract_profiles_upsample_and_max_images() {
    for count in [1usize, 2, 5, 8] {
        let imgs: Vec<String> = (1..=count).map(|i| format!("pic_{i}.png")).collect();
        let mut spec = PImageOssGraphSpec::new("Keep framing of <Picture 1>.", imgs, 42);
        spec.upsample = count % 2 == 1;
        spec.quant_profile = PImageQuantProfile::Int8;
        let g = build_p_image_oss_graph(&spec).expect("valid p-image-oss graph");

        assert_eq!(g["1"]["class_type"], "UNETLoader");
        assert_eq!(g["1"]["inputs"]["unet_name"], P_IMAGE_UNET_INT8);
        assert_eq!(g["2"]["class_type"], "MiniMaxH3SigmaShift");
        assert_eq!(g["2"]["inputs"]["shift_video"], 1);
        assert_eq!(g["2"]["inputs"]["shift_audio"], 1);
        assert_eq!(g["3"]["class_type"], "CLIPLoader");
        assert_eq!(g["3"]["inputs"]["clip_name"], P_IMAGE_TEXT_ENCODER_INT8);
        assert_eq!(g["3"]["inputs"]["type"], "minimax");
        assert_eq!(g["4"]["class_type"], "CLIPLoader");
        assert_eq!(g["4"]["inputs"]["clip_name"], P_IMAGE_UPSAMPLER_BF16);
        assert_eq!(g["4"]["inputs"]["type"], "minimax");
        assert_eq!(g["5"]["class_type"], "VAELoader");
        assert_eq!(g["5"]["inputs"]["vae_name"], P_IMAGE_VAE_INT8);

        assert_eq!(g["30"]["class_type"], "ImageScaleToTotalPixels");
        assert_eq!(g["30"]["inputs"]["megapixels"], 1.0);
        assert_eq!(g["31"]["class_type"], "ImageScaleToTotalPixels");
        assert_eq!(g["31"]["inputs"]["megapixels"], 4.0);
        assert_eq!(g["31"]["inputs"]["resolution_steps"], 32);
        assert_eq!(g["32"]["class_type"], "GetImageSize");
        assert_eq!(g["50"]["class_type"], "BatchImagesNode");
        assert_eq!(g["50"]["inputs"]["images.image0"], json!(["30", 0]));

        let tmpl = g["52"]["inputs"]["f_string"].as_str().unwrap();
        for i in 1..=count {
            let load_id = format!("1{i}");
            assert_eq!(g[&load_id]["class_type"], "LoadImage");
            assert!(
                tmpl.contains(&format!(
                    "<Picture {i}>: <|vision_start|><|image_pad|><|vision_end|>"
                )),
                "missing <Picture {i}> placeholder in {tmpl}"
            );
            if i == 1 {
                assert_eq!(g["60"]["inputs"]["images.image_1"], json!(["31", 0]));
            } else {
                let pad_id = format!("4{i}");
                assert_eq!(g[&pad_id]["class_type"], "ResizeAndPadImage");
                assert_eq!(g[&pad_id]["inputs"]["padding_color"], "white");
                assert_eq!(g[&pad_id]["inputs"]["interpolation"], "lanczos");
                assert_eq!(
                    g["50"]["inputs"][format!("images.image{}", i - 1)],
                    json!([pad_id, 0])
                );
                assert_eq!(
                    g["60"]["inputs"][format!("images.image_{i}")],
                    json!([load_id, 0])
                );
            }
        }
        assert!(tmpl.contains("Edit <Picture 1>. {a}<|im_end|>"));

        assert_eq!(g["53"]["class_type"], "TextGenerate");
        assert_eq!(g["53"]["inputs"]["sampling_mode"], "off");
        assert_eq!(g["53"]["inputs"]["thinking"], false);
        assert_eq!(g["53"]["inputs"]["max_length"], 3072);
        assert_eq!(g["54"]["class_type"], "ComfySwitchNode");
        assert_eq!(g["54"]["inputs"]["switch"], spec.upsample);
        assert_eq!(g["54"]["inputs"]["on_true"], json!(["53", 0]));
        assert_eq!(g["54"]["inputs"]["on_false"], json!(["51", 0]));
        assert_eq!(g["55"]["class_type"], "PreviewAny");

        assert_eq!(g["60"]["class_type"], "PH3ImageConditioning");
        assert_eq!(g["60"]["inputs"]["width"], P_IMAGE_8MP_DEFAULT.0);
        assert_eq!(g["60"]["inputs"]["height"], P_IMAGE_8MP_DEFAULT.1);
        assert_eq!(g["70"]["class_type"], "BasicGuider");
        assert_eq!(g["71"]["inputs"]["sampler_name"], "euler");
        assert_eq!(g["72"]["class_type"], "ManualSigmas");
        assert_eq!(g["72"]["inputs"]["sigmas"], P_IMAGE_MANUAL_SIGMAS);
        assert_eq!(g["73"]["inputs"]["noise_seed"], 42);
        assert_eq!(g["74"]["class_type"], "SamplerCustomAdvanced");
        assert_eq!(g["74"]["inputs"]["latent_image"], json!(["60", 1]));
        assert_eq!(g["75"]["class_type"], "VAEDecode");
        assert_eq!(g["76"]["class_type"], "SaveImage");
    }

    // All 4 quantization profiles resolve exact runbook weights
    for (profile, unet, te, up, vae) in [
        (
            PImageQuantProfile::Bf16,
            P_IMAGE_UNET_BF16,
            P_IMAGE_TEXT_ENCODER_BF16,
            P_IMAGE_UPSAMPLER_BF16,
            P_IMAGE_VAE_BF16,
        ),
        (
            PImageQuantProfile::Int8,
            P_IMAGE_UNET_INT8,
            P_IMAGE_TEXT_ENCODER_INT8,
            P_IMAGE_UPSAMPLER_BF16,
            P_IMAGE_VAE_INT8,
        ),
        (
            PImageQuantProfile::Fp8,
            P_IMAGE_UNET_FP8,
            P_IMAGE_TEXT_ENCODER_FP8,
            P_IMAGE_UPSAMPLER_BF16,
            P_IMAGE_VAE_INT8,
        ),
        (
            PImageQuantProfile::W4a8,
            P_IMAGE_UNET_W4A8,
            P_IMAGE_TEXT_ENCODER_W4A8,
            P_IMAGE_UPSAMPLER_W4A8,
            P_IMAGE_VAE_INT8,
        ),
    ] {
        let mut spec = PImageOssGraphSpec::new("Test.", vec!["a.png".into()], 1);
        spec.quant_profile = profile;
        let g = build_p_image_oss_graph(&spec).unwrap();
        assert_eq!(g["1"]["inputs"]["unet_name"], unet);
        assert_eq!(g["3"]["inputs"]["clip_name"], te);
        assert_eq!(g["4"]["inputs"]["clip_name"], up);
        assert_eq!(g["5"]["inputs"]["vae_name"], vae);
    }

    // Max 8 images enforced (> 8 and 0 refused)
    assert!(format_p_image_upsampler_template(0).is_err());
    assert!(format_p_image_upsampler_template(P_IMAGE_MAX_IMAGES + 1).is_err());
    let nine: Vec<String> = (1..=9).map(|i| format!("img_{i}.png")).collect();
    let err = build_p_image_oss_graph(&PImageOssGraphSpec::new("Nine.", nine, 1))
        .expect_err("9 images must be refused")
        .to_string();
    assert!(err.contains("1..=8"));

    // Dimensions resolution (4MP, 8MP, explicit multiples of 32, reject non-multiple-of-32)
    assert_eq!(resolve_p_image_dimensions(Some(4), None, None).unwrap(), P_IMAGE_4MP_DEFAULT);
    assert_eq!(resolve_p_image_dimensions(Some(8), None, None).unwrap(), P_IMAGE_8MP_DEFAULT);
    assert_eq!(
        resolve_p_image_dimensions(None, Some(P_IMAGE_8MP_16X9.0), Some(P_IMAGE_8MP_16X9.1)).unwrap(),
        P_IMAGE_8MP_16X9
    );
    assert!(resolve_p_image_dimensions(None, Some(1000), Some(1024)).is_err());
    assert!(resolve_p_image_dimensions(Some(12), None, None).is_err());
}

#[test]
fn provider_dispatch_catalog_resolution_and_ideogram46_contract() {
    // qwen-edit remains identical through unified dispatcher
    let q_spec = StillImageGraphSpec::new("Portrait.", vec!["a.png".into()], 9);
    let direct = build_still_image_graph(&q_spec).unwrap();
    let via_dispatch =
        build_still_graph_for_provider(StillProviderKind::QwenEdit, &q_spec, PImageQuantProfile::Int8, false)
            .unwrap();
    assert_eq!(direct, via_dispatch);

    // ideogram-4.6 does not compile a ComfyUI node graph
    assert!(build_still_graph_for_provider(
        StillProviderKind::Ideogram46,
        &q_spec,
        PImageQuantProfile::Int8,
        false
    )
    .is_err());

    // Catalog fallback -> QwenEdit; customized model_id/workflow -> PImageOss / Ideogram46
    let mut cat = ModelCatalog::default_pre_gpu();
    assert_eq!(
        StillProviderKind::resolve_from_catalog(&cat, ModelStage::ShotKeyframe, QualityTier::Standard),
        (StillProviderKind::QwenEdit, None)
    );
    cat.profile_mut(ModelStage::ShotKeyframe, QualityTier::Standard)
        .unwrap()
        .model_id = "p-image-oss-fp8".to_string();
    assert_eq!(
        StillProviderKind::resolve_from_catalog(&cat, ModelStage::ShotKeyframe, QualityTier::Standard),
        (StillProviderKind::PImageOss, Some(PImageQuantProfile::Fp8))
    );
    cat.profile_mut(ModelStage::ShotKeyframe, QualityTier::Highlight)
        .unwrap()
        .workflow_template = "workflows/ideogram-4.6-inpaint.json".to_string();
    assert_eq!(
        StillProviderKind::resolve_from_catalog(&cat, ModelStage::ShotKeyframe, QualityTier::Highlight),
        (StillProviderKind::Ideogram46, None)
    );

    // Ideogram 4.6 contract validation
    let valid_req = Ideogram46EditRequest {
        base_image: PathBuf::from("/work/base.png"),
        mask_image: Some(PathBuf::from("/work/mask.png")),
        reference_images: vec![PathBuf::from("/work/ref1.png")],
        prompt: "Fix left hand.".to_string(),
        region_bbox: Some(RegionBbox {
            x: 100,
            y: 200,
            width: 300,
            height: 250,
        }),
        seed: 77,
        output_path: Some(PathBuf::from("/work/out.png")),
        endpoint: Some("http://127.0.0.1:18300".to_string()),
        transport: Some(Ideogram46Transport::OfflineCommand {
            program: "ideogram-local".to_string(),
            args: vec!["--offline".to_string()],
        }),
    };
    validate_ideogram46_request(&valid_req).expect("valid ideogram-4.6 request");

    let mut bad_bbox = valid_req.clone();
    bad_bbox.region_bbox = Some(RegionBbox { x: 0, y: 0, width: 0, height: 64 });
    assert!(validate_ideogram46_request(&bad_bbox).is_err());

    let mut bad_ep = valid_req;
    bad_ep.endpoint = Some("ftp://invalid".to_string());
    assert!(validate_ideogram46_request(&bad_ep).is_err());
}
