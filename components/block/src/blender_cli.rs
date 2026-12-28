use serde::{Deserialize, Serialize};
use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicU64, Ordering};
use std::thread;
use std::time::{Duration, Instant};

static TEMP_SEQ: AtomicU64 = AtomicU64::new(1);

const VERSION_PROBE_TIMEOUT: Duration = Duration::from_secs(5);
const RENDER_TIMEOUT: Duration = Duration::from_secs(180);

/// Discovered local Blender executable with parsed semantic version.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BlenderBinaryInfo {
    pub path: PathBuf,
    pub version: String,
    pub major: u32,
    pub minor: u32,
}

/// Parametric architectural or prop element in VCUE world coordinates (`+X` East, `+Y` Up, `+Z` South).
/// `position` is the bottom-center `[cx, bottom_y, cz]` resting at `bottom_y`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct BlenderSetElement {
    pub id: String,
    pub name: String,
    pub kind: String,
    pub position: [f32; 3],
    pub size: [f32; 3],
    pub yaw_deg: f32,
    pub is_hidden_volume: bool,
}

/// Parametric character mannequin in VCUE world coordinates (`pos[1]` is foot/ground contact height).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct BlenderCharacter {
    pub id: String,
    pub label: String,
    pub pos: [f32; 3],
    pub yaw_deg: f32,
    pub pose: String,
    pub height_m: f32,
}

/// Self-contained scene specification for parametric `.blend` generation and headless pass rendering.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct BlenderSceneSpec {
    pub shot_id: String,
    pub ground_y: f32,
    pub elements: Vec<BlenderSetElement>,
    pub characters: Vec<BlenderCharacter>,
    pub camera_pos: [f32; 3],
    pub camera_look_at: [f32; 3],
    pub focal_mm: f32,
    pub sun_azimuth_deg: f32,
    pub sun_elevation_deg: f32,
    pub width: u32,
    pub height: u32,
}

/// Output artifact paths produced by headless Blender pass rendering.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BlenderPassArtifacts {
    pub blend_path: PathBuf,
    pub viewport_png: PathBuf,
    pub depth_png: PathBuf,
    pub pose_png: PathBuf,
    pub blender_version: String,
}

#[derive(Debug, Serialize)]
struct BuildPayload<'a> {
    mode: &'static str,
    spec: &'a BlenderSceneSpec,
    blend_out: String,
    blend_tmp: String,
    viewport_out: String,
    depth_out: String,
    pose_out: String,
}

#[derive(Debug, Serialize)]
struct RerenderPayload {
    mode: &'static str,
    viewport_out: String,
    depth_out: String,
    pose_out: String,
    width: u32,
    height: u32,
}

struct TempFileGuard(PathBuf);
impl Drop for TempFileGuard {
    fn drop(&mut self) { let _ = std::fs::remove_file(&self.0); }
}

struct PrivateRuntimeDir(PathBuf);
impl PrivateRuntimeDir {
    fn create() -> Result<Self, String> {
        let seq = TEMP_SEQ.fetch_add(1, Ordering::Relaxed);
        let dir = std::env::temp_dir().join(format!("vcue_blender_xdg_{}_{seq}", std::process::id()));
        std::fs::create_dir_all(&dir)
            .map_err(|e| format!("failed creating private XDG_RUNTIME_DIR {}: {e}", dir.display()))?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o700))
                .map_err(|e| format!("failed setting 0700 on {}: {e}", dir.display()))?;
        }
        Ok(Self(dir))
    }
}
impl Drop for PrivateRuntimeDir {
    fn drop(&mut self) { let _ = std::fs::remove_dir_all(&self.0); }
}

/// Discover a local Blender executable (`4.x` or `5.x`) using strict deterministic priority:
/// 1. Explicit `configured` file path
/// 2. `VCUE_BLENDER` environment variable
/// 3. Highest semver under `<ws>/third_party/apps/blender/*/blender` and `<ws>/src/third_party/apps/blender/*/blender`
/// 4. `$HOME/bin/blender`
/// 5. `blender` on `PATH`
pub fn find_blender_bin(
    configured: Option<&Path>,
    workspace_dir: Option<&Path>,
) -> Option<BlenderBinaryInfo> {
    if let Some(cfg) = configured {
        if let Some((info, _)) = probe_blender_binary(cfg) {
            return Some(info);
        }
    }
    if let Some(env_val) = std::env::var_os("VCUE_BLENDER").filter(|v| !v.is_empty()) {
        if let Some((info, _)) = probe_blender_binary(&PathBuf::from(env_val)) {
            return Some(info);
        }
    }
    if let Some(ws) = workspace_dir {
        if let Some(best) = scan_workspace_blenders(ws) {
            return Some(best);
        }
    }
    if let Some(home) = std::env::var_os("HOME").or_else(|| std::env::var_os("USERPROFILE")) {
        let home_bin = PathBuf::from(home).join("bin").join(blender_exe_name());
        if let Some((info, _)) = probe_blender_binary(&home_bin) {
            return Some(info);
        }
    }
    if let Some(path_os) = std::env::var_os("PATH") {
        for dir in std::env::split_paths(&path_os) {
            if let Some((info, _)) = probe_blender_binary(&dir.join(blender_exe_name())) {
                return Some(info);
            }
        }
    }
    None
}

fn blender_exe_name() -> &'static str {
    if cfg!(windows) { "blender.exe" } else { "blender" }
}

fn scan_workspace_blenders(ws: &Path) -> Option<BlenderBinaryInfo> {
    let roots = [
        ws.join("third_party").join("apps").join("blender"),
        ws.join("src").join("third_party").join("apps").join("blender"),
    ];
    let mut found: Vec<(BlenderBinaryInfo, u32)> = Vec::new();
    for root in roots {
        let Ok(entries) = std::fs::read_dir(&root) else { continue };
        for entry in entries.flatten() {
            let dir = entry.path();
            if dir.is_dir() {
                if let Some(probed) = probe_blender_binary(&dir.join(blender_exe_name())) {
                    found.push(probed);
                }
            }
        }
    }
    found.sort_by(|a, b| {
        (b.0.major, b.0.minor, b.1)
            .cmp(&(a.0.major, a.0.minor, a.1))
            .then_with(|| a.0.path.cmp(&b.0.path))
    });
    found.into_iter().next().map(|(info, _)| info)
}

fn probe_blender_binary(path: &Path) -> Option<(BlenderBinaryInfo, u32)> {
    if !path.is_file() {
        return None;
    }
    let output = run_cmd_with_timeout(path, &["--version"], VERSION_PROBE_TIMEOUT).ok()?;
    if !output.success {
        return None;
    }
    let combined = format!("{}\n{}", output.stdout, output.stderr);
    let (version, major, minor, patch) = parse_blender_version(&combined)?;
    Some((
        BlenderBinaryInfo {
            path: path.to_path_buf(),
            version,
            major,
            minor,
        },
        patch,
    ))
}

fn parse_blender_version(text: &str) -> Option<(String, u32, u32, u32)> {
    for line in text.lines() {
        let mut tokens = line.split_whitespace();
        while let Some(tok) = tokens.next() {
            if tok.eq_ignore_ascii_case("blender") {
                if let Some(parsed) = tokens.next().and_then(parse_semver_token) {
                    return Some(parsed);
                }
            }
        }
    }
    None
}

fn parse_semver_token(tok: &str) -> Option<(String, u32, u32, u32)> {
    let trimmed = tok.trim_matches(|c: char| !c.is_ascii_alphanumeric() && c != '.');
    let mut parts = trimmed.split('.');
    let major = parts.next()?.parse::<u32>().ok()?;
    let minor = parts.next()?.parse::<u32>().ok()?;
    let patch_digits: String = parts
        .next()
        .unwrap_or("0")
        .chars()
        .take_while(|c| c.is_ascii_digit())
        .collect();
    let patch = if patch_digits.is_empty() {
        0
    } else {
        patch_digits.parse::<u32>().ok()?
    };
    let clean_ver = if trimmed.matches('.').count() >= 2 {
        format!("{major}.{minor}.{patch}")
    } else {
        format!("{major}.{minor}")
    };
    Some((clean_ver, major, minor, patch))
}

struct CmdOutput {
    success: bool,
    exit_code: Option<i32>,
    stdout: String,
    stderr: String,
}

fn run_cmd_with_timeout(program: &Path, args: &[&str], timeout: Duration) -> Result<CmdOutput, String> {
    let runtime_dir = PrivateRuntimeDir::create()?;
    let mut child = Command::new(program)
        .args(args)
        .env("XDG_RUNTIME_DIR", &runtime_dir.0)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|e| format!("failed to spawn {}: {e}", program.display()))?;

    let mut out_pipe = child.stdout.take();
    let mut err_pipe = child.stderr.take();
    let out_t = thread::spawn(move || {
        let mut buf = Vec::new();
        if let Some(ref mut r) = out_pipe { let _ = r.read_to_end(&mut buf); }
        String::from_utf8_lossy(&buf).into_owned()
    });
    let err_t = thread::spawn(move || {
        let mut buf = Vec::new();
        if let Some(ref mut r) = err_pipe { let _ = r.read_to_end(&mut buf); }
        String::from_utf8_lossy(&buf).into_owned()
    });

    let start = Instant::now();
    let status = loop {
        match child.try_wait() {
            Ok(Some(st)) => break st,
            Ok(None) if start.elapsed() >= timeout => {
                let _ = child.kill();
                let _ = child.wait();
                let _ = out_t.join();
                let _ = err_t.join();
                return Err(format!("process {} timed out after {}s", program.display(), timeout.as_secs()));
            }
            Ok(None) => thread::sleep(Duration::from_millis(15)),
            Err(e) => {
                let _ = child.kill();
                let _ = child.wait();
                return Err(format!("failed waiting on {}: {e}", program.display()));
            }
        }
    };
    Ok(CmdOutput {
        success: status.success(),
        exit_code: status.code(),
        stdout: out_t.join().unwrap_or_default(),
        stderr: err_t.join().unwrap_or_default(),
    })
}

fn ensure_parent_dir(path: &Path) -> Result<(), String> {
    if let Some(parent) = path.parent().filter(|p| !p.as_os_str().is_empty()) {
        std::fs::create_dir_all(parent)
            .map_err(|e| format!("failed creating parent dir {}: {e}", parent.display()))?;
    }
    Ok(())
}

fn make_absolute(path: &Path) -> Result<PathBuf, String> {
    if path.is_absolute() {
        Ok(path.to_path_buf())
    } else {
        std::env::current_dir()
            .map(|cwd| cwd.join(path))
            .map_err(|e| format!("failed resolving current dir: {e}"))
    }
}

fn write_temp_file(prefix: &str, ext: &str, content: &[u8]) -> Result<TempFileGuard, String> {
    let seq = TEMP_SEQ.fetch_add(1, Ordering::Relaxed);
    let path = std::env::temp_dir().join(format!("{prefix}_{}_{seq}.{ext}", std::process::id()));
    std::fs::write(&path, content)
        .map_err(|e| format!("failed writing temp file {}: {e}", path.display()))?;
    Ok(TempFileGuard(path))
}

fn invoke_blender_driver(
    blender: &Path,
    open_blend: Option<&Path>,
    payload_json: &[u8],
    outputs: &[(&str, &Path)],
) -> Result<String, String> {
    let payload_guard = write_temp_file("vcue_blender_payload", "json", payload_json)?;
    let script_guard = write_temp_file("vcue_blender_driver", "py", BLENDER_DRIVER_SCRIPT.as_bytes())?;
    let script_arg = script_guard.0.to_string_lossy().into_owned();
    let payload_arg = payload_guard.0.to_string_lossy().into_owned();
    let blend_arg = open_blend.map(|p| p.to_string_lossy().into_owned());

    let mut args: Vec<&str> = vec!["-b"];
    if let Some(ref b) = blend_arg {
        args.push(b);
    } else {
        args.push("--factory-startup");
    }
    args.extend(["--python-exit-code", "1", "--python", &script_arg, "--", &payload_arg]);

    let out = run_cmd_with_timeout(blender, &args, RENDER_TIMEOUT)?;
    if !out.success {
        return Err(format!(
            "blender headless execution failed (exit {:?}): {}\n{}",
            out.exit_code,
            tail_lines(&out.stderr, 20),
            tail_lines(&out.stdout, 15)
        ));
    }
    for (label, path) in outputs {
        let meta = std::fs::metadata(path)
            .map_err(|e| format!("missing rendered {label} at {}: {e}", path.display()))?;
        if meta.len() == 0 {
            return Err(format!("rendered {label} at {} is empty", path.display()));
        }
    }
    for line in out.stdout.lines() {
        if let Some(v) = line.strip_prefix("VCUE_BLENDER_VERSION:") {
            let trimmed = v.trim();
            if !trimmed.is_empty() {
                return Ok(trimmed.to_string());
            }
        }
    }
    Ok(probe_blender_binary(blender)
        .map(|(info, _)| info.version)
        .unwrap_or_else(|| "unknown".to_string()))
}

/// Build a parametric `.blend` scene from `spec` and render `viewport.png`, `depth.png`, and `pose.png`
/// headlessly using Cycles CPU (100% compatible with Blender 4.0.2 and 5.2.6 without a display server).
pub fn build_and_render_blender_passes(
    blender: &Path,
    spec: &BlenderSceneSpec,
    blend_out: &Path,
    viewport_out: &Path,
    depth_out: &Path,
    pose_out: &Path,
) -> Result<BlenderPassArtifacts, String> {
    if !blender.is_file() {
        return Err(format!("blender binary not found: {}", blender.display()));
    }
    for p in [blend_out, viewport_out, depth_out, pose_out] {
        ensure_parent_dir(p)?;
    }
    let (abs_blend, abs_vp, abs_dp, abs_po) = (
        make_absolute(blend_out)?,
        make_absolute(viewport_out)?,
        make_absolute(depth_out)?,
        make_absolute(pose_out)?,
    );
    let seq = TEMP_SEQ.fetch_add(1, Ordering::Relaxed);
    let base_name = abs_blend.file_name().and_then(|s| s.to_str()).unwrap_or("scene");
    let abs_blend_tmp = abs_blend
        .parent()
        .unwrap_or_else(|| Path::new("."))
        .join(format!(".{base_name}.{}.{seq}.tmp.blend", std::process::id()));
    let _tmp_guard = TempFileGuard(abs_blend_tmp.clone());

    let payload = BuildPayload {
        mode: "build",
        spec,
        blend_out: abs_blend.to_string_lossy().into_owned(),
        blend_tmp: abs_blend_tmp.to_string_lossy().into_owned(),
        viewport_out: abs_vp.to_string_lossy().into_owned(),
        depth_out: abs_dp.to_string_lossy().into_owned(),
        pose_out: abs_po.to_string_lossy().into_owned(),
    };
    let json = serde_json::to_vec(&payload)
        .map_err(|e| format!("failed serializing blender scene spec: {e}"))?;
    let ver = invoke_blender_driver(
        blender,
        None,
        &json,
        &[
            ("blend", &abs_blend),
            ("viewport.png", &abs_vp),
            ("depth.png", &abs_dp),
            ("pose.png", &abs_po),
        ],
    )?;
    Ok(BlenderPassArtifacts {
        blend_path: blend_out.to_path_buf(),
        viewport_png: viewport_out.to_path_buf(),
        depth_png: depth_out.to_path_buf(),
        pose_png: pose_out.to_path_buf(),
        blender_version: ver,
    })
}

/// Open an existing (possibly user-edited) `.blend` file without modifying it and re-render
/// `viewport.png`, `depth.png`, and `pose.png`.
pub fn render_passes_from_existing_blend(
    blender: &Path,
    blend_path: &Path,
    viewport_out: &Path,
    depth_out: &Path,
    pose_out: &Path,
    width: u32,
    height: u32,
) -> Result<BlenderPassArtifacts, String> {
    if !blender.is_file() {
        return Err(format!("blender binary not found: {}", blender.display()));
    }
    if !blend_path.is_file() {
        return Err(format!("blend file not found: {}", blend_path.display()));
    }
    for p in [viewport_out, depth_out, pose_out] {
        ensure_parent_dir(p)?;
    }
    let (abs_blend, abs_vp, abs_dp, abs_po) = (
        make_absolute(blend_path)?,
        make_absolute(viewport_out)?,
        make_absolute(depth_out)?,
        make_absolute(pose_out)?,
    );
    let payload = RerenderPayload {
        mode: "rerender",
        viewport_out: abs_vp.to_string_lossy().into_owned(),
        depth_out: abs_dp.to_string_lossy().into_owned(),
        pose_out: abs_po.to_string_lossy().into_owned(),
        width: width.max(16),
        height: height.max(16),
    };
    let json = serde_json::to_vec(&payload)
        .map_err(|e| format!("failed serializing rerender payload: {e}"))?;
    let ver = invoke_blender_driver(
        blender,
        Some(&abs_blend),
        &json,
        &[
            ("blend", &abs_blend),
            ("viewport.png", &abs_vp),
            ("depth.png", &abs_dp),
            ("pose.png", &abs_po),
        ],
    )?;
    Ok(BlenderPassArtifacts {
        blend_path: blend_path.to_path_buf(),
        viewport_png: viewport_out.to_path_buf(),
        depth_png: depth_out.to_path_buf(),
        pose_png: pose_out.to_path_buf(),
        blender_version: ver,
    })
}

/// Launch interactive Blender GUI detached on `blend_path`, returning the spawned child PID immediately.
pub fn launch_blender_gui(blender: &Path, blend_path: &Path) -> Result<u32, String> {
    if !blender.is_file() {
        return Err(format!("blender binary not found: {}", blender.display()));
    }
    if !blend_path.is_file() {
        return Err(format!("blend file not found: {}", blend_path.display()));
    }
    let child = Command::new(blender)
        .arg(blend_path)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .map_err(|e| format!("failed launching blender GUI {}: {e}", blender.display()))?;
    Ok(child.id())
}

fn tail_lines(text: &str, max_lines: usize) -> String {
    let lines: Vec<&str> = text.lines().collect();
    lines[lines.len().saturating_sub(max_lines)..].join("\n")
}

/// Deterministic VCUE Blender scene-builder and multi-pass renderer template.
/// Compatible with both Blender 4.0.2 and Blender 5.2.x in headless CPU Cycles mode.
const BLENDER_DRIVER_SCRIPT: &str = r#"
import bpy, bmesh, json, math, os, sys
from mathutils import Vector, Euler

def v_to_b(p): return Vector((float(p[0]), -float(p[2]), float(p[1])))

def enable_nodes(item):
    if hasattr(item, "use_nodes"):
        try: item.use_nodes = True
        except Exception: pass

def make_principled(name, rgba, rough=0.72):
    m = bpy.data.materials.new(name); enable_nodes(m)
    nt = m.node_tree; nt.nodes.clear()
    bsdf = nt.nodes.new("ShaderNodeBsdfPrincipled")
    bsdf.inputs["Base Color"].default_value = rgba
    bsdf.inputs["Roughness"].default_value = rough
    out = nt.nodes.new("ShaderNodeOutputMaterial")
    nt.links.new(bsdf.outputs["BSDF"], out.inputs["Surface"])
    return m

def make_emission(name, rgb, strength=1.0):
    m = bpy.data.materials.new(name); enable_nodes(m)
    nt = m.node_tree; nt.nodes.clear()
    em = nt.nodes.new("ShaderNodeEmission")
    em.inputs["Color"].default_value = (rgb[0], rgb[1], rgb[2], 1.0)
    em.inputs["Strength"].default_value = strength
    out = nt.nodes.new("ShaderNodeOutputMaterial")
    nt.links.new(em.outputs["Emission"], out.inputs["Surface"])
    return m

def make_depth_mat(near_m, far_m):
    m = bpy.data.materials.new("VCUE_DepthOverride"); enable_nodes(m)
    nt = m.node_tree; nt.nodes.clear()
    cam = nt.nodes.new("ShaderNodeCameraData")
    mr = nt.nodes.new("ShaderNodeMapRange"); mr.clamp = True
    mr.inputs["From Min"].default_value = float(near_m)
    mr.inputs["From Max"].default_value = float(far_m)
    mr.inputs["To Min"].default_value = 1.0
    mr.inputs["To Max"].default_value = 0.0
    em = nt.nodes.new("ShaderNodeEmission")
    out = nt.nodes.new("ShaderNodeOutputMaterial")
    nt.links.new(cam.outputs["View Z Depth"], mr.inputs["Value"])
    nt.links.new(mr.outputs["Result"], em.inputs["Color"])
    nt.links.new(em.outputs["Emission"], out.inputs["Surface"])
    return m

def set_world_bg(scene, rgba, strength):
    if scene.world is None: scene.world = bpy.data.worlds.new("VCUE_World")
    w = scene.world; enable_nodes(w)
    nt = w.node_tree; nt.nodes.clear()
    bg = nt.nodes.new("ShaderNodeBackground")
    bg.inputs["Color"].default_value = rgba; bg.inputs["Strength"].default_value = strength
    out = nt.nodes.new("ShaderNodeOutputWorld")
    nt.links.new(bg.outputs["Background"], out.inputs["Surface"])

def link_mesh(col, name, bm, loc, rot=(0.0, 0.0, 0.0), scale=(1.0, 1.0, 1.0), parent=None, mat=None):
    mesh = bpy.data.meshes.new(name + "_Mesh"); bm.to_mesh(mesh); bm.free()
    obj = bpy.data.objects.new(name, mesh)
    obj.location = loc; obj.rotation_euler = rot; obj.scale = scale
    if mat is not None: obj.data.materials.append(mat)
    col.objects.link(obj)
    if parent is not None: obj.parent = parent
    return obj

def add_box(col, name, dims, loc, rot=(0.0, 0.0, 0.0), parent=None, mat=None):
    bm = bmesh.new(); bmesh.ops.create_cube(bm, size=1.0)
    sc = (max(dims[0], 0.01), max(dims[1], 0.01), max(dims[2], 0.01))
    return link_mesh(col, name, bm, loc, rot, sc, parent, mat)

def add_cyl(col, name, radius, depth, loc, rot=(0.0, 0.0, 0.0), parent=None, mat=None):
    bm = bmesh.new()
    bmesh.ops.create_cone(bm, cap_ends=True, cap_tris=False, segments=14, radius1=radius, radius2=radius, depth=depth)
    return link_mesh(col, name, bm, loc, rot, (1.0, 1.0, 1.0), parent, mat)

def add_sphere(col, name, radius, loc, parent=None, mat=None):
    bm = bmesh.new(); bmesh.ops.create_uvsphere(bm, u_segments=14, v_segments=10, radius=radius)
    return link_mesh(col, name, bm, loc, (0.0, 0.0, 0.0), (1.0, 1.0, 1.0), parent, mat)

POSE_PRESETS = {
    "standing": (0.94, 0.0, 0.0, 0.0, (0.08, 0.14, 0.0), (-0.12, 0.0, 0.0), (0.08, -0.14, 0.0), (-0.12, 0.0, 0.0), (0.0, 0.0, 0.0), (0.0, 0.0, 0.0)),
    "looking_up": (0.94, -0.10, -0.52, 0.0, (-0.55, 0.30, 0.0), (-0.35, 0.0, 0.0), (-0.55, -0.30, 0.0), (-0.35, 0.0, 0.0), (0.0, 0.0, 0.0), (0.0, 0.0, 0.0)),
    "walking_backward_cloak": (0.92, 0.08, 0.20, 0.78, (-1.25, 0.48, 0.25), (-0.60, 0.0, 0.0), (-1.25, -0.48, -0.25), (-0.60, 0.0, 0.0), (0.28, 0.0, 0.0), (-0.28, 0.0, 0.0)),
    "kneeling": (0.56, 0.18, 0.24, 0.0, (-0.50, 0.22, 0.0), (-0.85, 0.0, 0.0), (-0.50, -0.22, 0.0), (-0.85, 0.0, 0.0), (1.25, 0.0, 0.0), (1.25, 0.0, 0.0)),
    "sitting": (0.48, 0.04, 0.05, 0.0, (-0.35, 0.16, 0.0), (-0.75, 0.0, 0.0), (-0.35, -0.16, 0.0), (-0.75, 0.0, 0.0), (-1.30, 0.0, 0.0), (-1.30, 0.0, 0.0)),
    "proclaiming": (0.95, -0.06, -0.18, 0.0, (-0.45, 0.55, 0.0), (-0.25, 0.0, 0.0), (-2.25, -0.30, 0.0), (-0.20, 0.0, 0.0), (0.12, 0.0, 0.0), (-0.12, 0.0, 0.0)),
    "resting_aged": (0.26, -0.85, -0.20, 0.18, (0.15, 0.42, 0.0), (-0.15, 0.0, 0.0), (0.15, -0.42, 0.0), (-0.15, 0.0, 0.0), (-1.38, 0.08, 0.0), (-1.32, -0.08, 0.0)),
}

POSE_COLORS = {
    "head": (1.0, 0.88, 0.08), "torso": (0.95, 0.12, 0.55),
    "l_upper_arm": (0.10, 0.92, 0.25), "l_lower_arm": (0.45, 1.0, 0.15),
    "r_upper_arm": (1.0, 0.22, 0.10), "r_lower_arm": (1.0, 0.55, 0.08),
    "l_leg": (0.10, 0.48, 1.0), "r_leg": (0.62, 0.18, 1.0),
}

def tag_limb(obj, cid, part):
    obj["vcue_role"] = "character_limb"; obj["vcue_char_id"] = cid
    obj["vcue_part"] = part; obj["vcue_pose_rgb"] = list(POSE_COLORS.get(part, (0.9, 0.9, 0.9)))

def build_mannequin(col, ch, idx):
    cid = ch["id"]
    s = max(float(ch.get("height_m", 1.80)), 0.50) / 1.80
    pz_r, t_rx, h_rx, h_rz, lau, lal, rau, ral, ll, rl = POSE_PRESETS.get(
        str(ch.get("pose", "standing")).strip().lower(), POSE_PRESETS["standing"])
    root = bpy.data.objects.new(f"VCUE_Char_{cid}", None)
    root.empty_display_type = "ARROWS"; root.empty_display_size = 0.35 * s
    root.location = v_to_b(ch["pos"])
    root.rotation_euler = Euler((0.0, 0.0, math.radians(float(ch.get("yaw_deg", 0.0)))), "XYZ")
    root["vcue_role"] = "character_root"; root["vcue_char_id"] = cid
    col.objects.link(root)

    pal = [(0.76, 0.54, 0.36, 1.0), (0.36, 0.56, 0.74, 1.0), (0.50, 0.68, 0.42, 1.0), (0.70, 0.44, 0.58, 1.0)]
    bmat = make_principled(f"VCUE_CharMat_{cid}", pal[idx % len(pal)], 0.62)
    hmat = make_principled(f"VCUE_HeadMat_{cid}", (0.86, 0.73, 0.60, 1.0), 0.55)
    pz, torso_h = pz_r * s, 0.54 * s
    tag_limb(add_box(col, f"{cid}_torso", (0.36*s, 0.22*s, torso_h), (0.0, 0.0, pz + torso_h*0.5), (t_rx, 0.0, 0.0), root, bmat), cid, "torso")
    head = add_sphere(col, f"{cid}_head", 0.115*s, (0.0, -0.02*s, pz + torso_h + 0.16*s), root, hmat)
    head.rotation_euler = Euler((h_rx, 0.0, h_rz), "XYZ"); tag_limb(head, cid, "head")
    tag_limb(add_box(col, f"{cid}_nose", (0.04*s, 0.06*s, 0.04*s), (0.0, -0.12*s, 0.0), (0.0, 0.0, 0.0), head, hmat), cid, "head")

    sh_z = pz + torso_h - 0.06 * s
    for side, sx, urot, lrot, upart, lpart in [("L", -0.24*s, lau, lal, "l_upper_arm", "l_lower_arm"), ("R", 0.24*s, rau, ral, "r_upper_arm", "r_lower_arm")]:
        sh = bpy.data.objects.new(f"{cid}_{side}_sh", None)
        sh.location = (sx, 0.0, sh_z); sh.rotation_euler = Euler(urot, "XYZ"); sh.parent = root; col.objects.link(sh)
        tag_limb(add_cyl(col, f"{cid}_{upart}", 0.048*s, 0.30*s, (0.0, 0.0, -0.15*s), (0.0, 0.0, 0.0), sh, bmat), cid, upart)
        elb = bpy.data.objects.new(f"{cid}_{side}_el", None)
        elb.location = (0.0, 0.0, -0.30*s); elb.rotation_euler = Euler(lrot, "XYZ"); elb.parent = sh; col.objects.link(elb)
        tag_limb(add_cyl(col, f"{cid}_{lpart}", 0.040*s, 0.28*s, (0.0, 0.0, -0.14*s), (0.0, 0.0, 0.0), elb, bmat), cid, lpart)

    leg_len = max(0.32 * s, pz)
    for side, hx, lrot, lpart in [("L", -0.10*s, ll, "l_leg"), ("R", 0.10*s, rl, "r_leg")]:
        hip = bpy.data.objects.new(f"{cid}_{side}_hip", None)
        hip.location = (hx, 0.0, pz); hip.rotation_euler = Euler(lrot, "XYZ"); hip.parent = root; col.objects.link(hip)
        tag_limb(add_cyl(col, f"{cid}_{lpart}", 0.062*s, leg_len, (0.0, 0.0, -leg_len*0.5), (0.0, 0.0, 0.0), hip, bmat), cid, lpart)

def build_scene(spec):
    bpy.ops.wm.read_factory_settings(use_empty=True)
    scene = bpy.context.scene; col = scene.collection
    gy = float(spec.get("ground_y", 0.0))
    g = add_box(col, "VCUE_Ground", (48.0, 48.0, 0.08), (0.0, 0.0, gy - 0.04), (0.0, 0.0, 0.0), None, make_principled("VCUE_GroundMat", (0.34, 0.33, 0.30, 1.0), 0.90))
    g["vcue_role"] = "ground"
    wall_mat = make_principled("VCUE_WallMat", (0.64, 0.58, 0.50, 1.0), 0.82)
    prop_mat = make_principled("VCUE_PropMat", (0.50, 0.45, 0.38, 1.0), 0.75)
    frame_mat = make_principled("VCUE_DoorFrameMat", (0.42, 0.30, 0.20, 1.0), 0.78)

    for el in spec.get("elements", []):
        eid, kind = el["id"], str(el.get("kind", "box")).strip().lower()
        pos, sz = el["position"], el["size"]
        sx, sy, sz_d = max(float(sz[0]), 0.05), max(float(sz[1]), 0.05), max(float(sz[2]), 0.05)
        yaw = math.radians(float(el.get("yaw_deg", 0.0)))
        center = Vector((float(pos[0]), -float(pos[2]), float(pos[1]) + sy * 0.5))
        if el.get("is_hidden_volume", False):
            hv = add_box(col, f"VCUE_Hidden_{eid}", (sx, sz_d, sy), center, (0.0, 0.0, yaw))
            hv.display_type = "WIRE"; hv.hide_render = True; hv["vcue_role"] = "hidden_volume"
        elif kind in ("doorway", "door", "opening", "arch"):
            dr = bpy.data.objects.new(f"VCUE_Door_{eid}", None)
            dr.location = Vector((float(pos[0]), -float(pos[2]), float(pos[1]))); dr.rotation_euler = Euler((0.0, 0.0, yaw), "XYZ")
            col.objects.link(dr)
            pt, dd, ow = max(0.08, min(sx, sz_d)*0.15), max(0.12, min(sx, sz_d)), max(sx, sz_d)
            for tag, ox in [("L", -(ow*0.5 + pt*0.5)), ("R", ow*0.5 + pt*0.5)]:
                add_box(col, f"VCUE_Door_{eid}_{tag}", (pt, dd, sy), (ox, 0.0, sy*0.5), (0.0, 0.0, 0.0), dr, frame_mat)["vcue_role"] = "set_element"
            add_box(col, f"VCUE_Door_{eid}_Top", (ow + pt*2.0, dd, pt), (0.0, 0.0, sy + pt*0.5), (0.0, 0.0, 0.0), dr, frame_mat)["vcue_role"] = "set_element"
        elif kind in ("pillar", "column", "tree"):
            add_cyl(col, f"VCUE_Set_{eid}", max(sx, sz_d)*0.5, sy, center, (0.0, 0.0, yaw), None, prop_mat)["vcue_role"] = "set_element"
        elif kind in ("rock", "dome", "bush"):
            obj = add_sphere(col, f"VCUE_Set_{eid}", 0.5, center, None, prop_mat)
            obj.scale = (sx, sz_d, sy); obj.rotation_euler = Euler((0.0, 0.0, yaw), "XYZ"); obj["vcue_role"] = "set_element"
        else:
            mat = wall_mat if kind in ("wall", "tent", "curtain", "structure") else prop_mat
            add_box(col, f"VCUE_Set_{eid}", (sx, sz_d, sy), center, (0.0, 0.0, yaw), None, mat)["vcue_role"] = "set_element"

    for idx, ch in enumerate(spec.get("characters", [])): build_mannequin(col, ch, idx)

    cd = bpy.data.cameras.new("VCUE_Camera")
    cd.lens = max(float(spec.get("focal_mm", 35.0)), 8.0); cd.sensor_fit = "VERTICAL"; cd.sensor_height = 24.0
    cd.clip_start = 0.05; cd.clip_end = 500.0
    cam = bpy.data.objects.new("VCUE_Camera", cd)
    cloc, ctgt = v_to_b(spec["camera_pos"]), v_to_b(spec["camera_look_at"])
    lv = ctgt - cloc
    if lv.length < 1e-4: lv = Vector((0.0, 1.0, 0.0))
    cam.location = cloc; cam.rotation_euler = lv.to_track_quat("-Z", "Y").to_euler()
    col.objects.link(cam); scene.camera = cam

    sd = bpy.data.lights.new("VCUE_Sun", type="SUN"); sd.energy = 3.2
    sun = bpy.data.objects.new("VCUE_Sun", sd)
    az, el = math.radians(float(spec.get("sun_azimuth_deg", 135.0))), math.radians(float(spec.get("sun_elevation_deg", 35.0)))
    to_sun = Vector((math.sin(az)*math.cos(el), math.cos(az)*math.cos(el), math.sin(el)))
    if to_sun.length < 1e-4: to_sun = Vector((0.5, 0.5, 0.7)).normalized()
    sun.location = (0.0, 0.0, gy + 12.0); sun.rotation_euler = (-to_sun).to_track_quat("-Z", "Y").to_euler()
    col.objects.link(sun)

    set_world_bg(scene, (0.20, 0.24, 0.30, 1.0), 0.65)
    scene.render.resolution_x = max(16, int(spec.get("width", 512)))
    scene.render.resolution_y = max(16, int(spec.get("height", 288)))
    scene.render.resolution_percentage = 100
    scene.render.image_settings.file_format = "PNG"; scene.render.use_file_extension = True
    return scene

def configure_cycles(scene, samples, max_bounces):
    scene.render.engine = "CYCLES"; scene.cycles.device = "CPU"
    scene.cycles.samples = samples; scene.cycles.use_denoising = False
    scene.cycles.max_bounces = max_bounces
    scene.cycles.diffuse_bounces = min(1, max_bounces); scene.cycles.glossy_bounces = min(1, max_bounces)
    scene.cycles.transmission_bounces = 0; scene.cycles.volume_bounces = 0

def compute_depth_bounds(scene):
    if scene.camera is None: return (0.5, 25.0)
    cp = scene.camera.matrix_world.translation
    dists = [(o.matrix_world.translation - cp).length for o in scene.objects
             if o.type == "MESH" and not o.hide_render and o.get("vcue_role") != "ground"]
    dists = [d for d in dists if d > 0.05]
    if not dists: return (0.5, 25.0)
    near_m = max(0.25, min(dists) * 0.45)
    return (near_m, max(near_m + 3.0, max(dists) * 1.45))

def render_all_passes(scene, viewport_out, depth_out, pose_out):
    if scene.camera is None:
        scene.camera = next((o for o in scene.objects if o.type == "CAMERA"), None)
    if scene.camera is None: raise RuntimeError("No camera object present in Blender scene")
    scene.render.image_settings.file_format = "PNG"; scene.render.use_file_extension = True
    vl = scene.view_layers[0]

    vl.material_override = None; configure_cycles(scene, 4, 2)
    scene.render.filepath = viewport_out; bpy.ops.render.render(write_still=True)

    near_m, far_m = compute_depth_bounds(scene)
    try: scene.view_settings.view_transform = "Standard"
    except Exception: pass
    set_world_bg(scene, (0.0, 0.0, 0.0, 1.0), 0.0)
    vl.material_override = make_depth_mat(near_m, far_m); configure_cycles(scene, 1, 0)
    scene.render.filepath = depth_out; bpy.ops.render.render(write_still=True)

    vl.material_override = None
    black_mat = make_emission("VCUE_BlackOccluder", (0.0, 0.0, 0.0), 0.0)
    pose_cache = {}
    for o in scene.objects:
        if o.type != "MESH" or o.hide_render: continue
        if o.get("vcue_role") == "character_limb" or o.name.startswith("VCUE_Char_"):
            rgb = o.get("vcue_pose_rgb") or (0.2, 0.9, 0.8)
            k = (round(float(rgb[0]), 3), round(float(rgb[1]), 3), round(float(rgb[2]), 3))
            if k not in pose_cache: pose_cache[k] = make_emission(f"VCUE_Pose_{len(pose_cache)}", k, 1.0)
            o.data.materials.clear(); o.data.materials.append(pose_cache[k])
        else:
            o.data.materials.clear(); o.data.materials.append(black_mat)
    configure_cycles(scene, 1, 0)
    scene.render.filepath = pose_out; bpy.ops.render.render(write_still=True)

def main():
    v = bpy.app.version
    print(f"VCUE_BLENDER_VERSION:{v[0]}.{v[1]}.{v[2]}")
    argv = sys.argv
    if "--" not in argv: raise RuntimeError("Missing payload path after --")
    with open(argv[argv.index("--") + 1], "r", encoding="utf-8") as fh: payload = json.load(fh)
    if payload["mode"] == "build":
        scene = build_scene(payload["spec"])
        bpy.ops.wm.save_as_mainfile(filepath=payload["blend_tmp"], compress=False)
        os.replace(payload["blend_tmp"], payload["blend_out"])
        render_all_passes(scene, payload["viewport_out"], payload["depth_out"], payload["pose_out"])
    elif payload["mode"] == "rerender":
        scene = bpy.context.scene
        scene.render.resolution_x = max(16, int(payload["width"]))
        scene.render.resolution_y = max(16, int(payload["height"]))
        scene.render.resolution_percentage = 100
        render_all_passes(scene, payload["viewport_out"], payload["depth_out"], payload["pose_out"])
    else:
        raise RuntimeError(f"Unknown mode: {payload['mode']}")

if __name__ == "__main__": main()
"#;
