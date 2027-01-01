//! Pluggable still-image provider abstraction (`qwen-edit`, `p-image-oss`, `ideogram-4.6`).
//!
//! - `qwen-edit`: preserves the existing `Qwen-Image-Edit` ComfyUI graph builder unchanged.
//! - `p-image-oss`: builds the exact `PrunaAI/P-Image-OSS-Comfy` API workflow graph using
//!   standard ComfyUI nodes (`PH3ImageConditioning`, `ComfySwitchNode`, `TextGenerate`,
//!   `StringFormat`, `ImageScaleToTotalPixels`, `ResizeAndPadImage`, `BatchImagesNode`,
//!   `MiniMaxH3SigmaShift`, `ManualSigmas`, 8 steps, max 8 images = `image_1` + 7 refs).
//! - `ideogram-4.6`: offline / local HTTP regional-inpaint/edit backend contract
//!   (`Ideogram46EditRequest`) with strict validation and pure-std HTTP transport.

use crate::film_graph_builder::validate_compiled_comfy_graph;
use crate::http::parse_http_url;
use crate::models::{ModelCatalog, ModelStage};
use crate::{JobError, JobResult};
use serde::{Deserialize, Serialize};
use serde_json::{json, Map, Value};
use std::io::{Read, Write};
use std::net::{TcpStream, ToSocketAddrs};
use std::path::PathBuf;
use std::time::Duration;
use vcue_model::QualityTier;

/// Default manual sigma schedule from the official `P-Image-OSS-Comfy` edit workflow (8 steps).
pub const P_IMAGE_MANUAL_SIGMAS: &str =
    "1.0, 0.984753, 0.967905, 0.951688, 0.925372, 0.881923, 0.810083, 0.528718, 0.0";
pub const P_IMAGE_DEFAULT_STEPS: u32 = 8;
pub const P_IMAGE_MAX_IMAGES: usize = 8;
pub const P_IMAGE_UPSAMPLER_MAX_LENGTH: u32 = 3072;

pub const P_IMAGE_4MP_DEFAULT: (u32, u32) = (2720, 1536);
pub const P_IMAGE_4MP_SQUARE: (u32, u32) = (2048, 2048);
pub const P_IMAGE_8MP_DEFAULT: (u32, u32) = (3840, 2176);
pub const P_IMAGE_8MP_16X9: (u32, u32) = (3872, 2176);

pub const P_IMAGE_UNET_BF16: &str = "p-h3-image_bf16.safetensors";
pub const P_IMAGE_UNET_INT8: &str = "p-h3-image_int8_convrot.safetensors";
pub const P_IMAGE_UNET_FP8: &str = "p-h3-image_fp8.safetensors";
pub const P_IMAGE_UNET_W4A8: &str = "p-h3-image_w4a8.safetensors";

pub const P_IMAGE_TEXT_ENCODER_BF16: &str = "p-h3-image_text_encoder_bf16.safetensors";
pub const P_IMAGE_TEXT_ENCODER_INT8: &str = "p-h3-image_text_encoder_int8_convrot.safetensors";
pub const P_IMAGE_TEXT_ENCODER_FP8: &str = "p-h3-image_text_encoder_fp8.safetensors";
pub const P_IMAGE_TEXT_ENCODER_W4A8: &str = "p-h3-image_text_encoder_w4a8.safetensors";

pub const P_IMAGE_UPSAMPLER_BF16: &str = "p-h3-image_prompt_upsampler_bf16.safetensors";
pub const P_IMAGE_UPSAMPLER_INT8: &str = "p-h3-image_prompt_upsampler_int8_convrot.safetensors";
pub const P_IMAGE_UPSAMPLER_W4A8: &str = "p-h3-image_prompt_upsampler_w4a8.safetensors";

pub const P_IMAGE_VAE_BF16: &str = "p-h3-image_vae_bf16.safetensors";
pub const P_IMAGE_VAE_INT8: &str = "p-h3-image_vae_int8_convrot.safetensors";

/// Supported pluggable still-image generation/edit providers.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum StillProviderKind {
    #[default]
    QwenEdit,
    PImageOss,
    #[serde(rename = "ideogram-4.6")]
    Ideogram46,
}

impl StillProviderKind {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::QwenEdit => "qwen-edit",
            Self::PImageOss => "p-image-oss",
            Self::Ideogram46 => "ideogram-4.6",
        }
    }

    pub fn engine_id(self) -> &'static str {
        match self {
            Self::QwenEdit => "comfyui:qwen_image_edit_2511",
            Self::PImageOss => "comfyui:p_image_oss",
            Self::Ideogram46 => "ideogram:4.6",
        }
    }

    pub fn default_steps(self) -> u32 {
        match self {
            Self::QwenEdit => crate::still_image_graph_builder::DEFAULT_STILL_STEPS,
            Self::PImageOss => P_IMAGE_DEFAULT_STEPS,
            Self::Ideogram46 => 1,
        }
    }

    pub fn mode_kind(self) -> &'static str {
        match self {
            Self::QwenEdit => "still_graph",
            Self::PImageOss => "still_p_image_oss",
            Self::Ideogram46 => "still_ideogram_4_6",
        }
    }

    pub fn parse_strict(raw: &str) -> JobResult<Self> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "qwen-edit" | "qwen_edit" | "qwen" | "qwen-image-edit" | "qwen_image_edit_2511" => {
                Ok(Self::QwenEdit)
            }
            "p-image-oss" | "p_image_oss" | "pimage" | "pimage-oss" | "p-h3-image" | "ph3"
            | "p_h3_image" => Ok(Self::PImageOss),
            "ideogram-4.6" | "ideogram_4_6" | "ideogram46" | "ideogram-46" | "ideogram" => {
                Ok(Self::Ideogram46)
            }
            other => Err(JobError::Task(format!(
                "invalid --provider '{other}': expected p-image-oss|qwen-edit|ideogram-4.6"
            ))),
        }
    }

    /// Detects provider kind from `ModelProfile.model_id` / `workflow_template` strings.
    pub fn detect_from_model_strings(model_id: &str, workflow_template: &str) -> Option<Self> {
        let m = model_id.to_ascii_lowercase();
        let w = workflow_template.to_ascii_lowercase();
        let combined = format!("{m} {w}");
        if combined.contains("p-image-oss")
            || combined.contains("p_image_oss")
            || combined.contains("p-h3-image")
            || combined.contains("p_h3_image")
            || combined.contains("pimage_oss")
            || combined.contains("pimage-oss")
            || combined.contains("ph3")
        {
            return Some(Self::PImageOss);
        }
        if combined.contains("ideogram-4.6")
            || combined.contains("ideogram_4_6")
            || combined.contains("ideogram46")
            || combined.contains("ideogram")
        {
            return Some(Self::Ideogram46);
        }
        if combined.contains("qwen-edit")
            || combined.contains("qwen_edit")
            || combined.contains("qwen_image_edit")
            || combined.contains("qwen-image-edit")
        {
            return Some(Self::QwenEdit);
        }
        None
    }

    /// Resolves still-image provider and optional quant profile from `vcue_models.json`.
    /// Falls back to `StillProviderKind::QwenEdit` for backwards compatibility.
    pub fn resolve_from_catalog(
        catalog: &ModelCatalog,
        stage: ModelStage,
        tier: QualityTier,
    ) -> (Self, Option<PImageQuantProfile>) {
        if let Some(profile) = catalog.profile(stage, tier) {
            if let Some(kind) =
                Self::detect_from_model_strings(&profile.model_id, &profile.workflow_template)
            {
                let quant = if kind == Self::PImageOss {
                    PImageQuantProfile::detect_from_strings(
                        &profile.model_id,
                        &profile.workflow_template,
                    )
                } else {
                    None
                };
                return (kind, quant);
            }
        }
        (Self::QwenEdit, None)
    }
}

/// Quantization weight profile for `P-Image-OSS-Comfy`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum PImageQuantProfile {
    #[default]
    Int8,
    Fp8,
    W4a8,
    Bf16,
}

impl PImageQuantProfile {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Int8 => "int8",
            Self::Fp8 => "fp8",
            Self::W4a8 => "w4a8",
            Self::Bf16 => "bf16",
        }
    }

    pub fn parse_strict(raw: &str) -> JobResult<Self> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "int8" | "int8_convrot" => Ok(Self::Int8),
            "fp8" | "fp8_e4m3fn" => Ok(Self::Fp8),
            "w4a8" => Ok(Self::W4a8),
            "bf16" => Ok(Self::Bf16),
            other => Err(JobError::Task(format!(
                "invalid --profile '{other}': expected int8|fp8|w4a8|bf16"
            ))),
        }
    }

    pub fn detect_from_strings(model_id: &str, workflow_template: &str) -> Option<Self> {
        let s = format!("{} {}", model_id, workflow_template).to_ascii_lowercase();
        if s.contains("w4a8") {
            Some(Self::W4a8)
        } else if s.contains("fp8") {
            Some(Self::Fp8)
        } else if s.contains("bf16") {
            Some(Self::Bf16)
        } else if s.contains("int8") {
            Some(Self::Int8)
        } else {
            None
        }
    }

    /// Returns default ComfyUI weight filenames for this quantization profile.
    /// Note: per the `P-Image-OSS-Comfy` model card, `bf16` prompt upsampler is recommended
    /// for `bf16`/`int8`/`fp8`, and `w4a8` shares the `int8_convrot` VAE.
    pub fn default_weights(self) -> PImageWeights {
        match self {
            Self::Bf16 => PImageWeights {
                unet: P_IMAGE_UNET_BF16.to_string(),
                text_encoder: P_IMAGE_TEXT_ENCODER_BF16.to_string(),
                upsampler: P_IMAGE_UPSAMPLER_BF16.to_string(),
                vae: P_IMAGE_VAE_BF16.to_string(),
            },
            Self::Int8 => PImageWeights {
                unet: P_IMAGE_UNET_INT8.to_string(),
                text_encoder: P_IMAGE_TEXT_ENCODER_INT8.to_string(),
                upsampler: P_IMAGE_UPSAMPLER_BF16.to_string(),
                vae: P_IMAGE_VAE_INT8.to_string(),
            },
            Self::Fp8 => PImageWeights {
                unet: P_IMAGE_UNET_FP8.to_string(),
                text_encoder: P_IMAGE_TEXT_ENCODER_FP8.to_string(),
                upsampler: P_IMAGE_UPSAMPLER_BF16.to_string(),
                vae: P_IMAGE_VAE_INT8.to_string(),
            },
            Self::W4a8 => PImageWeights {
                unet: P_IMAGE_UNET_W4A8.to_string(),
                text_encoder: P_IMAGE_TEXT_ENCODER_W4A8.to_string(),
                upsampler: P_IMAGE_UPSAMPLER_W4A8.to_string(),
                vae: P_IMAGE_VAE_INT8.to_string(),
            },
        }
    }
}

/// ComfyUI model filenames used by `build_p_image_oss_graph`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PImageWeights {
    pub unet: String,
    pub text_encoder: String,
    pub upsampler: String,
    pub vae: String,
}

/// Resolves `P-Image-OSS` output dimensions from `--mp` (`4` or `8`) or explicit `--width`/`--height`.
/// Explicit dimensions must be positive multiples of 32.
pub fn resolve_p_image_dimensions(
    mp: Option<u32>,
    width: Option<u32>,
    height: Option<u32>,
) -> JobResult<(u32, u32)> {
    match (width, height) {
        (Some(w), Some(h)) => {
            if w == 0 || h == 0 || w % 32 != 0 || h % 32 != 0 {
                return Err(JobError::Task(format!(
                    "p-image-oss refused: dimensions {w}x{h} must be positive multiples of 32"
                )));
            }
            Ok((w, h))
        }
        (Some(_), None) | (None, Some(_)) => Err(JobError::Task(
            "p-image-oss refused: specify both --width and --height, or use --mp 4|8".to_string(),
        )),
        (None, None) => match mp.unwrap_or(8) {
            4 => Ok(P_IMAGE_4MP_DEFAULT),
            8 => Ok(P_IMAGE_8MP_DEFAULT),
            other => Err(JobError::Task(format!(
                "invalid --mp {other} for p-image-oss: expected 4 or 8"
            ))),
        },
    }
}

/// Formats the `StringFormat.f_string` template for `image_count` (`1..=8`) images.
pub fn format_p_image_upsampler_template(image_count: usize) -> JobResult<String> {
    if image_count == 0 || image_count > P_IMAGE_MAX_IMAGES {
        return Err(JobError::Task(format!(
            "p-image-oss refused: expected 1..={P_IMAGE_MAX_IMAGES} images (image_1 + up to 7 refs), got {image_count}"
        )));
    }
    let mut tags = String::new();
    for i in 1..=image_count {
        tags.push_str(&format!(
            "<Picture {i}>: <|vision_start|><|image_pad|><|vision_end|>"
        ));
    }
    Ok(format!(
        "<|im_start|>user\n{tags}Edit <Picture 1>. {{a}}<|im_end|>\n<|im_start|>assistant\n<think>\n"
    ))
}

/// Specification for building a `P-Image-OSS-Comfy` API workflow graph.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PImageOssGraphSpec {
    pub prompt: String,
    pub images: Vec<String>,
    pub seed: u64,
    pub width: u32,
    pub height: u32,
    pub filename_prefix: String,
    pub quant_profile: PImageQuantProfile,
    pub upsample: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub weights: Option<PImageWeights>,
}

impl PImageOssGraphSpec {
    pub fn new(prompt: impl Into<String>, images: Vec<String>, seed: u64) -> Self {
        Self {
            prompt: prompt.into(),
            images,
            seed,
            width: P_IMAGE_8MP_DEFAULT.0,
            height: P_IMAGE_8MP_DEFAULT.1,
            filename_prefix: "p_image_oss".to_string(),
            quant_profile: PImageQuantProfile::Int8,
            upsample: true,
            weights: None,
        }
    }
}

/// Validates a [`PImageOssGraphSpec`] before graph compilation.
pub fn validate_p_image_oss_graph_spec(spec: &PImageOssGraphSpec) -> JobResult<()> {
    if spec.prompt.trim().is_empty() {
        return Err(JobError::Task(
            "p-image-oss graph refused: prompt must not be empty".to_string(),
        ));
    }
    if spec.prompt.contains("{{") || spec.prompt.contains("}}") {
        return Err(JobError::Task(
            "p-image-oss graph refused: prompt contains unsubstituted '{{' or '}}' placeholder"
                .to_string(),
        ));
    }
    if spec.images.is_empty() || spec.images.len() > P_IMAGE_MAX_IMAGES {
        return Err(JobError::Task(format!(
            "p-image-oss graph refused: expected 1..={P_IMAGE_MAX_IMAGES} images (image_1 + up to 7 refs), got {}",
            spec.images.len()
        )));
    }
    for (idx, img) in spec.images.iter().enumerate() {
        if img.trim().is_empty() || img.contains("{{") || img.contains("}}") {
            return Err(JobError::Task(format!(
                "p-image-oss graph refused: invalid images[{idx}] '{img}'"
            )));
        }
    }
    if spec.width == 0 || spec.height == 0 || spec.width % 32 != 0 || spec.height % 32 != 0 {
        return Err(JobError::Task(format!(
            "p-image-oss graph refused: dimensions {}x{} must be positive multiples of 32",
            spec.width, spec.height
        )));
    }
    if spec.filename_prefix.trim().is_empty() || spec.filename_prefix.contains("{{") {
        return Err(JobError::Task(
            "p-image-oss graph refused: invalid filename_prefix".to_string(),
        ));
    }
    Ok(())
}

/// Builds the official `PrunaAI/P-Image-OSS-Comfy` API workflow graph using standard ComfyUI nodes.
pub fn build_p_image_oss_graph(spec: &PImageOssGraphSpec) -> JobResult<Value> {
    validate_p_image_oss_graph_spec(spec)?;
    let w = spec
        .weights
        .clone()
        .unwrap_or_else(|| spec.quant_profile.default_weights());
    let f_string = format_p_image_upsampler_template(spec.images.len())?;

    let mut nodes = Map::new();
    insert_node(
        &mut nodes,
        "1",
        "UNETLoader",
        json!({ "unet_name": w.unet, "weight_dtype": "default" }),
    );
    insert_node(
        &mut nodes,
        "2",
        "MiniMaxH3SigmaShift",
        json!({ "model": ["1", 0], "shift_video": 1, "shift_audio": 1 }),
    );
    insert_node(
        &mut nodes,
        "3",
        "CLIPLoader",
        json!({ "clip_name": w.text_encoder, "type": "minimax", "device": "default" }),
    );
    insert_node(
        &mut nodes,
        "4",
        "CLIPLoader",
        json!({ "clip_name": w.upsampler, "type": "minimax", "device": "default" }),
    );
    insert_node(
        &mut nodes,
        "5",
        "VAELoader",
        json!({ "vae_name": w.vae }),
    );

    let mut cond_inputs = Map::new();
    cond_inputs.insert("clip".to_string(), json!(["3", 0]));
    cond_inputs.insert("vae".to_string(), json!(["5", 0]));
    cond_inputs.insert("prompt".to_string(), json!(["54", 0]));
    cond_inputs.insert("width".to_string(), json!(spec.width));
    cond_inputs.insert("height".to_string(), json!(spec.height));

    for (zero_idx, img) in spec.images.iter().enumerate() {
        let one_idx = zero_idx + 1;
        let load_id = format!("1{one_idx}");
        insert_node(&mut nodes, &load_id, "LoadImage", json!({ "image": img }));
        if one_idx == 1 {
            cond_inputs.insert("images.image_1".to_string(), json!(["31", 0]));
        } else {
            cond_inputs.insert(format!("images.image_{one_idx}"), json!([load_id, 0]));
        }
    }

    insert_node(
        &mut nodes,
        "30",
        "ImageScaleToTotalPixels",
        json!({
            "image": ["11", 0],
            "upscale_method": "lanczos",
            "megapixels": 1.0,
            "resolution_steps": 1
        }),
    );
    insert_node(
        &mut nodes,
        "31",
        "ImageScaleToTotalPixels",
        json!({
            "image": ["11", 0],
            "upscale_method": "lanczos",
            "megapixels": 4.0,
            "resolution_steps": 32
        }),
    );
    insert_node(
        &mut nodes,
        "32",
        "GetImageSize",
        json!({ "image": ["30", 0] }),
    );

    let mut batch_inputs = Map::new();
    batch_inputs.insert("images.image0".to_string(), json!(["30", 0]));
    for one_idx in 2..=spec.images.len() {
        let load_id = format!("1{one_idx}");
        let pad_id = format!("4{one_idx}");
        insert_node(
            &mut nodes,
            &pad_id,
            "ResizeAndPadImage",
            json!({
                "image": [load_id, 0],
                "target_width": ["32", 0],
                "target_height": ["32", 1],
                "padding_color": "white",
                "interpolation": "lanczos"
            }),
        );
        batch_inputs.insert(format!("images.image{}", one_idx - 1), json!([pad_id, 0]));
    }
    insert_node(
        &mut nodes,
        "50",
        "BatchImagesNode",
        Value::Object(batch_inputs),
    );
    insert_node(
        &mut nodes,
        "51",
        "PrimitiveStringMultiline",
        json!({ "value": spec.prompt }),
    );
    insert_node(
        &mut nodes,
        "52",
        "StringFormat",
        json!({ "f_string": f_string, "values.a": ["51", 0] }),
    );
    insert_node(
        &mut nodes,
        "53",
        "TextGenerate",
        json!({
            "clip": ["4", 0],
            "image": ["50", 0],
            "prompt": ["52", 0],
            "max_length": P_IMAGE_UPSAMPLER_MAX_LENGTH,
            "sampling_mode": "off",
            "thinking": false,
            "use_default_template": true,
            "mtp": "auto"
        }),
    );
    insert_node(
        &mut nodes,
        "54",
        "ComfySwitchNode",
        json!({
            "switch": spec.upsample,
            "on_true": ["53", 0],
            "on_false": ["51", 0]
        }),
    );
    insert_node(
        &mut nodes,
        "55",
        "PreviewAny",
        json!({ "source": ["54", 0] }),
    );
    insert_node(
        &mut nodes,
        "60",
        "PH3ImageConditioning",
        Value::Object(cond_inputs),
    );
    insert_node(
        &mut nodes,
        "70",
        "BasicGuider",
        json!({ "model": ["2", 0], "conditioning": ["60", 0] }),
    );
    insert_node(
        &mut nodes,
        "71",
        "KSamplerSelect",
        json!({ "sampler_name": "euler" }),
    );
    insert_node(
        &mut nodes,
        "72",
        "ManualSigmas",
        json!({ "sigmas": P_IMAGE_MANUAL_SIGMAS }),
    );
    insert_node(
        &mut nodes,
        "73",
        "RandomNoise",
        json!({ "noise_seed": spec.seed }),
    );
    insert_node(
        &mut nodes,
        "74",
        "SamplerCustomAdvanced",
        json!({
            "noise": ["73", 0],
            "guider": ["70", 0],
            "sampler": ["71", 0],
            "sigmas": ["72", 0],
            "latent_image": ["60", 1]
        }),
    );
    insert_node(
        &mut nodes,
        "75",
        "VAEDecode",
        json!({ "samples": ["74", 0], "vae": ["5", 0] }),
    );
    insert_node(
        &mut nodes,
        "76",
        "SaveImage",
        json!({ "images": ["75", 0], "filename_prefix": spec.filename_prefix }),
    );

    let graph = Value::Object(nodes);
    validate_compiled_comfy_graph(&graph)?;
    Ok(graph)
}

/// Regional bounding box `[x, y, width, height]` in pixels for `ideogram-4.6`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct RegionBbox {
    pub x: u32,
    pub y: u32,
    pub width: u32,
    pub height: u32,
}

/// Offline or local HTTP transport descriptor for `ideogram-4.6`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Ideogram46Transport {
    Http { endpoint: String },
    OfflineCommand { program: String, args: Vec<String> },
}

/// Local offline regional-inpaint/edit backend request contract for `ideogram-4.6`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Ideogram46EditRequest {
    pub base_image: PathBuf,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mask_image: Option<PathBuf>,
    #[serde(default)]
    pub reference_images: Vec<PathBuf>,
    pub prompt: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub region_bbox: Option<RegionBbox>,
    pub seed: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub output_path: Option<PathBuf>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub endpoint: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub transport: Option<Ideogram46Transport>,
}

/// Validates an [`Ideogram46EditRequest`] deterministically before dry-run or dispatch.
pub fn validate_ideogram46_request(req: &Ideogram46EditRequest) -> JobResult<()> {
    if req.base_image.as_os_str().is_empty() {
        return Err(JobError::Task(
            "ideogram-4.6 refused: base_image must not be empty".to_string(),
        ));
    }
    if req.prompt.trim().is_empty() {
        return Err(JobError::Task(
            "ideogram-4.6 refused: prompt must not be empty".to_string(),
        ));
    }
    if req.prompt.contains("{{") || req.prompt.contains("}}") {
        return Err(JobError::Task(
            "ideogram-4.6 refused: prompt contains unsubstituted placeholder".to_string(),
        ));
    }
    if let Some(bbox) = req.region_bbox {
        if bbox.width == 0 || bbox.height == 0 {
            return Err(JobError::Task(format!(
                "ideogram-4.6 refused: region_bbox width/height must be > 0 (got {}x{})",
                bbox.width, bbox.height
            )));
        }
    }
    if let Some(ref ep) = req.endpoint {
        parse_http_url(ep)?;
    }
    if let Some(Ideogram46Transport::Http { ref endpoint }) = req.transport {
        parse_http_url(endpoint)?;
    }
    if let Some(Ideogram46Transport::OfflineCommand { ref program, .. }) = req.transport {
        if program.trim().is_empty() {
            return Err(JobError::Task(
                "ideogram-4.6 refused: offline command program must not be empty".to_string(),
            ));
        }
    }
    Ok(())
}

/// Submits an [`Ideogram46EditRequest`] to a local HTTP endpoint (`POST /edit`) and returns
/// raw response image bytes (or PNG bytes decoded from JSON `image_base64`? Raw PNG bytes for
/// clean streaming).
pub fn submit_ideogram46_http(
    endpoint: &str,
    req: &Ideogram46EditRequest,
    timeout: Duration,
) -> JobResult<Vec<u8>> {
    validate_ideogram46_request(req)?;
    let parsed = parse_http_url(endpoint)?;
    let payload = serde_json::to_vec(req)?;
    let addr_str = format!("{}:{}", parsed.host, parsed.port);
    let sock_addr = addr_str
        .to_socket_addrs()
        .map_err(|e| JobError::Http(format!("resolve {addr_str}: {e}")))?
        .next()
        .ok_or_else(|| JobError::Http(format!("no socket addr for {addr_str}")))?;
    let mut stream = TcpStream::connect_timeout(&sock_addr, timeout)
        .map_err(|e| JobError::Http(format!("connect {addr_str}: {e}")))?;
    stream
        .set_read_timeout(Some(timeout))
        .map_err(|e| JobError::Http(format!("read_timeout: {e}")))?;
    stream
        .set_write_timeout(Some(timeout))
        .map_err(|e| JobError::Http(format!("write_timeout: {e}")))?;

    let full_path = if parsed.base_path.is_empty() {
        "/edit".to_string()
    } else {
        format!("{}/edit", parsed.base_path)
    };
    let head = format!(
        "POST {full_path} HTTP/1.1\r\nHost: {}:{}\r\nConnection: close\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\r\n",
        parsed.host,
        parsed.port,
        payload.len()
    );
    stream
        .write_all(head.as_bytes())
        .and_then(|()| stream.write_all(&payload))
        .and_then(|()| stream.flush())
        .map_err(|e| JobError::Http(format!("ideogram-4.6 HTTP write failed: {e}")))?;

    let mut raw = Vec::new();
    stream
        .read_to_end(&mut raw)
        .map_err(|e| JobError::Http(format!("ideogram-4.6 HTTP read failed: {e}")))?;
    let sep = raw
        .windows(4)
        .position(|w| w == b"\r\n\r\n")
        .ok_or_else(|| JobError::Http("ideogram-4.6 HTTP response missing header separator".into()))?;
    let status_line = std::str::from_utf8(&raw[..sep])
        .unwrap_or("")
        .lines()
        .next()
        .unwrap_or("");
    let status: u16 = status_line
        .split_whitespace()
        .nth(1)
        .and_then(|s| s.parse().ok())
        .unwrap_or(0);
    let body = raw[sep + 4..].to_vec();
    if !(200..300).contains(&status) {
        return Err(JobError::Http(format!(
            "ideogram-4.6 POST {full_path} returned HTTP {status}: {}",
            String::from_utf8_lossy(&body)
        )));
    }
    Ok(body)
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
