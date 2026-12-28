//! Read-only input schema structs, directory loaders, and cluster config mapper
//! for `03_director` JSON files.

use serde::Deserialize;
use std::fs;
use std::path::{Path, PathBuf};
use vcue_model::{
    ComputeClusterConfig, ComputeNode, GpuRole, GpuSlot, PlaceAsset, PropAsset, SCHEMA_CLUSTER,
};

#[derive(Debug, Deserialize)]
pub(crate) struct DirStory {
    pub id: String,
    pub book: String,
    pub chapter: u32,
    pub title_ko: String,
    pub era_ko: String,
    pub canon: DirCanon,
    #[serde(default)]
    pub nine_items: DirNineItems,
    #[serde(default)]
    pub acts: Vec<DirAct>,
    #[serde(default)]
    pub reading: Vec<DirReadingItem>,
    #[serde(default)]
    pub adapted: Vec<DirAdaptedItem>,
    #[serde(default)]
    pub rules: DirStoryRules,
}

#[derive(Debug, Deserialize)]
pub(crate) struct DirCanon {
    pub ko: String,
    pub en: String,
}

#[derive(Debug, Default, Deserialize)]
pub(crate) struct DirNineItems {
    #[serde(default)]
    pub bgm: Option<String>,
}

#[derive(Debug, Deserialize)]
pub(crate) struct DirAct {
    #[serde(default)]
    pub scenes: Vec<String>,
}

#[derive(Debug, Deserialize)]
pub(crate) struct DirReadingItem {
    pub id: String,
    pub speaker: String,
    pub text: String,
    #[serde(default)]
    pub say: Option<String>,
    #[serde(default)]
    pub tts_text: Option<String>,
}

#[derive(Debug, Deserialize)]
pub(crate) struct DirAdaptedItem {
    pub id: String,
    pub speaker: String,
    #[serde(default)]
    pub to: Option<String>,
    pub text: String,
}

#[derive(Debug, Default, Deserialize)]
pub(crate) struct DirStoryRules {
    #[serde(default)]
    pub forbid_words: Vec<String>,
}

#[derive(Debug, Deserialize)]
pub(crate) struct DirScene {
    pub id: String,
    #[serde(default)]
    pub title_ko: Option<String>,
    #[serde(default)]
    pub people: Vec<DirScenePerson>,
    #[serde(default)]
    pub blocking: Option<String>,
    #[serde(default)]
    pub forbid: Vec<String>,
    #[serde(default)]
    pub shots: Vec<String>,
}

#[derive(Debug, Deserialize)]
pub(crate) struct DirScenePerson {
    pub character_id: String,
    #[serde(default)]
    pub stage_id: Option<String>,
    #[serde(default)]
    pub costume_state: Option<String>,
    #[serde(default)]
    pub face_path: Option<String>,
}

#[derive(Debug, Deserialize)]
pub(crate) struct DirShot {
    pub id: String,
    pub scene: String,
    #[serde(default)]
    pub kind: Option<String>,
    #[serde(default)]
    pub place_view: Option<String>,
    #[serde(default)]
    pub finish_kind: Option<String>,
    #[serde(default)]
    pub mode: Option<String>,
    #[serde(default)]
    pub camera: Option<String>,
    pub frames: u32,
    #[serde(default)]
    pub people: Vec<DirShotPerson>,
    #[serde(default)]
    pub speaker: Option<String>,
    #[serde(default)]
    pub lines: Vec<DirShotLine>,
    #[serde(default)]
    pub emotion: Vec<DirShotEmotion>,
    #[serde(default)]
    pub must_review: bool,
    #[serde(default)]
    pub must_review_why: Option<String>,
    #[serde(default)]
    pub action_ko: Option<String>,
    #[serde(default)]
    pub breath: Option<DirShotBreath>,
}

#[derive(Debug, Deserialize)]
pub(crate) struct DirShotPerson {
    pub character_id: String,
    #[serde(default)]
    pub stage_id: Option<String>,
}

#[derive(Debug, Deserialize)]
pub(crate) struct DirShotLine {
    #[serde(default)]
    pub reading: Option<String>,
    #[serde(default)]
    pub adapted: Option<String>,
    #[serde(default)]
    pub track: Option<String>,
    #[serde(default)]
    pub text_slice: Option<String>,
    #[serde(default)]
    pub at_frame: Option<u32>,
}

#[derive(Debug, Deserialize)]
pub(crate) struct DirShotEmotion {
    pub who: String,
    #[serde(default)]
    pub face_ko: Option<String>,
    #[serde(default)]
    pub eyes_ko: Option<String>,
    #[serde(default)]
    pub avoid_ko: Option<String>,
}

#[derive(Debug, Deserialize)]
pub(crate) struct DirShotBreath {
    #[serde(default)]
    pub before_frames: u32,
    #[serde(default)]
    pub after_frames: u32,
}

#[derive(Debug, Deserialize)]
pub(crate) struct DirBlocking {
    #[serde(default)]
    pub schema: Option<String>,
    #[serde(default)]
    pub scene: Option<String>,
    #[serde(default)]
    pub place: Option<String>,
    #[serde(default)]
    pub sun: Option<DirBlockingSun>,
    #[serde(default)]
    pub people: Vec<DirBlockingPerson>,
    #[serde(default)]
    pub tracks: Vec<DirBlockingTrack>,
    #[serde(default)]
    pub cameras: Vec<DirBlockingCamera>,
}

#[derive(Debug, Clone, Deserialize)]
pub(crate) struct DirBlockingSun {
    pub azimuth_deg: f32,
    pub elevation_deg: f32,
}

#[derive(Debug, Clone, Deserialize)]
pub(crate) struct DirBlockingTrack {
    #[serde(default)]
    pub who: Vec<String>,
    pub from_m: f32,
    pub to_m: f32,
    #[serde(default)]
    pub axis: Option<String>,
    #[serde(default)]
    pub through: Option<String>,
}

#[derive(Debug, Deserialize)]
pub(crate) struct DirBlockingPerson {
    pub id: String,
    #[serde(default)]
    pub stage: Option<String>,
    #[serde(default)]
    pub color_rgb: Option<[u8; 3]>,
    #[serde(default)]
    pub pos_m: Option<[f32; 3]>,
    #[serde(default)]
    pub yaw_deg: Option<f32>,
    #[serde(default)]
    pub pose: Option<String>,
    #[serde(default)]
    pub mannequin: Option<String>,
    #[serde(default)]
    pub face_path: Option<String>,
    #[serde(default)]
    pub shots: Vec<String>,
}

#[derive(Debug, Deserialize)]
pub(crate) struct DirBlockingCamera {
    pub id: String,
    #[serde(default)]
    pub shot: Option<String>,
    pub pos_m: [f32; 3],
    #[serde(default)]
    pub target_m: Option<[f32; 3]>,
    #[serde(default)]
    pub focal_mm: Option<f32>,
    #[serde(default)]
    pub width: Option<u32>,
    #[serde(default)]
    pub height: Option<u32>,
    #[serde(default)]
    pub rainbow: Option<String>,
    #[serde(default)]
    pub intent: Option<String>,
}

#[derive(Debug, Deserialize)]
pub(crate) struct DirPlace {
    pub id: String,
    pub label_ko: String,
    #[serde(default)]
    pub era: String,
    #[serde(default)]
    pub description_ko: Option<String>,
    #[serde(default)]
    pub forbid: Vec<String>,
    #[serde(default)]
    pub layout: Option<DirPlaceLayout>,
}

#[derive(Debug, Deserialize)]
pub(crate) struct DirPlaceLayout {
    #[serde(default)]
    pub origin: Option<String>,
    #[serde(default)]
    pub ground_y: Option<f32>,
    #[serde(default)]
    pub objects: Vec<DirPlaceObject>,
    #[serde(default)]
    pub openings: Vec<DirPlaceOpening>,
    #[serde(default)]
    pub hidden_volumes: Vec<DirPlaceHiddenVolume>,
}

#[derive(Debug, Deserialize)]
pub(crate) struct DirPlaceObject {
    pub id: String,
    #[serde(default)]
    pub kind: Option<String>,
    pub pos_m: [f32; 3],
    pub size_m: [f32; 3],
    #[serde(default)]
    pub rot_deg: Option<[f32; 3]>,
    #[serde(default)]
    pub solid: Option<bool>,
    #[serde(default)]
    pub curtain: Option<bool>,
    #[serde(default)]
    pub note: Option<String>,
}

#[derive(Debug, Deserialize)]
pub(crate) struct DirPlaceOpening {
    pub id: String,
    pub pos_m: [f32; 3],
    pub width_m: f32,
    pub height_m: f32,
    #[serde(default)]
    pub axis: Option<String>,
    #[serde(default)]
    pub note: Option<String>,
}

#[derive(Debug, Deserialize)]
pub(crate) struct DirPlaceHiddenVolume {
    pub id: String,
    pub min_m: [f32; 3],
    pub max_m: [f32; 3],
    #[serde(default)]
    pub note: Option<String>,
}

#[derive(Debug, Deserialize)]
struct DirProp {
    id: String,
    label_ko: String,
    size_m: [f32; 3],
    material: String,
    basis: String,
    #[serde(default)]
    forbid: Vec<String>,
}

#[derive(Debug, Deserialize)]
struct DirStudioServers {
    #[serde(default)]
    default: Option<String>,
    #[serde(default)]
    servers: Vec<DirServerEntry>,
    #[serde(default)]
    never: Vec<String>,
}

#[derive(Debug, Deserialize)]
struct DirServerEntry {
    id: String,
    url: String,
    allow: bool,
    #[serde(default)]
    gpu: Option<String>,
    #[serde(default)]
    via: Option<String>,
    #[serde(default)]
    why_not: Option<String>,
}

// ---------------------------------------------------------------------------
// File Loading Helpers
// ---------------------------------------------------------------------------

pub(crate) fn read_json_file<T: serde::de::DeserializeOwned>(path: &Path) -> Result<T, String> {
    let raw = fs::read_to_string(path)
        .map_err(|e| format!("failed to read '{}': {e}", path.display()))?;
    serde_json::from_str(&raw).map_err(|e| format!("failed to parse '{}': {e}", path.display()))
}

fn sorted_json_paths(dir: &Path) -> Result<Vec<PathBuf>, String> {
    if !dir.is_dir() {
        return Ok(Vec::new());
    }
    let mut paths: Vec<PathBuf> = fs::read_dir(dir)
        .map_err(|e| format!("failed to list '{}': {e}", dir.display()))?
        .filter_map(|e| e.ok().map(|ent| ent.path()))
        .filter(|p| p.extension().and_then(|s| s.to_str()) == Some("json"))
        .collect();
    paths.sort();
    Ok(paths)
}

pub(crate) fn read_json_dir<T: serde::de::DeserializeOwned>(dir: &Path) -> Result<Vec<T>, String> {
    let mut out = Vec::new();
    for path in sorted_json_paths(dir)? {
        out.push(read_json_file(&path)?);
    }
    Ok(out)
}

pub(crate) fn read_named_json_dir<T: serde::de::DeserializeOwned>(
    dir: &Path,
) -> Result<Vec<(String, T)>, String> {
    let mut out = Vec::new();
    for path in sorted_json_paths(dir)? {
        let name = path
            .file_name()
            .and_then(|s| s.to_str())
            .unwrap_or("")
            .to_string();
        out.push((name, read_json_file(&path)?));
    }
    Ok(out)
}

pub(crate) fn load_raw_places(places_dir: &Path) -> Result<Vec<DirPlace>, String> {
    if !places_dir.is_dir() {
        return Ok(Vec::new());
    }
    let mut entries: Vec<PathBuf> = fs::read_dir(places_dir)
        .map_err(|e| format!("failed to list '{}': {e}", places_dir.display()))?
        .filter_map(|e| e.ok().map(|ent| ent.path()))
        .collect();
    entries.sort();

    let mut out = Vec::new();
    for path in entries {
        if path.is_dir() {
            let pj = path.join("place.json");
            if pj.is_file() {
                out.push(read_json_file(&pj)?);
            }
        } else if path.extension().and_then(|s| s.to_str()) == Some("json") {
            if let Ok(place) = read_json_file::<DirPlace>(&path) {
                out.push(place);
            }
        }
    }
    Ok(out)
}

pub(crate) fn load_places(places_dir: &Path) -> Result<Vec<PlaceAsset>, String> {
    let raw = load_raw_places(places_dir)?;
    Ok(raw
        .into_iter()
        .map(|p| {
            let origin = p
                .layout
                .and_then(|l| l.origin)
                .or(p.description_ko)
                .unwrap_or_else(|| "world origin (0, 0, 0)".to_string());
            PlaceAsset {
                id: p.id,
                label_ko: p.label_ko,
                era: p.era,
                origin,
                forbid: p.forbid,
            }
        })
        .collect())
}

pub(crate) fn load_props(props_dir: &Path) -> Result<Vec<PropAsset>, String> {
    if !props_dir.is_dir() {
        return Ok(Vec::new());
    }
    let mut subdirs: Vec<PathBuf> = fs::read_dir(props_dir)
        .map_err(|e| format!("failed to list '{}': {e}", props_dir.display()))?
        .filter_map(|e| e.ok().map(|ent| ent.path()))
        .filter(|p| p.is_dir())
        .collect();
    subdirs.sort();

    let mut out = Vec::new();
    for sub in subdirs {
        let pj = sub.join("prop.json");
        if pj.is_file() {
            let p: DirProp = read_json_file(&pj)?;
            out.push(PropAsset {
                id: p.id,
                label_ko: p.label_ko,
                size_m: p.size_m,
                material: p.material,
                basis: p.basis,
                forbid: p.forbid,
            });
        }
    }
    Ok(out)
}

// ---------------------------------------------------------------------------
// ComputeClusterConfig Builder
// ---------------------------------------------------------------------------

pub(crate) fn build_cluster_config(servers_path: &Path) -> Result<ComputeClusterConfig, String> {
    let mut nodes: Vec<ComputeNode> = Vec::new();
    let mut never_gpus: Vec<String> = Vec::new();
    let mut default_node = "local_a6000".to_string();

    if servers_path.is_file() {
        let src: DirStudioServers = read_json_file(servers_path)?;
        if let Some(def) = src.default {
            default_node = def;
        }
        for s in src.servers {
            let (host, port) = parse_host_port(&s.url);
            let (gpu_name, vram_gb) = parse_gpu_spec(s.gpu.as_deref());
            let is_local_a6000 = s.id == "local_a6000";
            let allow = if is_local_a6000 { false } else { s.allow };
            let why_not = if is_local_a6000 {
                s.why_not
                    .or_else(|| Some("Awaiting Ch08 completion".to_string()))
            } else {
                s.why_not
            };
            nodes.push(ComputeNode {
                id: s.id,
                host,
                via: s.via.unwrap_or_else(|| "direct".to_string()),
                allow,
                gpus: vec![GpuSlot {
                    index: 0,
                    name: gpu_name,
                    vram_gb,
                    role: GpuRole::General,
                    allow,
                    port,
                }],
                why_not,
            });
        }
        for n in src.never {
            if !never_gpus.contains(&n) {
                never_gpus.push(n);
            }
        }
    } else {
        nodes.push(ComputeNode {
            id: "local_a6000".to_string(),
            host: "127.0.0.1".to_string(),
            via: "direct".to_string(),
            allow: false,
            gpus: vec![GpuSlot {
                index: 0,
                name: "RTX A6000".to_string(),
                vram_gb: 48,
                role: GpuRole::General,
                allow: false,
                port: Some(18191),
            }],
            why_not: Some("Awaiting Ch08 completion".to_string()),
        });
    }

    if !never_gpus.iter().any(|g| g.eq_ignore_ascii_case("reserved-llm:gpu7")) {
        never_gpus.push("reserved-llm:gpu7".to_string());
    }

    if !nodes.iter().any(|n| n.id == "reserved-llm") {
        let worker_gpus = vec![
            GpuSlot {
                index: 0,
                name: "RTX 3090".to_string(),
                vram_gb: 24,
                role: GpuRole::AudioLipsync,
                allow: !never_gpus.iter().any(|g| g.eq_ignore_ascii_case("reserved-llm:gpu0")),
                port: Some(18200),
            },
            GpuSlot {
                index: 1,
                name: "RTX 3090".to_string(),
                vram_gb: 24,
                role: GpuRole::VideoSegment,
                allow: !never_gpus.iter().any(|g| g.eq_ignore_ascii_case("reserved-llm:gpu1")),
                port: Some(18201),
            },
            GpuSlot {
                index: 7,
                name: "RTX 3090".to_string(),
                vram_gb: 24,
                role: GpuRole::ReservedLlm,
                allow: false,
                port: None,
            },
        ];
        nodes.push(ComputeNode {
            id: "reserved-llm".to_string(),
            host: "reserved-llm.local".to_string(),
            via: "ssh_tunnel".to_string(),
            allow: true,
            gpus: worker_gpus,
            why_not: None,
        });
    }

    let raw = serde_json::json!({
        "schema": SCHEMA_CLUSTER,
        "default_node": default_node,
        "nodes": nodes,
        "never_gpus": never_gpus,
    });
    serde_json::from_value(raw)
        .map_err(|e| format!("failed to validate ComputeClusterConfig: {e}"))
}

fn parse_host_port(url: &str) -> (String, Option<u16>) {
    let stripped = url
        .strip_prefix("http://")
        .or_else(|| url.strip_prefix("https://"))
        .unwrap_or(url);
    let authority = stripped.split('/').next().unwrap_or("127.0.0.1");
    if let Some((h, p)) = authority.rsplit_once(':') {
        if let Ok(port) = p.parse::<u16>() {
            return (h.to_string(), Some(port));
        }
    }
    (authority.to_string(), None)
}

fn parse_gpu_spec(spec: Option<&str>) -> (String, u32) {
    let Some(spec) = spec else {
        return ("GPU".to_string(), 24);
    };
    let mut name_parts = Vec::new();
    let mut vram_gb = 24u32;
    for tok in spec.split_whitespace() {
        let up = tok.to_ascii_uppercase();
        if let Some(num) = up.strip_suffix("GB") {
            if let Ok(v) = num.parse::<u32>() {
                vram_gb = v;
                continue;
            }
        }
        name_parts.push(tok);
    }
    let name = if name_parts.is_empty() {
        "GPU".to_string()
    } else {
        name_parts.join(" ")
    };
    (name, vram_gb)
}
