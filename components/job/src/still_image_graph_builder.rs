//! Qwen-Image-Edit ComfyUI still-image graph builder ported directly from `comfy.py::still()`.
//!
//! Builds the exact node graph for 1, 2, 3, or more reference images (`LoadImage` nodes `11`,
//! `12`, `13`, ... wired into `TextEncodeQwenImageEditPlus` as `image1`, `image2`, `image3`, ...),
//! plus a pure-Rust PNG `tEXt` chunk reader for comparing against existing generated PNGs.

use crate::film_graph_builder::validate_compiled_comfy_graph;
use crate::{JobError, JobResult};
use serde::{Deserialize, Serialize};
use serde_json::{json, Map, Value};

pub const STILL_UNET: &str = "qwen_image_edit_2511_fp8mixed.safetensors";
pub const STILL_LORA: &str = "Qwen-Image-Edit-2511-Lightning-4steps-V1.0-bf16.safetensors";
pub const STILL_CLIP: &str = "qwen_2.5_vl_7b_fp8_scaled.safetensors";
pub const STILL_VAE: &str = "qwen_image_vae.safetensors";

pub const DEFAULT_STILL_WIDTH: u32 = 1344;
pub const DEFAULT_STILL_HEIGHT: u32 = 768;
pub const DEFAULT_STILL_STEPS: u32 = 4;
pub const DEFAULT_STILL_FILENAME_PREFIX: &str = "mg_still";

/// Inputs for building a Qwen-Image-Edit ComfyUI still-image graph (`comfy.py::still()`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct StillImageGraphSpec {
    pub prompt: String,
    pub images: Vec<String>,
    pub seed: u64,
    pub width: u32,
    pub height: u32,
    pub filename_prefix: String,
}

impl StillImageGraphSpec {
    pub fn new(prompt: impl Into<String>, images: Vec<String>, seed: u64) -> Self {
        Self {
            prompt: prompt.into(),
            images,
            seed,
            width: DEFAULT_STILL_WIDTH,
            height: DEFAULT_STILL_HEIGHT,
            filename_prefix: DEFAULT_STILL_FILENAME_PREFIX.to_string(),
        }
    }
}

/// Validates a [`StillImageGraphSpec`] before constructing a ComfyUI graph.
pub fn validate_still_image_graph_spec(spec: &StillImageGraphSpec) -> JobResult<()> {
    if spec.prompt.trim().is_empty() {
        return Err(JobError::Task(
            "still graph refused: prompt must not be empty".to_string(),
        ));
    }
    if spec.prompt.contains("{{") || spec.prompt.contains("}}") {
        return Err(JobError::Task(
            "still graph refused: prompt contains unsubstituted '{{' or '}}' placeholder"
                .to_string(),
        ));
    }
    if spec.width == 0 || spec.height == 0 {
        return Err(JobError::Task(format!(
            "still graph refused: invalid dimensions {}x{}",
            spec.width, spec.height
        )));
    }
    for (idx, img) in spec.images.iter().enumerate() {
        if img.trim().is_empty() {
            return Err(JobError::Task(format!(
                "still graph refused: images[{idx}] filename must not be empty"
            )));
        }
        if img.contains("{{") || img.contains("}}") {
            return Err(JobError::Task(format!(
                "still graph refused: images[{idx}] contains unsubstituted placeholder '{img}'"
            )));
        }
    }
    if spec.filename_prefix.trim().is_empty() || spec.filename_prefix.contains("{{") {
        return Err(JobError::Task(
            "still graph refused: invalid filename_prefix".to_string(),
        ));
    }
    Ok(())
}

/// Builds a ComfyUI Qwen-Image-Edit prompt graph matching `comfy.py::still()` exactly.
pub fn build_still_image_graph(spec: &StillImageGraphSpec) -> JobResult<Value> {
    validate_still_image_graph_spec(spec)?;

    let mut nodes = Map::new();
    insert_node(
        &mut nodes,
        "1",
        "UNETLoader",
        json!({ "unet_name": STILL_UNET, "weight_dtype": "default" }),
    );
    insert_node(
        &mut nodes,
        "2",
        "LoraLoaderModelOnly",
        json!({ "model": ["1", 0], "lora_name": STILL_LORA, "strength_model": 1.0 }),
    );
    insert_node(
        &mut nodes,
        "3",
        "CLIPLoader",
        json!({ "clip_name": STILL_CLIP, "type": "qwen_image", "device": "default" }),
    );
    insert_node(
        &mut nodes,
        "4",
        "VAELoader",
        json!({ "vae_name": STILL_VAE }),
    );
    insert_node(
        &mut nodes,
        "5",
        "ModelSamplingAuraFlow",
        json!({ "model": ["2", 0], "shift": 3.1 }),
    );

    let mut node20_inputs = Map::new();
    node20_inputs.insert("clip".to_string(), json!(["3", 0]));
    node20_inputs.insert("prompt".to_string(), json!(spec.prompt));
    node20_inputs.insert("vae".to_string(), json!(["4", 0]));

    for (zero_idx, img) in spec.images.iter().enumerate() {
        let one_idx = zero_idx + 1;
        let node_id = format!("1{one_idx}");
        insert_node(&mut nodes, &node_id, "LoadImage", json!({ "image": img }));
        node20_inputs.insert(format!("image{one_idx}"), json!([node_id, 0]));
    }

    insert_node(
        &mut nodes,
        "20",
        "TextEncodeQwenImageEditPlus",
        Value::Object(node20_inputs),
    );
    insert_node(
        &mut nodes,
        "21",
        "FluxKontextMultiReferenceLatentMethod",
        json!({
            "conditioning": ["20", 0],
            "reference_latents_method": "index_timestep_zero"
        }),
    );
    insert_node(
        &mut nodes,
        "23",
        "CLIPTextEncode",
        json!({ "clip": ["3", 0], "text": "" }),
    );
    insert_node(
        &mut nodes,
        "24",
        "EmptySD3LatentImage",
        json!({ "width": spec.width, "height": spec.height, "batch_size": 1 }),
    );
    insert_node(
        &mut nodes,
        "25",
        "KSampler",
        json!({
            "model": ["5", 0],
            "seed": spec.seed,
            "steps": DEFAULT_STILL_STEPS,
            "cfg": 1.0,
            "sampler_name": "euler",
            "scheduler": "simple",
            "positive": ["21", 0],
            "negative": ["23", 0],
            "latent_image": ["24", 0],
            "denoise": 1.0
        }),
    );
    insert_node(
        &mut nodes,
        "26",
        "VAEDecode",
        json!({ "samples": ["25", 0], "vae": ["4", 0] }),
    );
    insert_node(
        &mut nodes,
        "27",
        "SaveImage",
        json!({ "images": ["26", 0], "filename_prefix": spec.filename_prefix }),
    );

    let graph = Value::Object(nodes);
    validate_compiled_comfy_graph(&graph)?;
    Ok(graph)
}

fn insert_node(nodes: &mut Map<String, Value>, id: &str, class_type: &str, inputs: Value) {
    nodes.insert(
        id.to_string(),
        json!({
            "class_type": class_type,
            "inputs": inputs,
        }),
    );
}

/// Dispatches ComfyUI still-image graph construction to `qwen-edit` or `p-image-oss`.
/// Returns an explicit error for `ideogram-4.6` (which uses `Ideogram46EditRequest` instead).
pub fn build_still_graph_for_provider(
    provider: crate::still_providers::StillProviderKind,
    spec: &StillImageGraphSpec,
    quant_profile: crate::still_providers::PImageQuantProfile,
    upsample: bool,
) -> JobResult<Value> {
    match provider {
        crate::still_providers::StillProviderKind::QwenEdit => build_still_image_graph(spec),
        crate::still_providers::StillProviderKind::PImageOss => {
            let p_spec = crate::still_providers::PImageOssGraphSpec {
                prompt: spec.prompt.clone(),
                images: spec.images.clone(),
                seed: spec.seed,
                width: spec.width,
                height: spec.height,
                filename_prefix: spec.filename_prefix.clone(),
                quant_profile,
                upsample,
                weights: None,
            };
            crate::still_providers::build_p_image_oss_graph(&p_spec)
        }
        crate::still_providers::StillProviderKind::Ideogram46 => Err(JobError::Task(
            "ideogram-4.6 does not compile a ComfyUI node graph; use Ideogram46EditRequest".into(),
        )),
    }
}

/// Pure-Rust PNG `tEXt` chunk reader extracting ComfyUI's embedded `"prompt"` JSON, if present.
pub fn extract_png_embedded_prompt(png_bytes: &[u8]) -> Option<Value> {
    if png_bytes.len() < 8 || &png_bytes[0..8] != b"\x89PNG\r\n\x1a\n" {
        return None;
    }
    let mut off = 8usize;
    while off + 12 <= png_bytes.len() {
        let len = u32::from_be_bytes([
            png_bytes[off],
            png_bytes[off + 1],
            png_bytes[off + 2],
            png_bytes[off + 3],
        ]) as usize;
        let tag = &png_bytes[off + 4..off + 8];
        let data_start = off + 8;
        let data_end = data_start.checked_add(len)?;
        let chunk_end = data_end.checked_add(4)?;
        if chunk_end > png_bytes.len() {
            return None;
        }
        if tag == b"tEXt" {
            let data = &png_bytes[data_start..data_end];
            if let Some(nul) = data.iter().position(|&b| b == 0) {
                if &data[..nul] == b"prompt" {
                    if let Ok(text) = std::str::from_utf8(&data[nul + 1..]) {
                        if let Ok(val) = serde_json::from_str::<Value>(text) {
                            return Some(val);
                        }
                    }
                }
            }
        }
        if tag == b"IEND" {
            break;
        }
        off = chunk_end;
    }
    None
}
