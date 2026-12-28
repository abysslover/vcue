use crate::blender_script::{expand_hollow_architecture, BLENDER_DRIVER_SCRIPT};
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
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub end_pos: Option<[f32; 3]>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub end_yaw_deg: Option<f32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub end_pose: Option<String>,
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
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub end_camera_pos: Option<[f32; 3]>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub end_camera_look_at: Option<[f32; 3]>,
    pub focal_mm: f32,
    pub sun_azimuth_deg: f32,
    pub sun_elevation_deg: f32,
    pub width: u32,
    pub height: u32,
}

/// Output artifact paths produced by headless Blender pass rendering (Start + optional End pose).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BlenderPassArtifacts {
    pub blend_path: PathBuf,
    pub viewport_png: PathBuf,
    pub depth_png: PathBuf,
    pub pose_png: PathBuf,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub end_viewport_png: Option<PathBuf>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub end_depth_png: Option<PathBuf>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub end_pose_png: Option<PathBuf>,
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
    #[serde(skip_serializing_if = "Option::is_none")]
    end_viewport_out: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    end_depth_out: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    end_pose_out: Option<String>,
}

#[derive(Debug, Serialize)]
struct RerenderPayload {
    mode: &'static str,
    viewport_out: String,
    depth_out: String,
    pose_out: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    end_viewport_out: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    end_depth_out: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    end_pose_out: Option<String>,
    width: u32,
    height: u32,
}

struct TempFileGuard(PathBuf);
impl Drop for TempFileGuard {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.0);
    }
}

struct PrivateRuntimeDir(PathBuf);
impl PrivateRuntimeDir {
    fn create() -> Result<Self, String> {
        let seq = TEMP_SEQ.fetch_add(1, Ordering::Relaxed);
        let dir =
            std::env::temp_dir().join(format!("vcue_blender_xdg_{}_{seq}", std::process::id()));
        std::fs::create_dir_all(&dir).map_err(|e| {
            format!(
                "failed creating private XDG_RUNTIME_DIR {}: {e}",
                dir.display()
            )
        })?;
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
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// Derive the sibling end-pose output path for a start-pose PNG (e.g. `viewport.png` -> `viewport_end.png`).
pub fn derive_end_pass_path(start_path: &Path) -> PathBuf {
    let stem = start_path
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or("pass");
    let ext = start_path
        .extension()
        .and_then(|e| e.to_str())
        .unwrap_or("png");
    let file_name = format!("{stem}_end.{ext}");
    match start_path.parent() {
        Some(parent) if !parent.as_os_str().is_empty() => parent.join(file_name),
        _ => PathBuf::from(file_name),
    }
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
    if cfg!(windows) {
        "blender.exe"
    } else {
        "blender"
    }
}

fn scan_workspace_blenders(ws: &Path) -> Option<BlenderBinaryInfo> {
    let roots = [
        ws.join("third_party").join("apps").join("blender"),
        ws.join("src")
            .join("third_party")
            .join("apps")
            .join("blender"),
    ];
    let mut found: Vec<(BlenderBinaryInfo, u32)> = Vec::new();
    for root in roots {
        let Ok(entries) = std::fs::read_dir(&root) else {
            continue;
        };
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

fn run_cmd_with_timeout(
    program: &Path,
    args: &[&str],
    timeout: Duration,
) -> Result<CmdOutput, String> {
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
        if let Some(ref mut r) = out_pipe {
            let _ = r.read_to_end(&mut buf);
        }
        String::from_utf8_lossy(&buf).into_owned()
    });
    let err_t = thread::spawn(move || {
        let mut buf = Vec::new();
        if let Some(ref mut r) = err_pipe {
            let _ = r.read_to_end(&mut buf);
        }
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
                return Err(format!(
                    "process {} timed out after {}s",
                    program.display(),
                    timeout.as_secs()
                ));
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

fn non_empty_path(abs: &Path, orig: &Path) -> Option<PathBuf> {
    std::fs::metadata(abs)
        .ok()
        .filter(|m| m.len() > 0)
        .map(|_| orig.to_path_buf())
}

fn invoke_blender_driver(
    blender: &Path,
    open_blend: Option<&Path>,
    payload_json: &[u8],
    outputs: &[(&str, &Path)],
) -> Result<String, String> {
    let payload_guard = write_temp_file("vcue_blender_payload", "json", payload_json)?;
    let script_guard =
        write_temp_file("vcue_blender_driver", "py", BLENDER_DRIVER_SCRIPT.as_bytes())?;
    let script_arg = script_guard.0.to_string_lossy().into_owned();
    let payload_arg = payload_guard.0.to_string_lossy().into_owned();
    let blend_arg = open_blend.map(|p| p.to_string_lossy().into_owned());

    let mut args: Vec<&str> = vec!["-b"];
    if let Some(ref b) = blend_arg {
        args.push(b);
    } else {
        args.push("--factory-startup");
    }
    args.extend([
        "--python-exit-code",
        "1",
        "--python",
        &script_arg,
        "--",
        &payload_arg,
    ]);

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

/// Build a parametric `.blend` scene from `spec` and render Start (`viewport.png`, `depth.png`,
/// `pose.png`) AND End (`viewport_end.png`, `depth_end.png`, `pose_end.png`) passes in one
/// headless Blender Cycles CPU invocation.
pub fn build_and_render_blender_passes(
    blender: &Path,
    spec: &BlenderSceneSpec,
    blend_out: &Path,
    viewport_out: &Path,
    depth_out: &Path,
    pose_out: &Path,
) -> Result<BlenderPassArtifacts, String> {
    let end_vp = derive_end_pass_path(viewport_out);
    let end_dp = derive_end_pass_path(depth_out);
    let end_po = derive_end_pass_path(pose_out);
    build_and_render_blender_passes_with_end(
        blender,
        spec,
        blend_out,
        viewport_out,
        depth_out,
        pose_out,
        &end_vp,
        &end_dp,
        &end_po,
    )
}

/// Same as `build_and_render_blender_passes`, with explicit output paths for the End-pose passes.
#[allow(clippy::too_many_arguments)]
pub fn build_and_render_blender_passes_with_end(
    blender: &Path,
    spec: &BlenderSceneSpec,
    blend_out: &Path,
    viewport_out: &Path,
    depth_out: &Path,
    pose_out: &Path,
    end_viewport_out: &Path,
    end_depth_out: &Path,
    end_pose_out: &Path,
) -> Result<BlenderPassArtifacts, String> {
    if !blender.is_file() {
        return Err(format!("blender binary not found: {}", blender.display()));
    }
    for p in [
        blend_out,
        viewport_out,
        depth_out,
        pose_out,
        end_viewport_out,
        end_depth_out,
        end_pose_out,
    ] {
        ensure_parent_dir(p)?;
    }
    let (abs_blend, abs_vp, abs_dp, abs_po, abs_evp, abs_edp, abs_epo) = (
        make_absolute(blend_out)?,
        make_absolute(viewport_out)?,
        make_absolute(depth_out)?,
        make_absolute(pose_out)?,
        make_absolute(end_viewport_out)?,
        make_absolute(end_depth_out)?,
        make_absolute(end_pose_out)?,
    );
    let seq = TEMP_SEQ.fetch_add(1, Ordering::Relaxed);
    let base_name = abs_blend
        .file_name()
        .and_then(|s| s.to_str())
        .unwrap_or("scene");
    let abs_blend_tmp = abs_blend
        .parent()
        .unwrap_or_else(|| Path::new("."))
        .join(format!(".{base_name}.{}.{seq}.tmp.blend", std::process::id()));
    let _tmp_guard = TempFileGuard(abs_blend_tmp.clone());

    let mut expanded_spec = spec.clone();
    expanded_spec.elements = expand_hollow_architecture(&spec.elements, spec.ground_y);

    let payload = BuildPayload {
        mode: "build",
        spec: &expanded_spec,
        blend_out: abs_blend.to_string_lossy().into_owned(),
        blend_tmp: abs_blend_tmp.to_string_lossy().into_owned(),
        viewport_out: abs_vp.to_string_lossy().into_owned(),
        depth_out: abs_dp.to_string_lossy().into_owned(),
        pose_out: abs_po.to_string_lossy().into_owned(),
        end_viewport_out: Some(abs_evp.to_string_lossy().into_owned()),
        end_depth_out: Some(abs_edp.to_string_lossy().into_owned()),
        end_pose_out: Some(abs_epo.to_string_lossy().into_owned()),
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
        end_viewport_png: non_empty_path(&abs_evp, end_viewport_out),
        end_depth_png: non_empty_path(&abs_edp, end_depth_out),
        end_pose_png: non_empty_path(&abs_epo, end_pose_out),
        blender_version: ver,
    })
}

/// Open an existing (possibly user-edited) `.blend` file without modifying it and re-render
/// Start and End `viewport.png`, `depth.png`, and `pose.png`.
pub fn render_passes_from_existing_blend(
    blender: &Path,
    blend_path: &Path,
    viewport_out: &Path,
    depth_out: &Path,
    pose_out: &Path,
    width: u32,
    height: u32,
) -> Result<BlenderPassArtifacts, String> {
    let end_vp = derive_end_pass_path(viewport_out);
    let end_dp = derive_end_pass_path(depth_out);
    let end_po = derive_end_pass_path(pose_out);
    render_passes_from_existing_blend_with_end(
        blender,
        blend_path,
        viewport_out,
        depth_out,
        pose_out,
        &end_vp,
        &end_dp,
        &end_po,
        width,
        height,
    )
}

/// Same as `render_passes_from_existing_blend`, with explicit End-pose output paths.
#[allow(clippy::too_many_arguments)]
pub fn render_passes_from_existing_blend_with_end(
    blender: &Path,
    blend_path: &Path,
    viewport_out: &Path,
    depth_out: &Path,
    pose_out: &Path,
    end_viewport_out: &Path,
    end_depth_out: &Path,
    end_pose_out: &Path,
    width: u32,
    height: u32,
) -> Result<BlenderPassArtifacts, String> {
    if !blender.is_file() {
        return Err(format!("blender binary not found: {}", blender.display()));
    }
    if !blend_path.is_file() {
        return Err(format!("blend file not found: {}", blend_path.display()));
    }
    for p in [
        viewport_out,
        depth_out,
        pose_out,
        end_viewport_out,
        end_depth_out,
        end_pose_out,
    ] {
        ensure_parent_dir(p)?;
    }
    let (abs_blend, abs_vp, abs_dp, abs_po, abs_evp, abs_edp, abs_epo) = (
        make_absolute(blend_path)?,
        make_absolute(viewport_out)?,
        make_absolute(depth_out)?,
        make_absolute(pose_out)?,
        make_absolute(end_viewport_out)?,
        make_absolute(end_depth_out)?,
        make_absolute(end_pose_out)?,
    );
    let payload = RerenderPayload {
        mode: "rerender",
        viewport_out: abs_vp.to_string_lossy().into_owned(),
        depth_out: abs_dp.to_string_lossy().into_owned(),
        pose_out: abs_po.to_string_lossy().into_owned(),
        end_viewport_out: Some(abs_evp.to_string_lossy().into_owned()),
        end_depth_out: Some(abs_edp.to_string_lossy().into_owned()),
        end_pose_out: Some(abs_epo.to_string_lossy().into_owned()),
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
        end_viewport_png: non_empty_path(&abs_evp, end_viewport_out),
        end_depth_png: non_empty_path(&abs_edp, end_depth_out),
        end_pose_png: non_empty_path(&abs_epo, end_pose_out),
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
