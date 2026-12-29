//! Embedded ComfyUI graph metadata probing (`seed`, `prompt`, `length`, and role-bound
//! `mg_<sha256_20>.*` media filenames) from rendered segment MP4s via `ffprobe`.

use serde_json::Value;
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::process::Command;

/// Embedded ComfyUI graph metadata extracted from a rendered segment MP4 via `ffprobe`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProbedComfySegmentMeta {
    pub seed: Option<u64>,
    pub prompt: Option<String>,
    pub length: Option<u32>,
    /// Role -> embedded ComfyUI media filename (`first`, `last`, `ref:0`, `voice`, `guide_video`).
    pub role_media_names: BTreeMap<String, String>,
}

/// Extracts the 20-char lowercase hex SHA-256 prefix from a `mg_<20hex>.<ext>` media filename.
pub fn extract_mg_sha20_prefix(filename: &str) -> Option<&str> {
    let base = filename.rsplit(['/', '\\']).next().unwrap_or(filename).trim();
    let rest = base.strip_prefix("mg_")?;
    let stem = rest.split('.').next()?;
    if stem.len() == 20 && stem.bytes().all(|b| b.is_ascii_hexdigit()) {
        Some(stem)
    } else {
        None
    }
}

fn ffprobe_bin_from_ffmpeg(ffmpeg_bin: &Path) -> PathBuf {
    let sibling = ffmpeg_bin.with_file_name("ffprobe");
    if sibling.is_file() {
        sibling
    } else {
        PathBuf::from("ffprobe")
    }
}

fn resolve_node_media_name(
    nodes: &serde_json::Map<String, Value>,
    val: &Value,
    depth: u8,
) -> Option<String> {
    if depth == 0 {
        return None;
    }
    let node_id = val.as_array()?.first()?.as_str()?;
    let node = nodes.get(node_id)?;
    let ct = node.get("class_type").and_then(Value::as_str).unwrap_or("");
    let inputs = node.get("inputs").and_then(Value::as_object)?;
    if ct.contains("LoadImage") {
        return inputs
            .get("image")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(ToString::to_string);
    }
    if ct.contains("LoadAudio") {
        return inputs
            .get("audio")
            .or_else(|| inputs.get("file"))
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(ToString::to_string);
    }
    if ct.contains("LoadVideo") {
        return inputs
            .get("file")
            .or_else(|| inputs.get("video"))
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(ToString::to_string);
    }
    for key in ["video", "image", "images", "audio"] {
        if let Some(link) = inputs.get(key) {
            if let Some(found) = resolve_node_media_name(nodes, link, depth - 1) {
                return Some(found);
            }
        }
    }
    None
}

fn extract_role_media_names(nodes: &serde_json::Map<String, Value>) -> BTreeMap<String, String> {
    let mut roles = BTreeMap::new();
    for node in nodes.values() {
        let ct = node.get("class_type").and_then(Value::as_str).unwrap_or("");
        let Some(inputs) = node.get("inputs").and_then(Value::as_object) else {
            continue;
        };
        if ct.contains("MiniMaxH3") || ct.contains("ReferenceToVideo") || ct.contains("FirstLast") {
            if let Some(v) = inputs.get("first_frame").or_else(|| inputs.get("first_image")) {
                if let Some(name) = resolve_node_media_name(nodes, v, 5) {
                    roles.entry("first".to_string()).or_insert(name);
                }
            }
            if let Some(v) = inputs.get("last_frame").or_else(|| inputs.get("last_image")) {
                if let Some(name) = resolve_node_media_name(nodes, v, 5) {
                    roles.entry("last".to_string()).or_insert(name);
                }
            }
            for (k, v) in inputs {
                if let Some(suffix) = k.strip_prefix("ref_images.ref_image_") {
                    if let Some(name) = resolve_node_media_name(nodes, v, 5) {
                        roles.entry(format!("ref:{suffix}")).or_insert(name);
                    }
                } else if k.starts_with("ref_videos.") {
                    if let Some(name) = resolve_node_media_name(nodes, v, 5) {
                        roles.entry("guide_video".to_string()).or_insert(name);
                    }
                }
            }
        }
        if ct.contains("AddGuide") {
            if let Some(v) = inputs.get("audio") {
                if let Some(name) = resolve_node_media_name(nodes, v, 5) {
                    roles.entry("voice".to_string()).or_insert(name);
                }
            }
            if let Some(v) = inputs.get("image") {
                if let Some(name) = resolve_node_media_name(nodes, v, 5) {
                    let fidx = inputs.get("frame_idx").and_then(Value::as_i64).unwrap_or(0);
                    let role = if fidx == 0 { "first" } else { "last" };
                    roles.entry(role.to_string()).or_insert(name);
                }
            }
        }
    }
    if !roles.contains_key("voice") {
        let audios: Vec<String> = nodes
            .values()
            .filter(|n| {
                n.get("class_type")
                    .and_then(Value::as_str)
                    .is_some_and(|c| c.contains("LoadAudio"))
            })
            .filter_map(|n| {
                n.get("inputs")
                    .and_then(|i| i.get("audio").or_else(|| i.get("file")))
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(ToString::to_string)
            })
            .collect();
        if audios.len() == 1 {
            roles.insert("voice".to_string(), audios[0].clone());
        }
    }
    if !roles.contains_key("guide_video") {
        let videos: Vec<String> = nodes
            .values()
            .filter(|n| {
                n.get("class_type")
                    .and_then(Value::as_str)
                    .is_some_and(|c| c.contains("LoadVideo"))
            })
            .filter_map(|n| {
                n.get("inputs")
                    .and_then(|i| i.get("file").or_else(|| i.get("video")))
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(ToString::to_string)
            })
            .collect();
        if videos.len() == 1 {
            roles.insert("guide_video".to_string(), videos[0].clone());
        }
    }
    for (nid, role) in [("50", "first"), ("51", "last")] {
        if !roles.contains_key(role) {
            if let Some(name) = nodes
                .get(nid)
                .filter(|n| {
                    n.get("class_type")
                        .and_then(Value::as_str)
                        .is_some_and(|c| c.contains("LoadImage"))
                })
                .and_then(|n| n.get("inputs")?.get("image")?.as_str())
                .map(str::trim)
                .filter(|s| !s.is_empty())
            {
                roles.insert(role.to_string(), name.to_string());
            }
        }
    }
    roles
}

fn parse_prompt_graph_value(graph: &Value) -> Option<ProbedComfySegmentMeta> {
    let nodes = graph.as_object()?;
    let mut seed: Option<u64> = None;
    let mut prompt: Option<String> = None;
    let mut length: Option<u32> = None;
    let role_media_names = extract_role_media_names(nodes);

    for node in nodes.values() {
        let ct = node
            .get("class_type")
            .and_then(Value::as_str)
            .unwrap_or("");
        let Some(inputs) = node.get("inputs").and_then(Value::as_object) else {
            continue;
        };
        if seed.is_none() {
            if let Some(s) = inputs
                .get("noise_seed")
                .or_else(|| inputs.get("seed"))
                .and_then(Value::as_u64)
            {
                seed = Some(s);
            }
        }
        let is_video_gen = ct.contains("MiniMaxH3")
            || ct.contains("ReferenceToVideo")
            || ct.contains("FirstLast");
        if is_video_gen {
            if prompt.is_none() {
                if let Some(p) = inputs
                    .get("prompt")
                    .or_else(|| inputs.get("text"))
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                {
                    prompt = Some(p.to_string());
                }
            }
            if length.is_none() {
                if let Some(l) = inputs
                    .get("length")
                    .or_else(|| inputs.get("video_length"))
                    .and_then(Value::as_u64)
                    .and_then(|v| u32::try_from(v).ok())
                {
                    length = Some(l);
                }
            }
        }
    }

    if prompt.is_none() {
        for node in nodes.values() {
            let ct = node
                .get("class_type")
                .and_then(Value::as_str)
                .unwrap_or("");
            if !ct.contains("CLIPTextEncode") {
                continue;
            }
            if let Some(p) = node
                .get("inputs")
                .and_then(|i| i.get("text").or_else(|| i.get("prompt")))
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
            {
                prompt = Some(p.to_string());
                break;
            }
        }
    }

    if seed.is_none() && prompt.is_none() && length.is_none() && role_media_names.is_empty() {
        None
    } else {
        Some(ProbedComfySegmentMeta {
            seed,
            prompt,
            length,
            role_media_names,
        })
    }
}

/// Probes an MP4's container format tags for an embedded ComfyUI prompt graph (`prompt` or
/// `comment` JSON) and extracts `(seed, prompt, length, role_media_names)`. Returns `Ok(None)`
/// when the MP4 has no embedded ComfyUI graph.
pub fn probe_comfy_mp4_metadata(
    ffmpeg_bin: &Path,
    mp4_path: &Path,
) -> Result<Option<ProbedComfySegmentMeta>, String> {
    let ffprobe = ffprobe_bin_from_ffmpeg(ffmpeg_bin);
    let out = Command::new(&ffprobe)
        .args([
            "-v",
            "error",
            "-show_entries",
            "format_tags",
            "-of",
            "json",
            &mp4_path.to_string_lossy(),
        ])
        .output()
        .map_err(|e| format!("spawn ffprobe for {}: {e}", mp4_path.display()))?;
    if !out.status.success() {
        return Ok(None);
    }
    let root: Value = match serde_json::from_slice(&out.stdout) {
        Ok(v) => v,
        Err(_) => return Ok(None),
    };
    let Some(tags) = root
        .get("format")
        .and_then(|f| f.get("tags"))
        .and_then(Value::as_object)
    else {
        return Ok(None);
    };

    for (k, v) in tags {
        let kl = k.to_ascii_lowercase();
        let Some(raw) = v.as_str() else {
            continue;
        };
        if kl == "prompt" {
            if let Ok(parsed) = serde_json::from_str::<Value>(raw) {
                if let Some(meta) = parse_prompt_graph_value(&parsed) {
                    return Ok(Some(meta));
                }
            }
        } else if kl == "comment" {
            if let Ok(parsed) = serde_json::from_str::<Value>(raw) {
                if let Some(inner) = parsed.get("prompt") {
                    let graph_val = match inner {
                        Value::String(s) => serde_json::from_str::<Value>(s).ok(),
                        other => Some(other.clone()),
                    };
                    if let Some(gv) = graph_val {
                        if let Some(meta) = parse_prompt_graph_value(&gv) {
                            return Ok(Some(meta));
                        }
                    }
                } else if let Some(meta) = parse_prompt_graph_value(&parsed) {
                    return Ok(Some(meta));
                }
            }
        }
    }
    Ok(None)
}
