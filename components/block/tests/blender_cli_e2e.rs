use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Mutex;
use vcue_block::{
    build_and_render_blender_passes, evaluate_spatial_blocking,
    render_passes_from_existing_blend, BlenderCharacter, BlenderSceneSpec, BlenderSetElement,
};
#[cfg(unix)]
use vcue_block::{find_blender_bin, launch_blender_gui};

static ENV_LOCK: Mutex<()> = Mutex::new(());
static TEST_SEQ: AtomicU64 = AtomicU64::new(1);

struct TempDirGuard(PathBuf);

impl TempDirGuard {
    fn new(prefix: &str) -> Self {
        let seq = TEST_SEQ.fetch_add(1, Ordering::Relaxed);
        let dir = std::env::temp_dir().join(format!("{prefix}_{}_{}", std::process::id(), seq));
        fs::create_dir_all(&dir).expect("create temp test dir");
        Self(dir)
    }

    fn path(&self) -> &Path {
        &self.0
    }
}

impl Drop for TempDirGuard {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

/// Create a tiny executable stub that prints `Blender <ver>` when invoked with `--version`.
#[cfg(unix)]
fn write_fake_blender(path: &Path, version_str: &str) {
    use std::os::unix::fs::PermissionsExt;
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).expect("create fake blender parent");
    }
    let body = format!("#!/bin/sh\necho \"Blender {version_str}\"\n");
    fs::write(path, body).expect("write fake blender");
    let mut perms = fs::metadata(path).expect("stat fake blender").permissions();
    perms.set_mode(0o755);
    fs::set_permissions(path, perms).expect("chmod fake blender");
}

#[cfg(unix)]
#[test]
fn find_blender_bin_respects_priority_and_highest_semver() {
    let _guard = ENV_LOCK.lock().unwrap();
    let root = TempDirGuard::new("vcue_blender_discovery");
    let ws = root.path().join("ws");

    let cfg_bin = root.path().join("configured/blender");
    let env_bin = root.path().join("env/blender");
    let ws_old = ws.join("third_party/apps/blender/blender-4.0.2/blender");
    let ws_new = ws.join("src/third_party/apps/blender/blender-5.2.6/blender");
    let ws_mid = ws.join("third_party/apps/blender/blender-5.1.0/blender");
    let path_dir = root.path().join("fake_path");
    let path_bin = path_dir.join("blender");
    let fake_home = root.path().join("fake_home");

    write_fake_blender(&cfg_bin, "5.3.0");
    write_fake_blender(&env_bin, "5.2.9");
    write_fake_blender(&ws_old, "4.0.2");
    write_fake_blender(&ws_new, "5.2.6");
    write_fake_blender(&ws_mid, "5.1.0");
    write_fake_blender(&path_bin, "4.0.1");

    let orig_vcue = std::env::var_os("VCUE_BLENDER");
    let orig_path = std::env::var_os("PATH");
    let orig_home = std::env::var_os("HOME");

    std::env::set_var("VCUE_BLENDER", &env_bin);
    std::env::set_var("PATH", &path_dir);
    std::env::set_var("HOME", &fake_home);

    // 1. Explicit configured path wins over VCUE_BLENDER, workspace, and PATH
    let res1 = find_blender_bin(Some(&cfg_bin), Some(&ws)).expect("configured blender");
    assert_eq!(res1.path, cfg_bin);
    assert_eq!(res1.version, "5.3.0");
    assert_eq!((res1.major, res1.minor), (5, 3));

    // 2. VCUE_BLENDER wins over workspace and PATH when configured is None
    let res2 = find_blender_bin(None, Some(&ws)).expect("env blender");
    assert_eq!(res2.path, env_bin);
    assert_eq!(res2.version, "5.2.9");
    assert_eq!((res2.major, res2.minor), (5, 2));

    // 3. Workspace scan picks highest semver (5.2.6 > 5.1.0 > 4.0.2)
    std::env::remove_var("VCUE_BLENDER");
    let res3 = find_blender_bin(None, Some(&ws)).expect("workspace highest semver");
    assert_eq!(res3.path, ws_new);
    assert_eq!(res3.version, "5.2.6");
    assert_eq!((res3.major, res3.minor), (5, 2));

    // 4. PATH fallback when no configured, no VCUE_BLENDER, no workspace, no $HOME/bin/blender
    let res4 = find_blender_bin(None, None).expect("path blender");
    assert_eq!(res4.path, path_bin);
    assert_eq!(res4.version, "4.0.1");
    assert_eq!((res4.major, res4.minor), (4, 0));

    // Restore original environment variables
    match orig_vcue {
        Some(v) => std::env::set_var("VCUE_BLENDER", v),
        None => std::env::remove_var("VCUE_BLENDER"),
    }
    match orig_path {
        Some(v) => std::env::set_var("PATH", v),
        None => std::env::remove_var("PATH"),
    }
    match orig_home {
        Some(v) => std::env::set_var("HOME", v),
        None => std::env::remove_var("HOME"),
    }
}

fn genesis_altar_scene() -> BlenderSceneSpec {
    BlenderSceneSpec {
        shot_id: "shot_altar_covenant".to_string(),
        ground_y: 0.0,
        elements: vec![BlenderSetElement {
            id: "altar_01".to_string(),
            name: "Stone Altar".to_string(),
            kind: "altar".to_string(),
            position: [0.0, 0.0, -1.5],
            size: [1.6, 1.0, 1.1],
            yaw_deg: 0.0,
            is_hidden_volume: false,
        }],
        characters: vec![
            BlenderCharacter {
                id: "chr_noah".to_string(),
                label: "Noah".to_string(),
                pos: [-0.9, 0.0, 0.2],
                yaw_deg: 20.0,
                pose: "looking_up".to_string(),
                height_m: 1.80,
                ..BlenderCharacter::default()
            },
            BlenderCharacter {
                id: "chr_shem".to_string(),
                label: "Shem".to_string(),
                pos: [1.1, 0.0, 0.4],
                yaw_deg: 270.0,
                pose: "standing".to_string(),
                height_m: 1.78,
                ..BlenderCharacter::default()
            },
        ],
        props: Vec::new(),
        camera_pos: [0.0, 1.5, 4.2],
        camera_look_at: [0.0, 1.6, 0.0],
        end_camera_pos: None,
        end_camera_look_at: None,
        focal_mm: 35.0,
        sun_azimuth_deg: 270.0,
        sun_elevation_deg: 20.0,
        rainbow_enabled: false,
        rainbow_mode: None,
        width: 320,
        height: 180,
    }
}

fn doorway_occlusion_scene() -> BlenderSceneSpec {
    BlenderSceneSpec {
        shot_id: "shot_tent_doorway".to_string(),
        ground_y: 0.0,
        elements: vec![
            BlenderSetElement {
                id: "wall_sw".to_string(),
                name: "Tent South-West Wall".to_string(),
                kind: "wall".to_string(),
                position: [-1.65, 0.0, 0.0],
                size: [1.7, 2.2, 0.2],
                yaw_deg: 0.0,
                is_hidden_volume: false,
            },
            BlenderSetElement {
                id: "door_main".to_string(),
                name: "Tent Entrance".to_string(),
                kind: "doorway".to_string(),
                position: [0.0, 0.0, 0.0],
                size: [1.6, 2.0, 0.2],
                yaw_deg: 0.0,
                is_hidden_volume: false,
            },
            BlenderSetElement {
                id: "hv_bed".to_string(),
                name: "Hidden Interior Volume".to_string(),
                kind: "box".to_string(),
                position: [-1.85, 0.0, -1.35],
                size: [0.9, 1.0, 1.9],
                yaw_deg: 0.0,
                is_hidden_volume: true,
            },
        ],
        characters: vec![
            BlenderCharacter {
                id: "chr_shem".to_string(),
                label: "Shem".to_string(),
                pos: [-0.25, 0.0, 0.8],
                yaw_deg: 0.0,
                pose: "walking_backward_cloak".to_string(),
                height_m: 1.78,
                end_pos: Some([-0.25, 0.0, 0.0]),
                end_yaw_deg: Some(0.0),
                end_pose: Some("walking_backward_cloak".to_string()),
                ..BlenderCharacter::default()
            },
            BlenderCharacter {
                id: "chr_japheth".to_string(),
                label: "Japheth".to_string(),
                pos: [0.25, 0.0, 0.8],
                yaw_deg: 0.0,
                pose: "walking_backward_cloak".to_string(),
                height_m: 1.76,
                end_pos: Some([0.25, 0.0, 0.0]),
                end_yaw_deg: Some(0.0),
                end_pose: Some("walking_backward_cloak".to_string()),
                ..BlenderCharacter::default()
            },
        ],
        props: Vec::new(),
        camera_pos: [0.0, 1.55, 6.5],
        camera_look_at: [0.0, 1.5, 0.0],
        end_camera_pos: None,
        end_camera_look_at: None,
        focal_mm: 85.0,
        sun_azimuth_deg: 135.0,
        sun_elevation_deg: 35.0,
        rainbow_enabled: false,
        rainbow_mode: None,
        width: 320,
        height: 180,
    }
}

#[test]
fn spatial_eval_passes_valid_altar_and_doorway_occlusion_scenes() {
    // 1. Altar scene with valid same-side previous camera
    let altar = genesis_altar_scene();
    let report = evaluate_spatial_blocking(&altar, Some([-1.2, 1.5, 4.0]), false);
    assert!(
        report.all_passed,
        "expected altar scene to pass: {:?}",
        report.checks
    );
    assert_eq!(report.routed_views.len(), 2);
    assert_eq!(report.routed_views[0].character_id, "chr_noah");
    assert_eq!(report.routed_views[0].primary_angle, "Front0");
    assert_eq!(report.routed_views[1].character_id, "chr_shem");
    assert_eq!(report.routed_views[1].primary_angle, "RightPos90");
    assert!(report.prompt_spatial_hint.contains("Camera 35mm"));
    assert!(report.prompt_spatial_hint.contains("Noah"));
    assert!(report.prompt_spatial_hint.contains("Shem"));

    // 2. Doorway occlusion scene: wall fully hides hidden volume & 1.6x2.0m door fits two brothers
    let door_scene = doorway_occlusion_scene();
    let door_report = evaluate_spatial_blocking(&door_scene, None, false);
    assert!(
        door_report.all_passed,
        "expected doorway occlusion scene to pass: {:?}",
        door_report.checks
    );
    let hv_check = door_report
        .checks
        .iter()
        .find(|c| c.id == "hidden_volume_occlusion")
        .unwrap();
    assert!(hv_check.passed);
    assert!(hv_check.detail.contains("0 visible samples"));

    // 3. Valid rainbow scene (24mm tilted up +8 deg looking East away from West sun)
    let mut rainbow_scene = genesis_altar_scene();
    rainbow_scene.camera_pos = [0.0, 1.5, 0.0];
    rainbow_scene.camera_look_at = [20.0, 4.31, 0.0];
    rainbow_scene.focal_mm = 24.0;
    rainbow_scene.sun_azimuth_deg = 270.0;
    rainbow_scene.sun_elevation_deg = 20.0;
    rainbow_scene.characters[0].pos = [5.0, 0.0, 0.0];
    rainbow_scene.characters[1].pos = [6.0, 0.0, 1.0];
    let rb_report = evaluate_spatial_blocking(&rainbow_scene, None, true);
    let rb_check = rb_report
        .checks
        .iter()
        .find(|c| c.id == "rainbow_arc")
        .unwrap();
    assert!(rb_check.passed, "expected rainbow pass: {:?}", rb_check);
}

#[test]
fn spatial_eval_catches_floating_exposed_hidden_volume_and_180_violation() {
    // 1. Floating character fails ground_contact
    let mut floating = genesis_altar_scene();
    floating.characters[0].pos[1] = 0.25;
    let r_float = evaluate_spatial_blocking(&floating, None, false);
    assert!(!r_float.all_passed);
    let gc = r_float
        .checks
        .iter()
        .find(|c| c.id == "ground_contact")
        .unwrap();
    assert!(!gc.passed);

    // 2. Exposed hidden volume fails hidden_volume_occlusion
    let mut exposed = doorway_occlusion_scene();
    exposed.camera_pos = [3.0, 1.5, 2.0];
    exposed.camera_look_at = [-1.0, 0.6, -1.0];
    exposed.focal_mm = 35.0;
    let r_exp = evaluate_spatial_blocking(&exposed, None, false);
    assert!(!r_exp.all_passed);
    let hv = r_exp
        .checks
        .iter()
        .find(|c| c.id == "hidden_volume_occlusion")
        .unwrap();
    assert!(!hv.passed);

    // 3. Crossing the 180-degree line of action fails line_of_action_180
    let mut crossed = genesis_altar_scene();
    crossed.camera_pos = [0.0, 1.5, -4.2];
    crossed.camera_look_at = [0.0, 1.5, 0.3];
    let r_180 = evaluate_spatial_blocking(&crossed, Some([0.0, 1.5, 4.2]), false);
    assert!(!r_180.all_passed);
    let c180 = r_180
        .checks
        .iter()
        .find(|c| c.id == "line_of_action_180")
        .unwrap();
    assert!(!c180.passed);
}

#[cfg(unix)]
#[test]
fn launch_blender_gui_spawns_detached_and_validates_paths() {
    let dir = TempDirGuard::new("vcue_blender_gui");
    let fake_bin = dir.path().join("fake_blender");
    let fake_blend = dir.path().join("scene.blend");
    write_fake_blender(&fake_bin, "5.2.6");
    fs::write(&fake_blend, b"BLENDER-v402").expect("write dummy blend");

    assert!(launch_blender_gui(&dir.path().join("missing"), &fake_blend).is_err());
    assert!(launch_blender_gui(&fake_bin, &dir.path().join("missing.blend")).is_err());

    let pid = launch_blender_gui(&fake_bin, &fake_blend).expect("launch_blender_gui should spawn");
    assert!(pid > 0);
}

#[cfg(unix)]
#[test]
fn headless_blender_isolates_xdg_runtime_dir_and_cleans_up() {
    use std::os::unix::fs::PermissionsExt;

    let _guard = ENV_LOCK.lock().unwrap();
    let dir = TempDirGuard::new("vcue_blender_xdg_iso");
    let fake_bin = dir.path().join("fake_blender_xdg");
    let log_path = dir.path().join("xdg_log.txt");

    let script = format!(
        r#"#!/bin/sh
set -eu
echo "$XDG_RUNTIME_DIR" >> "{log}"
if [ ! -d "$XDG_RUNTIME_DIR" ]; then
    echo "missing XDG_RUNTIME_DIR" >&2
    exit 2
fi
for a in "$@"; do
    if [ "$a" = "--version" ]; then
        echo "Blender 5.2.6"
        exit 0
    fi
done
payload=""
prev=""
for a in "$@"; do
    if [ "$prev" = "--" ]; then
        payload="$a"
        break
    fi
    prev="$a"
done
extract() {{
    sed -n "s/.*\"$1\":\"\([^\"]*\)\".*/\1/p" "$payload"
}}
for key in blend_out viewport_out depth_out pose_out; do
    p="$(extract "$key")"
    if [ -n "$p" ]; then
        mkdir -p "$(dirname "$p")"
        printf 'OK' > "$p"
    fi
done
echo "VCUE_BLENDER_VERSION:5.2.6"
"#,
        log = log_path.display()
    );
    fs::write(&fake_bin, script).expect("write fake blender");
    let mut perms = fs::metadata(&fake_bin).expect("stat fake blender").permissions();
    perms.set_mode(0o755);
    fs::set_permissions(&fake_bin, perms).expect("chmod fake blender");

    let orig_xdg = std::env::var_os("XDG_RUNTIME_DIR");
    let fake_gvfs_parent = "/run/user/99999";
    std::env::set_var("XDG_RUNTIME_DIR", fake_gvfs_parent);

    // 1. Version probe
    let info = find_blender_bin(Some(&fake_bin), None).expect("probe fake blender");
    assert_eq!(info.version, "5.2.6");

    // 2. Build & render passes
    let blend_out = dir.path().join("s1.blend");
    let vp_out = dir.path().join("vp.png");
    let dp_out = dir.path().join("dp.png");
    let po_out = dir.path().join("po.png");
    let spec = genesis_altar_scene();
    build_and_render_blender_passes(&fake_bin, &spec, &blend_out, &vp_out, &dp_out, &po_out)
        .expect("build passes with isolated XDG_RUNTIME_DIR");

    // 3. Re-render from existing .blend
    let vp2 = dir.path().join("vp2.png");
    let dp2 = dir.path().join("dp2.png");
    let po2 = dir.path().join("po2.png");
    render_passes_from_existing_blend(&fake_bin, &blend_out, &vp2, &dp2, &po2, 160, 90)
        .expect("reimport passes with isolated XDG_RUNTIME_DIR");

    match orig_xdg {
        Some(v) => std::env::set_var("XDG_RUNTIME_DIR", v),
        None => std::env::remove_var("XDG_RUNTIME_DIR"),
    }

    let log_text = fs::read_to_string(&log_path).expect("read xdg log");
    let recorded: Vec<&str> = log_text.lines().filter(|l| !l.trim().is_empty()).collect();
    assert!(recorded.len() >= 3, "expected >=3 headless calls, got {recorded:?}");
    for xdg in recorded {
        assert_ne!(xdg, fake_gvfs_parent, "must not inherit outer XDG_RUNTIME_DIR");
        assert!(
            !xdg.starts_with("/run/user/"),
            "headless XDG_RUNTIME_DIR must not be under /run/user/: {xdg}"
        );
        assert!(
            !Path::new(xdg).exists(),
            "private XDG_RUNTIME_DIR must be cleaned up after exit: {xdg}"
        );
    }
}

fn verify_headless_blender_roundtrip(blender_path: &Path) {
    let dir = TempDirGuard::new("vcue_blender_e2e");
    let blend_out = dir.path().join("shot_altar.blend");
    let viewport_out = dir.path().join("viewport.png");
    let depth_out = dir.path().join("depth.png");
    let pose_out = dir.path().join("pose.png");

    let mut spec = genesis_altar_scene();
    spec.width = 160;
    spec.height = 90;
    spec.characters.push(BlenderCharacter {
        id: "chr_ham".to_string(),
        label: "Ham".to_string(),
        pos: [-2.0, 0.0, -0.5],
        yaw_deg: 110.0,
        pose: "kneeling".to_string(),
        height_m: 1.75,
        end_pos: Some([-1.5, 0.0, -0.5]),
        end_yaw_deg: Some(110.0),
        end_pose: Some("standing".to_string()),
        ..BlenderCharacter::default()
    });
    spec.elements.push(BlenderSetElement {
        id: "door_01".to_string(),
        name: "Archway".to_string(),
        kind: "doorway".to_string(),
        position: [2.2, 0.0, -1.2],
        size: [1.5, 2.1, 0.25],
        yaw_deg: -15.0,
        is_hidden_volume: false,
    });
    spec.elements.push(BlenderSetElement {
        id: "hv_01".to_string(),
        name: "Hidden Zone".to_string(),
        kind: "box".to_string(),
        position: [0.0, 0.0, -3.5],
        size: [1.0, 1.0, 1.0],
        yaw_deg: 0.0,
        is_hidden_volume: true,
    });

    let artifacts = build_and_render_blender_passes(
        blender_path,
        &spec,
        &blend_out,
        &viewport_out,
        &depth_out,
        &pose_out,
    )
    .expect("build_and_render_blender_passes should succeed");

    assert_eq!(artifacts.blend_path, blend_out);
    assert!(!artifacts.blender_version.is_empty());

    let blend_bytes = fs::read(&blend_out).expect("read .blend");
    assert!(
        blend_bytes.starts_with(b"BLENDER"),
        "expected uncompressed BLENDER header, got {:?}",
        &blend_bytes[..blend_bytes.len().min(12)]
    );

    const PNG_MAGIC: &[u8; 8] = b"\x89PNG\r\n\x1a\n";
    let vp_bytes = fs::read(&viewport_out).expect("read viewport.png");
    let dp_bytes = fs::read(&depth_out).expect("read depth.png");
    let po_bytes = fs::read(&pose_out).expect("read pose.png");
    for (name, bytes) in [
        ("viewport.png", &vp_bytes),
        ("depth.png", &dp_bytes),
        ("pose.png", &po_bytes),
    ] {
        assert!(
            bytes.starts_with(PNG_MAGIC),
            "{name} missing PNG magic header"
        );
        assert!(bytes.len() > 200, "{name} unexpectedly tiny ({} bytes)", bytes.len());
    }
    assert_ne!(vp_bytes, dp_bytes, "viewport.png and depth.png must differ");
    assert_ne!(vp_bytes, po_bytes, "viewport.png and pose.png must differ");
    assert_ne!(dp_bytes, po_bytes, "depth.png and pose.png must differ");
    assert!(artifacts.end_viewport_png.as_deref().is_some_and(Path::is_file));
    assert!(artifacts.end_depth_png.as_deref().is_some_and(Path::is_file));
    assert!(artifacts.end_pose_png.as_deref().is_some_and(Path::is_file));

    // Re-render from existing .blend without overwriting it
    let orig_blend_len = blend_bytes.len();
    let vp2 = dir.path().join("rerender/viewport.png");
    let dp2 = dir.path().join("rerender/depth.png");
    let po2 = dir.path().join("rerender/pose.png");

    let rerendered = render_passes_from_existing_blend(
        blender_path,
        &blend_out,
        &vp2,
        &dp2,
        &po2,
        128,
        72,
    )
    .expect("render_passes_from_existing_blend should succeed");

    assert_eq!(rerendered.blend_path, blend_out);
    assert_eq!(
        fs::metadata(&blend_out).expect("stat .blend").len() as usize,
        orig_blend_len,
        "rerender must not mutate existing .blend"
    );
    for (name, path) in [("vp2", &vp2), ("dp2", &dp2), ("po2", &po2)] {
        let bytes = fs::read(path).expect(name);
        assert!(bytes.starts_with(PNG_MAGIC), "{name} missing PNG magic header");
        assert!(bytes.len() > 150, "{name} unexpectedly tiny");
    }
}

fn decode_png_luma(path: &Path) -> (u32, u32, Vec<u8>) {
    let file = fs::File::open(path).expect("open png");
    let decoder = png::Decoder::new(std::io::BufReader::new(file));
    let mut reader = decoder.read_info().expect("read png info");
    let mut buf = vec![0u8; reader.output_buffer_size().expect("png buf size")];
    let info = reader.next_frame(&mut buf).expect("decode png frame");
    let data = &buf[..info.buffer_size()];
    let stride = match info.color_type {
        png::ColorType::Grayscale => 1,
        png::ColorType::GrayscaleAlpha => 2,
        png::ColorType::Rgb => 3,
        png::ColorType::Rgba => 4,
        other => panic!("unexpected png color type: {other:?}"),
    };
    let mut luma = Vec::with_capacity((info.width * info.height) as usize);
    for px in data.chunks_exact(stride) {
        let y = if stride >= 3 {
            ((px[0] as u32 * 299 + px[1] as u32 * 587 + px[2] as u32 * 114) / 1000) as u8
        } else {
            px[0]
        };
        luma.push(y);
    }
    (info.width, info.height, luma)
}

fn luma_stats(w: u32, h: u32, luma: &[u8]) -> (f32, u8, u8, f32, f32) {
    let n = luma.len().max(1) as f32;
    let mean = luma.iter().map(|&v| v as f32).sum::<f32>() / n;
    let min_v = *luma.iter().min().unwrap_or(&0);
    let max_v = *luma.iter().max().unwrap_or(&0);
    let pct_white = luma.iter().filter(|&&v| v >= 245).count() as f32 / n;
    let mut roi_sum = 0.0f32;
    let mut roi_n = 0usize;
    for y in (h / 4)..(3 * h / 4) {
        for x in (w / 3)..(2 * w / 3) {
            roi_sum += luma[(y * w + x) as usize] as f32;
            roi_n += 1;
        }
    }
    let roi_mean = roi_sum / roi_n.max(1) as f32;
    (mean, min_v, max_v, pct_white, roi_mean)
}

fn luma_mad(a: &[u8], b: &[u8]) -> f32 {
    assert_eq!(a.len(), b.len());
    a.iter()
        .zip(b.iter())
        .map(|(&x, &y)| (x as i32 - y as i32).abs() as f32)
        .sum::<f32>()
        / a.len().max(1) as f32
}

fn hollow_doorway_walk_back_spec(shot_id: &str, cam_pos: [f32; 3], look_at: [f32; 3], focal_mm: f32) -> BlenderSceneSpec {
    BlenderSceneSpec {
        shot_id: shot_id.to_string(),
        ground_y: 0.0,
        elements: vec![
            BlenderSetElement {
                id: "shelter_main".to_string(),
                name: "Timber Shelter".to_string(),
                kind: "shelter".to_string(),
                position: [0.0, 0.0, -2.5],
                size: [5.0, 3.0, 5.0],
                yaw_deg: 0.0,
                is_hidden_volume: false,
            },
            BlenderSetElement {
                id: "door_south".to_string(),
                name: "South Doorway".to_string(),
                kind: "doorway".to_string(),
                position: [0.0, 0.0, 0.0],
                size: [1.6, 1.8, 0.25],
                yaw_deg: 0.0,
                is_hidden_volume: false,
            },
            BlenderSetElement {
                id: "far_vineyard_stake".to_string(),
                name: "Distant Vineyard Stake".to_string(),
                kind: "pillar".to_string(),
                position: [14.0, 0.0, 6.0],
                size: [0.1, 1.2, 0.1],
                yaw_deg: 0.0,
                is_hidden_volume: false,
            },
        ],
        characters: vec![
            BlenderCharacter {
                id: "chr_shem".to_string(),
                label: "Shem".to_string(),
                pos: [-0.35, 0.0, 2.5],
                yaw_deg: 0.0,
                pose: "walking_backward_cloak".to_string(),
                height_m: 1.78,
                end_pos: Some([-0.35, 0.0, 0.0]),
                end_yaw_deg: Some(0.0),
                end_pose: Some("walking_backward_cloak".to_string()),
                ..BlenderCharacter::default()
            },
            BlenderCharacter {
                id: "chr_japheth".to_string(),
                label: "Japheth".to_string(),
                pos: [0.35, 0.0, 2.5],
                yaw_deg: 0.0,
                pose: "walking_backward_cloak".to_string(),
                height_m: 1.78,
                end_pos: Some([0.35, 0.0, 0.0]),
                end_yaw_deg: Some(0.0),
                end_pose: Some("walking_backward_cloak".to_string()),
                ..BlenderCharacter::default()
            },
        ],
        props: Vec::new(),
        camera_pos: cam_pos,
        camera_look_at: look_at,
        end_camera_pos: None,
        end_camera_look_at: None,
        focal_mm,
        sun_azimuth_deg: 265.0,
        sun_elevation_deg: 8.0,
        rainbow_enabled: false,
        rainbow_mode: None,
        width: 240,
        height: 136,
    }
}

fn verify_v5_doorway_end_pose_and_depth_contrast(blender_path: &Path) {
    let dir = TempDirGuard::new("vcue_blender_v5_doorway");

    // 1. A4-03a: outside looking in toward doorway while characters walk z=2.5 -> 0.0
    let spec_a = hollow_doorway_walk_back_spec("a4_03a", [0.0, 1.55, 6.5], [0.0, 1.5, 0.0], 85.0);
    let art_a = build_and_render_blender_passes(
        blender_path,
        &spec_a,
        &dir.path().join("a4_03a.blend"),
        &dir.path().join("a4_03a_vp.png"),
        &dir.path().join("a4_03a_dp.png"),
        &dir.path().join("a4_03a_po.png"),
    )
    .expect("render A4-03a");
    let end_vp_a = art_a.end_viewport_png.expect("A4-03a end viewport");
    let (wa, ha, vp_a0) = decode_png_luma(&art_a.viewport_png);
    let (_, _, vp_a1) = decode_png_luma(&end_vp_a);
    let mad_a = luma_mad(&vp_a0, &vp_a1);
    assert!(mad_a > 1.5, "A4-03a start vs end viewport must visibly differ (MAD={mad_a:.2})");
    let (dwa, dha, dp_a) = decode_png_luma(&art_a.depth_png);
    let (_, dmin_a, dmax_a, dpct_a, _) = luma_stats(dwa, dha, &dp_a);
    assert!(dpct_a < 0.70, "A4-03a depth map too white ({:.1}%)", dpct_a * 100.0);
    assert!(dmax_a - dmin_a >= 80, "A4-03a depth contrast too low ({dmin_a}..{dmax_a})");
    assert_eq!((wa, ha), (240, 136));

    // 2. A4-03b: INSIDE hollow shelter looking OUT through south doorway!
    let spec_b = hollow_doorway_walk_back_spec("a4_03b", [0.0, 1.4, -2.8], [0.0, 1.3, 2.5], 50.0);
    let art_b = build_and_render_blender_passes(
        blender_path,
        &spec_b,
        &dir.path().join("a4_03b.blend"),
        &dir.path().join("a4_03b_vp.png"),
        &dir.path().join("a4_03b_dp.png"),
        &dir.path().join("a4_03b_po.png"),
    )
    .expect("render A4-03b inside hollow shelter");
    let end_vp_b = art_b.end_viewport_png.expect("A4-03b end viewport");
    let (wb, hb, vp_b0) = decode_png_luma(&art_b.viewport_png);
    let (_, _, vp_b1) = decode_png_luma(&end_vp_b);
    let (mean_b, _, max_b, _, roi_b) = luma_stats(wb, hb, &vp_b0);
    assert!(mean_b >= 15.0, "A4-03b viewport is pitch black! mean_luma={mean_b:.2}");
    assert!(roi_b >= 35.0 && max_b >= 100, "A4-03b doorway opening not bright enough (roi={roi_b:.2}, max={max_b})");
    let mad_b = luma_mad(&vp_b0, &vp_b1);
    assert!(mad_b > 2.0, "A4-03b start vs end viewport must visibly differ (MAD={mad_b:.2})");
    let (dwb, dhb, dp_b) = decode_png_luma(&art_b.depth_png);
    let (_, dmin_b, dmax_b, dpct_b, _) = luma_stats(dwb, dhb, &dp_b);
    assert!(dpct_b < 0.85, "A4-03b depth map too white ({:.1}%)", dpct_b * 100.0);
    assert!(dmax_b - dmin_b >= 80, "A4-03b depth contrast too low ({dmin_b}..{dmax_b})");
}

#[test]
fn headless_blender_build_and_rerender_e2e() {
    let _guard = ENV_LOCK.lock().unwrap();
    // Gate spawning the external ~240 MiB Blender process behind VCUE_TEST_BLENDER or VCUE_BLENDER
    // so `cargo xtask test --all` stays within the 100 MiB per-component RSS budget.
    let bin = std::env::var("VCUE_TEST_BLENDER")
        .ok()
        .filter(|s| !s.trim().is_empty())
        .or_else(|| std::env::var("VCUE_BLENDER").ok().filter(|s| !s.trim().is_empty()));
    if let Some(test_bin) = bin {
        let p = PathBuf::from(test_bin.trim());
        assert!(
            p.is_file(),
            "Blender test binary does not point to a valid file: {}",
            p.display()
        );
        verify_headless_blender_roundtrip(&p);
        verify_v5_doorway_end_pose_and_depth_contrast(&p);
    }
}
