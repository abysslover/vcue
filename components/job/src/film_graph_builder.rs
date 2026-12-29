//! MiniMax H3 ComfyUI film graph builder ported directly from `comfy.py::film()`.
//!
//! Builds dynamic node graphs supporting:
//! - Ref2VA mode (when `guide_video` or any `ref_images` are present) vs FL2VA mode (when neither
//!   is present), selecting 4-step or 8-step turbo LoRAs to match `steps`.
//! - Exact conditioning chain order: `7` -> first frame `80` (`frame_idx: 0`) -> last frame `81`
//!   (`frame_idx: frames - 1`) -> voice `97` (`frame_idx: 0`) -> `8` (`BasicGuider`).
//! - Pre-submission graph validation rejecting invalid `5 + 17k` frame counts, empty prompts,
//!   empty media filenames, >5 reference images, or unsubstituted `{{` template placeholders.

use crate::{JobError, JobResult};
use serde::{Deserialize, Serialize};
use serde_json::{json, Map, Value};

pub const MAX_FILM_REF_IMAGES: usize = 5;
pub const DEFAULT_FILM_FILENAME_PREFIX: &str = "mg_film";

pub const REF2VA_UNET: &str = "minimax_h3_ref2va_pruned_int8_convrot.safetensors";
pub const REF2VA_LORA_4STEP: &str = "minimax_h3_ref2v_turbo_4step_v0.1_comfyui_bf16.safetensors";
pub const REF2VA_LORA_8STEP: &str =
    "minimax_h3_ref2v_turbo_8step_v1.0_768p_comfyui_resized_avg_rank_64_bf16.safetensors";

pub const FL2VA_UNET: &str = "minimax_h3_fl2va_pruned_int8_convrot.safetensors";
pub const FL2VA_LORA_4STEP: &str = "minimax_h3_fl2v_turbo_4step_v1.0_768p_comfyui_bf16.safetensors";
pub const FL2VA_LORA_8STEP: &str = "minimax_h3_fl2v_turbo_8step_v1.0_comfyui_bf16.safetensors";

pub const H3_CLIP_NAME: &str = "H3/qwen3vl_32b_h3_ultra_uncensored_heretic_int8_convrot.safetensors";
pub const H3_VIDEO_VAE: &str = "minimax_h3_video_vae_fp16.safetensors";
pub const H3_AUDIO_VAE: &str = "minimax_h3_audio_vae_fp32.safetensors";

/// Inputs for building a MiniMax H3 film generation ComfyUI graph (`comfy.py::film()`).
/// All media fields hold the ComfyUI server-side input filenames (already uploaded or
/// content-addressed dry-run placeholders).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FilmGraphSpec {
    pub prompt: String,
    pub seed: u64,
    pub width: u32,
    pub height: u32,
    pub frames: u32,
    pub steps: u32,
    pub first_image: Option<String>,
    pub last_image: Option<String>,
    pub guide_video: Option<String>,
    pub ref_images: Vec<String>,
    pub voice_audio: Option<String>,
    pub filename_prefix: String,
}

impl FilmGraphSpec {
    pub fn new(prompt: impl Into<String>, seed: u64, width: u32, height: u32, frames: u32, steps: u32) -> Self {
        Self {
            prompt: prompt.into(),
            seed,
            width,
            height,
            frames,
            steps,
            first_image: None,
            last_image: None,
            guide_video: None,
            ref_images: Vec::new(),
            voice_audio: None,
            filename_prefix: DEFAULT_FILM_FILENAME_PREFIX.to_string(),
        }
    }

    /// Returns `true` when Ref2VA is selected (`guide_video` or at least one `ref_images` entry).
    pub fn uses_ref2va(&self) -> bool {
        self.guide_video.is_some() || !self.ref_images.is_empty()
    }
}

pub const ENGINE_MINIMAX_H3_REF2VA: &str = "comfyui:minimax_h3_ref2va";
pub const ENGINE_MINIMAX_H3_FL2VA: &str = "comfyui:minimax_h3_fl2va";

/// Returns the canonical `Recipe.engine` string for a MiniMax H3 film workflow.
pub fn film_recipe_engine(uses_ref2va: bool) -> &'static str {
    if uses_ref2va {
        ENGINE_MINIMAX_H3_REF2VA
    } else {
        ENGINE_MINIMAX_H3_FL2VA
    }
}

/// Returns the canonical `Recipe.engine` string for a MiniMax H3 film workflow from its
/// recorded `RoleBoundInput` entries (`guide_video` or any `ref:*` selects Ref2VA).
pub fn film_recipe_engine_from_roles(role_inputs: &[vcue_model::RoleBoundInput]) -> &'static str {
    let uses_ref2va = role_inputs
        .iter()
        .any(|r| r.role == "guide_video" || r.role.starts_with("ref:"));
    film_recipe_engine(uses_ref2va)
}

/// MiniMax H3 requires frame counts on the `5 + 17k` latent grid (5, 22, 39, 56, 73, 90, ...).
pub fn is_valid_h3_frame_count(frames: u32) -> bool {
    frames >= 5 && (frames - 5) % 17 == 0
}

/// Valid MiniMax H3 film step counts: 4-step turbo, 8-step turbo, or 20-step final (no LoRA).
pub fn is_valid_film_steps(steps: u32) -> bool {
    matches!(steps, 4 | 8 | 20)
}

fn validate_non_empty_filename(label: &str, name: &str) -> JobResult<()> {
    if name.trim().is_empty() {
        return Err(JobError::Task(format!(
            "film graph {label} filename must not be empty"
        )));
    }
    if name.contains("{{") || name.contains("}}") {
        return Err(JobError::Task(format!(
            "film graph {label} filename contains unsubstituted placeholder: '{name}'"
        )));
    }
    Ok(())
}

/// Validates all parameters of a [`FilmGraphSpec`] before constructing a ComfyUI graph.
pub fn validate_film_graph_spec(spec: &FilmGraphSpec) -> JobResult<()> {
    if spec.prompt.trim().is_empty() {
        return Err(JobError::Task(
            "film graph refused: prompt must not be empty".to_string(),
        ));
    }
    if spec.prompt.contains("{{") || spec.prompt.contains("}}") {
        return Err(JobError::Task(
            "film graph refused: prompt contains unsubstituted '{{' or '}}' placeholder".to_string(),
        ));
    }
    if spec.width == 0 || spec.height == 0 {
        return Err(JobError::Task(format!(
            "film graph refused: invalid dimensions {}x{}",
            spec.width, spec.height
        )));
    }
    if !is_valid_h3_frame_count(spec.frames) {
        return Err(JobError::Task(format!(
            "film graph refused: frame count {} does not satisfy 5 + 17k (valid e.g. 5, 22, 39, 56, 73, 90, 107, ...)",
            spec.frames
        )));
    }
    if !is_valid_film_steps(spec.steps) {
        return Err(JobError::Task(format!(
            "film graph refused: steps must be 4, 8, or 20 (got {})",
            spec.steps
        )));
    }
    if spec.steps == 20 {
        if !spec.ref_images.is_empty() {
            return Err(JobError::Task(
                "film graph refused: 20-step final mode does not support ref_images (FL2VA first[+last]+voice only)".to_string(),
            ));
        }
        if spec.guide_video.is_some() {
            return Err(JobError::Task(
                "film graph refused: 20-step final mode does not support guide_video (FL2VA first[+last]+voice only)".to_string(),
            ));
        }
        if spec.first_image.is_none() {
            return Err(JobError::Task(
                "film graph refused: 20-step final mode requires first_image".to_string(),
            ));
        }
        if spec.voice_audio.is_none() {
            return Err(JobError::Task(
                "film graph refused: 20-step final mode requires voice_audio".to_string(),
            ));
        }
    }
    if spec.ref_images.len() > MAX_FILM_REF_IMAGES {
        return Err(JobError::Task(format!(
            "film graph refused: {} reference images exceeds maximum of {MAX_FILM_REF_IMAGES}",
            spec.ref_images.len()
        )));
    }
    if let Some(ref first) = spec.first_image {
        validate_non_empty_filename("first_image", first)?;
    }
    if let Some(ref last) = spec.last_image {
        validate_non_empty_filename("last_image", last)?;
    }
    if let Some(ref guide) = spec.guide_video {
        validate_non_empty_filename("guide_video", guide)?;
    }
    for (idx, r) in spec.ref_images.iter().enumerate() {
        validate_non_empty_filename(&format!("ref_images[{idx}]"), r)?;
    }
    if let Some(ref voice) = spec.voice_audio {
        validate_non_empty_filename("voice_audio", voice)?;
    }
    validate_non_empty_filename("filename_prefix", &spec.filename_prefix)?;
    Ok(())
}

/// Builds a ComfyUI MiniMax H3 film prompt graph matching `comfy.py::film()` exactly.
pub fn build_film_graph(spec: &FilmGraphSpec) -> JobResult<Value> {
    validate_film_graph_spec(spec)?;

    let is_final_20 = spec.steps == 20;
    let use_ref2va = !is_final_20 && spec.uses_ref2va();
    let unet = if use_ref2va { REF2VA_UNET } else { FL2VA_UNET };

    let mut nodes = Map::new();
    insert_node(
        &mut nodes,
        "1",
        "UNETLoader",
        json!({ "unet_name": unet, "weight_dtype": "default" }),
    );
    if is_final_20 {
        insert_node(
            &mut nodes,
            "3",
            "MiniMaxH3SigmaShift",
            json!({ "model": ["1", 0], "shift_video": 12.0, "shift_audio": 3.0 }),
        );
    } else {
        let lora = if use_ref2va {
            if spec.steps == 8 { REF2VA_LORA_8STEP } else { REF2VA_LORA_4STEP }
        } else if spec.steps == 8 {
            FL2VA_LORA_8STEP
        } else {
            FL2VA_LORA_4STEP
        };
        insert_node(
            &mut nodes,
            "2",
            "LoraLoaderModelOnly",
            json!({ "model": ["1", 0], "lora_name": lora, "strength_model": 1.0 }),
        );
        insert_node(
            &mut nodes,
            "3",
            "MiniMaxH3SigmaShift",
            json!({ "model": ["2", 0], "shift_video": 6.0, "shift_audio": 3.0 }),
        );
    }
    insert_node(
        &mut nodes,
        "4",
        "CLIPLoader",
        json!({ "clip_name": H3_CLIP_NAME, "type": "minimax", "device": "default" }),
    );
    insert_node(
        &mut nodes,
        "5",
        "VAELoader",
        json!({ "vae_name": H3_VIDEO_VAE }),
    );

    if let Some(ref first) = spec.first_image {
        insert_node(&mut nodes, "50", "LoadImage", json!({ "image": first }));
    }
    if let Some(ref last) = spec.last_image {
        insert_node(&mut nodes, "51", "LoadImage", json!({ "image": last }));
    }

    let mut cond = json!(["7", 0]);
    if use_ref2va {
        let mut node7_inputs = Map::new();
        node7_inputs.insert("clip".to_string(), json!(["4", 0]));
        node7_inputs.insert("vae".to_string(), json!(["5", 0]));
        node7_inputs.insert("ref_image_size".to_string(), json!("match"));

        if let Some(ref guide) = spec.guide_video {
            insert_node(&mut nodes, "60", "LoadVideo", json!({ "file": guide }));
            insert_node(
                &mut nodes,
                "61",
                "GetVideoComponents",
                json!({ "video": ["60", 0] }),
            );
            node7_inputs.insert("ref_videos.ref_video_0".to_string(), json!(["61", 0]));
        }
        for (idx, ref_img) in spec.ref_images.iter().enumerate() {
            let node_id = format!("7{idx}");
            insert_node(&mut nodes, &node_id, "LoadImage", json!({ "image": ref_img }));
            node7_inputs.insert(
                format!("ref_images.ref_image_{idx}"),
                json!([node_id, 0]),
            );
        }
        node7_inputs.insert("prompt".to_string(), json!(spec.prompt));
        node7_inputs.insert("width".to_string(), json!(spec.width));
        node7_inputs.insert("height".to_string(), json!(spec.height));
        node7_inputs.insert("length".to_string(), json!(spec.frames));
        insert_node(
            &mut nodes,
            "7",
            "MiniMaxH3ReferenceToVideo",
            Value::Object(node7_inputs),
        );

        if spec.first_image.is_some() {
            insert_node(
                &mut nodes,
                "80",
                "MiniMaxH3AddGuide",
                json!({
                    "positive": cond,
                    "latent": ["7", 1],
                    "vae": ["5", 0],
                    "image": ["50", 0],
                    "frame_idx": 0
                }),
            );
            cond = json!(["80", 0]);
        }
        if spec.last_image.is_some() {
            insert_node(
                &mut nodes,
                "81",
                "MiniMaxH3AddGuide",
                json!({
                    "positive": cond,
                    "latent": ["7", 1],
                    "vae": ["5", 0],
                    "image": ["51", 0],
                    "frame_idx": spec.frames - 1
                }),
            );
            cond = json!(["81", 0]);
        }
    } else {
        let mut node7_inputs = Map::new();
        node7_inputs.insert("clip".to_string(), json!(["4", 0]));
        node7_inputs.insert("vae".to_string(), json!(["5", 0]));
        node7_inputs.insert("prompt".to_string(), json!(spec.prompt));
        node7_inputs.insert("width".to_string(), json!(spec.width));
        node7_inputs.insert("height".to_string(), json!(spec.height));
        node7_inputs.insert("length".to_string(), json!(spec.frames));
        if spec.first_image.is_some() {
            node7_inputs.insert("first_frame".to_string(), json!(["50", 0]));
        }
        if spec.last_image.is_some() {
            node7_inputs.insert("last_frame".to_string(), json!(["51", 0]));
        }
        insert_node(
            &mut nodes,
            "7",
            "MiniMaxH3ImageToVideo",
            Value::Object(node7_inputs),
        );
    }

    if let Some(ref voice) = spec.voice_audio {
        insert_node(&mut nodes, "95", "LoadAudio", json!({ "audio": voice }));
        insert_node(
            &mut nodes,
            "96",
            "VAELoader",
            json!({ "vae_name": H3_AUDIO_VAE }),
        );
        insert_node(
            &mut nodes,
            "97",
            "MiniMaxH3AddGuide",
            json!({
                "positive": cond,
                "latent": ["7", 1],
                "audio_vae": ["96", 0],
                "audio": ["95", 0],
                "frame_idx": 0
            }),
        );
        cond = json!(["97", 0]);
    }

    insert_node(
        &mut nodes,
        "8",
        "BasicGuider",
        json!({ "model": ["3", 0], "conditioning": cond }),
    );
    insert_node(
        &mut nodes,
        "9",
        "KSamplerSelect",
        json!({ "sampler_name": if is_final_20 { "euler" } else { "res_multistep" } }),
    );
    insert_node(
        &mut nodes,
        "10",
        "BasicScheduler",
        json!({
            "model": ["3", 0],
            "scheduler": "simple",
            "steps": spec.steps,
            "denoise": 1.0
        }),
    );
    insert_node(
        &mut nodes,
        "11",
        "RandomNoise",
        json!({ "noise_seed": spec.seed }),
    );
    insert_node(
        &mut nodes,
        "12",
        "SamplerCustomAdvanced",
        json!({
            "noise": ["11", 0],
            "guider": ["8", 0],
            "sampler": ["9", 0],
            "sigmas": ["10", 0],
            "latent_image": ["7", 1]
        }),
    );
    insert_node(
        &mut nodes,
        "14",
        "VAEDecodeTiled",
        json!({
            "samples": ["12", 0],
            "vae": ["5", 0],
            "tile_size": 512,
            "overlap": 64,
            "temporal_size": 32,
            "temporal_overlap": 8
        }),
    );
    insert_node(
        &mut nodes,
        "18",
        "CreateVideo",
        json!({ "images": ["14", 0], "fps": 24.0 }),
    );
    let save_video_inputs = if is_final_20 {
        json!({
            "video": ["18", 0],
            "filename_prefix": spec.filename_prefix,
            "format": "auto",
            "format.codec": "auto"
        })
    } else {
        json!({
            "video": ["18", 0],
            "filename_prefix": spec.filename_prefix,
            "format": "auto",
            "codec": "auto"
        })
    };
    insert_node(&mut nodes, "19", "SaveVideo", save_video_inputs);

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

/// Validates any compiled ComfyUI workflow graph (both builder-generated and template-substituted)
/// before submission:
/// - Rejects any unsubstituted `{{` placeholder anywhere in node inputs.
/// - Rejects empty media filenames on `LoadImage` (`image`), `LoadVideo` (`file`), and
///   `LoadAudio` (`audio`).
/// - Rejects empty `filename_prefix` on `SaveVideo` / `SaveImage`.
pub fn validate_compiled_comfy_graph(workflow: &Value) -> JobResult<()> {
    let Some(nodes) = workflow.as_object() else {
        return Err(JobError::Task(
            "compiled ComfyUI graph must be a JSON object".to_string(),
        ));
    };
    if nodes.is_empty() {
        return Err(JobError::Task(
            "compiled ComfyUI graph must not be empty".to_string(),
        ));
    }
    for (node_id, node) in nodes {
        let Some(node_obj) = node.as_object() else {
            return Err(JobError::Task(format!(
                "compiled ComfyUI graph node '{node_id}' must be a JSON object"
            )));
        };
        let class_type = node_obj
            .get("class_type")
            .and_then(Value::as_str)
            .unwrap_or("");
        let Some(inputs) = node_obj.get("inputs").and_then(Value::as_object) else {
            return Err(JobError::Task(format!(
                "compiled ComfyUI graph node '{node_id}' ({class_type}) missing inputs object"
            )));
        };
        for (key, val) in inputs {
            check_no_unsubstituted_placeholder(node_id, key, val)?;
        }
        match class_type {
            "LoadImage" => require_non_empty_input(node_id, class_type, inputs, "image")?,
            "LoadVideo" => require_non_empty_input(node_id, class_type, inputs, "file")?,
            "LoadAudio" => require_non_empty_input(node_id, class_type, inputs, "audio")?,
            "SaveVideo" | "SaveImage" => {
                require_non_empty_input(node_id, class_type, inputs, "filename_prefix")?
            }
            "MiniMaxH3ReferenceToVideo" | "MiniMaxH3ImageToVideo" => {
                require_non_empty_input(node_id, class_type, inputs, "prompt")?
            }
            _ => {}
        }
    }
    Ok(())
}

fn require_non_empty_input(
    node_id: &str,
    class_type: &str,
    inputs: &Map<String, Value>,
    key: &str,
) -> JobResult<()> {
    let val = inputs.get(key).and_then(Value::as_str).unwrap_or("");
    if val.trim().is_empty() {
        return Err(JobError::Task(format!(
            "compiled ComfyUI graph refused: node '{node_id}' ({class_type}) has empty '{key}'"
        )));
    }
    Ok(())
}

fn check_no_unsubstituted_placeholder(node_id: &str, key: &str, val: &Value) -> JobResult<()> {
    match val {
        Value::String(s) => {
            if s.contains("{{") {
                return Err(JobError::Task(format!(
                    "compiled ComfyUI graph refused: node '{node_id}' input '{key}' still contains unsubstituted '{{{{'"
                )));
            }
        }
        Value::Array(arr) => {
            for item in arr {
                check_no_unsubstituted_placeholder(node_id, key, item)?;
            }
        }
        Value::Object(map) => {
            for v in map.values() {
                check_no_unsubstituted_placeholder(node_id, key, v)?;
            }
        }
        _ => {}
    }
    Ok(())
}

/// Normalizes a ComfyUI prompt graph for structural comparison by stripping server-added
/// `"is_changed"` metadata and replacing uploaded media filenames and `filename_prefix` with
/// stable tokens (`"<FILE>"` / `"<PREFIX>"`).
pub fn normalize_graph_for_comparison(workflow: &Value) -> Value {
    let Some(nodes) = workflow.as_object() else {
        return workflow.clone();
    };
    let mut out = Map::new();
    for (node_id, node) in nodes {
        let Some(node_obj) = node.as_object() else {
            out.insert(node_id.clone(), node.clone());
            continue;
        };
        let class_type = node_obj
            .get("class_type")
            .and_then(Value::as_str)
            .unwrap_or("");
        let mut clean_node = Map::new();
        clean_node.insert("class_type".to_string(), json!(class_type));
        if let Some(inputs) = node_obj.get("inputs").and_then(Value::as_object) {
            let mut clean_inputs = inputs.clone();
            match class_type {
                "LoadImage" => {
                    if clean_inputs.contains_key("image") {
                        clean_inputs.insert("image".to_string(), json!("<FILE>"));
                    }
                }
                "LoadVideo" => {
                    if clean_inputs.contains_key("file") {
                        clean_inputs.insert("file".to_string(), json!("<FILE>"));
                    }
                }
                "LoadAudio" => {
                    if clean_inputs.contains_key("audio") {
                        clean_inputs.insert("audio".to_string(), json!("<FILE>"));
                    }
                }
                "SaveVideo" | "SaveImage" => {
                    if clean_inputs.contains_key("filename_prefix") {
                        clean_inputs.insert("filename_prefix".to_string(), json!("<PREFIX>"));
                    }
                }
                _ => {}
            }
            clean_node.insert("inputs".to_string(), Value::Object(clean_inputs));
        }
        out.insert(node_id.clone(), Value::Object(clean_node));
    }
    Value::Object(out)
}
