//! E2E tests for VCUE v0.0.62 Pillars 1 & 3:
//! - Pluggable still-image providers (`p-image-oss`, `qwen-edit`, `ideogram-4.6`)
//! - `vcue_models.json` provider selection without `--provider`
//! - Canonical `SpatialSet` master auto-inheritance (`add-set-ref -> live-gpu-still`)
//! - `--no-set-ref`, `--set-ref <id>`, and `--ref <extra>` merging/dedup
//! - Local mock HTTP server execution for both `p-image-oss` and `ideogram-4.6`

use serde_json::{json, Value};
use std::fs;
use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::Duration;
use vcue_core::commands::run_cli_outcome;
use vcue_core::{
    add_shot_to_project, create_blank_v4_project, load_v4_workspace, save_v4_workspace_pair,
    upsert_spatial_set,
};
use vcue_job::{
    ModelCatalog, ModelStage, P_IMAGE_UNET_FP8, P_IMAGE_UNET_INT8,
};
use vcue_model::{
    save_json_atomic, QualityTier, ShotBlocking, SpatialSet,
    ENV_VCUE_GPU_POLICY_PATH, ENV_VCUE_RESERVED_GPUS,
};
use vcue_splice::{synthesize_keyframe_png, SynthTierStyle};

static SEQ: AtomicUsize = AtomicUsize::new(1);

struct EnvGuard {
    _lock: std::sync::MutexGuard<'static, ()>,
    prev_res: Option<String>,
    prev_pol: Option<String>,
    prev_tmp: Option<String>,
}

impl EnvGuard {
    fn set(policy_path: Option<&Path>) -> Self {
        let lock = crate::env_lock().lock().unwrap_or_else(|e| e.into_inner());
        let prev_res = std::env::var(ENV_VCUE_RESERVED_GPUS).ok();
        let prev_pol = std::env::var(ENV_VCUE_GPU_POLICY_PATH).ok();
        let prev_tmp = std::env::var("TMPDIR").ok();
        let td = crate::base_temp_dir().join(format!("vcue_r75_env_{}", std::process::id()));
        let _ = fs::create_dir_all(&td);
        std::env::set_var("TMPDIR", &td);
        std::env::remove_var(ENV_VCUE_RESERVED_GPUS);
        match policy_path {
            Some(p) => std::env::set_var(ENV_VCUE_GPU_POLICY_PATH, p),
            None => std::env::remove_var(ENV_VCUE_GPU_POLICY_PATH),
        }
        Self {
            _lock: lock,
            prev_res,
            prev_pol,
            prev_tmp,
        }
    }
}

impl Drop for EnvGuard {
    fn drop(&mut self) {
        match &self.prev_res {
            Some(v) => std::env::set_var(ENV_VCUE_RESERVED_GPUS, v),
            None => std::env::remove_var(ENV_VCUE_RESERVED_GPUS),
        }
        match &self.prev_pol {
            Some(v) => std::env::set_var(ENV_VCUE_GPU_POLICY_PATH, v),
            None => std::env::remove_var(ENV_VCUE_GPU_POLICY_PATH),
        }
        match &self.prev_tmp {
            Some(v) => std::env::set_var("TMPDIR", v),
            None => std::env::remove_var("TMPDIR"),
        }
    }
}

fn temp_ws(tag: &str) -> PathBuf {
    let n = SEQ.fetch_add(1, Ordering::SeqCst);
    let d = crate::base_temp_dir().join(format!(
        "vcue_r75_{tag}_{}_{n}",
        std::process::id()
    ));
    let _ = fs::remove_dir_all(&d);
    fs::create_dir_all(&d).unwrap();
    d
}

fn sv(items: &[&str]) -> Vec<String> {
    items.iter().map(|s| s.to_string()).collect()
}

fn write_policy(dir: &Path, endpoint: &str) -> PathBuf {
    let p = dir.join("gpu_policy.json");
    let body = json!({
        "reserved_gpus": ["reserved-llm:gpu7"],
        "approved_endpoint": endpoint
    });
    fs::write(&p, serde_json::to_string_pretty(&body).unwrap()).unwrap();
    p
}

fn write_models(ws: &Path, allow_live: bool, shot_model_id: Option<&str>, workflow: Option<&str>) {
    let mut cat = ModelCatalog::default_pre_gpu();
    cat.allow_live_gpu = allow_live;
    if let Some(m) = shot_model_id {
        let p = cat
            .profile_mut(ModelStage::ShotKeyframe, QualityTier::Standard)
            .unwrap();
        p.model_id = m.to_string();
    }
    if let Some(w) = workflow {
        let p = cat
            .profile_mut(ModelStage::ShotKeyframe, QualityTier::Standard)
            .unwrap();
        p.workflow_template = w.to_string();
    }
    save_json_atomic(ws.join("vcue_models.json"), &cat).unwrap();
}

fn seed_workspace_with_set_and_shot(tag: &str) -> (PathBuf, String, PathBuf, PathBuf, PathBuf) {
    let ws = temp_ws(tag);
    let (mut project, mut history) =
        create_blank_v4_project(&ws, "R75 Still Providers Test").expect("create project");
    upsert_spatial_set(
        &mut project,
        &mut history,
        SpatialSet {
            id: "set_courtyard".to_string(),
            name: "Courtyard".to_string(),
            description: "Stone courtyard master set".to_string(),
            ground_y: 0.0,
            elements: Vec::new(),
            reference_images: Vec::new(),
        },
    )
    .expect("upsert set");
    let shot_idx = add_shot_to_project(
        &mut project,
        &mut history,
        "S01",
        72,
        QualityTier::Standard,
        "Establishing courtyard shot",
    );
    let shot_id = project.chapter.shot_ids[shot_idx].clone();
    let shot = project.shot_mut(&shot_id).unwrap();
    shot.blocking = Some(ShotBlocking::default_stage(Some("set_courtyard".to_string())));
    save_v4_workspace_pair(&ws, &project, &history).expect("save workspace");

    let srcs = temp_ws(&format!("{tag}_srcs"));
    let ref_east = srcs.join("courtyard_east.png");
    let ref_west = srcs.join("courtyard_west.png");
    let extra = srcs.join("extra_prop.png");
    synthesize_keyframe_png(&ref_east, 128, 96, 11, SynthTierStyle::Standard).unwrap();
    synthesize_keyframe_png(&ref_west, 128, 96, 22, SynthTierStyle::Highlight).unwrap();
    synthesize_keyframe_png(&extra, 128, 96, 33, SynthTierStyle::Draft).unwrap();

    // Register two canonical views via `vcue add-set-ref`
    for (id, label, path) in [
        ("east_day", "East Day", &ref_east),
        ("west_dusk", "West Dusk", &ref_west),
    ] {
        let out = run_cli_outcome(&sv(&[
            "add-set-ref",
            &ws.to_string_lossy(),
            "--set",
            "set_courtyard",
            "--id",
            id,
            "--label",
            label,
            "--image",
            &path.to_string_lossy(),
        ]));
        assert!(out.ok, "add-set-ref failed: {}", out.human_text);
    }

    (ws, shot_id, ref_east, ref_west, extra)
}

#[derive(Default)]
struct MockState {
    uploads: Vec<String>,
    prompts: Vec<Value>,
    ideogram_reqs: Vec<Value>,
    png: Vec<u8>,
}

struct MockStillServer {
    port: u16,
    st: Arc<Mutex<MockState>>,
    stop: Arc<AtomicBool>,
}

impl MockStillServer {
    fn start(png: Vec<u8>) -> Self {
        let l = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = l.local_addr().unwrap().port();
        assert_ne!(port, 18191);
        l.set_nonblocking(true).unwrap();
        let st = Arc::new(Mutex::new(MockState {
            png,
            ..Default::default()
        }));
        let stop = Arc::new(AtomicBool::new(false));
        let (st2, stop2) = (Arc::clone(&st), Arc::clone(&stop));
        thread::spawn(move || {
            while !stop2.load(Ordering::SeqCst) {
                match l.accept() {
                    Ok((mut conn, _)) => {
                        let st = Arc::clone(&st2);
                        thread::spawn(move || handle_mock_conn(&mut conn, &st));
                    }
                    Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                        thread::sleep(Duration::from_millis(5));
                    }
                    Err(_) => break,
                }
            }
        });
        Self { port, st, stop }
    }

    fn url(&self) -> String {
        format!("http://127.0.0.1:{}", self.port)
    }
}

impl Drop for MockStillServer {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::SeqCst);
    }
}

fn handle_mock_conn(conn: &mut TcpStream, st: &Arc<Mutex<MockState>>) {
    let _ = conn.set_read_timeout(Some(Duration::from_secs(3)));
    let mut buf = Vec::new();
    let mut tmp = [0u8; 4096];
    let he = loop {
        match conn.read(&mut tmp) {
            Ok(0) => return,
            Ok(n) => {
                buf.extend_from_slice(&tmp[..n]);
                if let Some(i) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
                    break i + 4;
                }
            }
            Err(_) => return,
        }
    };
    let h = String::from_utf8_lossy(&buf[..he]).into_owned();
    let cl: usize = h
        .lines()
        .find_map(|l| {
            let (k, v) = l.split_once(':')?;
            k.eq_ignore_ascii_case("content-length")
                .then(|| v.trim().parse().ok())
                .flatten()
        })
        .unwrap_or(0);
    while buf.len() < he + cl {
        match conn.read(&mut tmp) {
            Ok(0) => break,
            Ok(n) => buf.extend_from_slice(&tmp[..n]),
            Err(_) => break,
        }
    }
    let body = &buf[he..(he + cl).min(buf.len())];
    let line = h.lines().next().unwrap_or("");
    let mut parts = line.split_whitespace();
    let method = parts.next().unwrap_or("");
    let path = parts.next().unwrap_or("");

    let write_json = |conn: &mut TcpStream, code: u16, v: &Value| {
        let s = serde_json::to_string(v).unwrap();
        let resp = format!(
            "HTTP/1.1 {code} OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{s}",
            s.len()
        );
        let _ = conn.write_all(resp.as_bytes());
    };

    if method == "POST" && path == "/upload/image" {
        let text = String::from_utf8_lossy(body);
        let name = text
            .split("filename=\"")
            .nth(1)
            .and_then(|r| r.split('"').next())
            .unwrap_or("up.png")
            .to_string();
        st.lock().unwrap().uploads.push(name.clone());
        write_json(conn, 200, &json!({ "name": name, "subfolder": "", "type": "input" }));
    } else if method == "POST" && path == "/prompt" {
        let val: Value = serde_json::from_slice(body).unwrap_or(json!({}));
        let pid = val["prompt_id"].as_str().unwrap_or("pid").to_string();
        st.lock().unwrap().prompts.push(val);
        write_json(conn, 200, &json!({ "prompt_id": pid }));
    } else if method == "GET" && path == "/queue" {
        write_json(conn, 200, &json!({ "queue_running": [], "queue_pending": [] }));
    } else if method == "GET" && path.starts_with("/history/") {
        let pid = path.trim_start_matches("/history/");
        write_json(
            conn,
            200,
            &json!({
                pid: {
                    "status": { "completed": true, "status_str": "success" },
                    "outputs": {
                        "76": { "images": [{ "filename": "out.png", "subfolder": "", "type": "output" }] }
                    }
                }
            }),
        );
    } else if method == "GET" && path.starts_with("/view?") {
        let png = st.lock().unwrap().png.clone();
        let hdr = format!(
            "HTTP/1.1 200 OK\r\nContent-Type: image/png\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
            png.len()
        );
        let _ = conn.write_all(hdr.as_bytes());
        let _ = conn.write_all(&png);
    } else if method == "POST" && path == "/edit" {
        let val: Value = serde_json::from_slice(body).unwrap_or(json!({}));
        st.lock().unwrap().ideogram_reqs.push(val);
        let png = st.lock().unwrap().png.clone();
        let hdr = format!(
            "HTTP/1.1 200 OK\r\nContent-Type: image/png\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
            png.len()
        );
        let _ = conn.write_all(hdr.as_bytes());
        let _ = conn.write_all(&png);
    } else {
        write_json(conn, 404, &json!({ "error": "not found" }));
    }
}

#[test]
fn spatial_set_auto_inherit_overrides_and_models_json_provider() {
    let (ws, shot_id, _ref_east, _ref_west, extra) = seed_workspace_with_set_and_shot("inherit");
    let ep = "http://127.0.0.1:19991";
    let pol = write_policy(&ws, ep);
    let _g = EnvGuard::set(Some(&pol));
    write_models(&ws, true, None, None);

    // 1. Default auto-inheritance with --provider p-image-oss --dry-run --json
    let out = run_cli_outcome(&sv(&[
        "live-gpu-still",
        "--root",
        &ws.to_string_lossy(),
        "--shot",
        &shot_id,
        "--provider",
        "p-image-oss",
        "--prompt",
        "Keep stone courtyard from <Picture 1> and dusk tone from <Picture 2>.",
        "--endpoint",
        ep,
        "--dry-run",
        "--json",
    ]));
    assert!(out.ok, "dry-run failed: {}", out.human_text);
    let rep = &out.data["report"];
    assert_eq!(rep["provider"], "p-image-oss");
    assert_eq!(rep["quant_profile"], "int8");
    assert_eq!(rep["upsample"], true);
    assert_eq!(rep["width"], 3840);
    assert_eq!(rep["height"], 2176);
    assert_eq!(rep["set_ref_provenance"]["set_id"], "set_courtyard");
    assert_eq!(
        rep["set_ref_provenance"]["inherited_ref_ids"],
        json!(["east_day", "west_dusk"])
    );
    let wf = &out.data["workflow"];
    assert_eq!(wf["60"]["class_type"], "PH3ImageConditioning");
    assert_eq!(wf["1"]["inputs"]["unet_name"], P_IMAGE_UNET_INT8);
    assert_eq!(wf["54"]["inputs"]["switch"], true);
    assert!(wf["52"]["inputs"]["f_string"]
        .as_str()
        .unwrap()
        .contains("<Picture 2>"));

    // 2. --no-set-ref suppresses inheritance, --ref merges cleanly
    let out_no = run_cli_outcome(&sv(&[
        "live-gpu-still",
        "--root",
        &ws.to_string_lossy(),
        "--shot",
        &shot_id,
        "--provider",
        "p-image-oss",
        "--upsample",
        "false",
        "--mp",
        "4",
        "--no-set-ref",
        "--ref",
        &extra.to_string_lossy(),
        "--prompt",
        "Single ref courtyard.",
        "--endpoint",
        ep,
        "--dry-run",
        "--json",
    ]));
    assert!(out_no.ok, "no-set-ref failed: {}", out_no.human_text);
    let rep_no = &out_no.data["report"];
    assert_eq!(rep_no["upsample"], false);
    assert_eq!(rep_no["width"], 2720);
    assert_eq!(rep_no["height"], 1536);
    assert_eq!(rep_no["set_ref_provenance"]["suppressed"], true);
    assert_eq!(rep_no["set_ref_provenance"]["inherited_ref_ids"], json!([]));
    assert_eq!(out_no.data["workflow"]["54"]["inputs"]["switch"], false);
    assert!(out_no.data["workflow"]["12"].is_null());

    // 3. --set-ref picks a specific view + --ref merges cleanly
    let out_pick = run_cli_outcome(&sv(&[
        "live-gpu-still",
        "--root",
        &ws.to_string_lossy(),
        "--shot",
        &shot_id,
        "--provider",
        "p-image-oss",
        "--set-ref",
        "west_dusk",
        "--ref",
        &extra.to_string_lossy(),
        "--prompt",
        "Pick west dusk view.",
        "--endpoint",
        ep,
        "--dry-run",
        "--json",
    ]));
    assert!(out_pick.ok, "set-ref pick failed: {}", out_pick.human_text);
    assert_eq!(
        out_pick.data["report"]["set_ref_provenance"]["inherited_ref_ids"],
        json!(["west_dusk"])
    );
    assert_eq!(out_pick.data["report"]["set_ref_provenance"]["extra_ref_paths"].as_array().unwrap().len(), 1);
    assert!(out_pick.data["workflow"]["12"].is_object());
    assert!(out_pick.data["workflow"]["13"].is_null());

    // 4. vcue_models.json selects p-image-oss fp8 without --provider flag
    write_models(&ws, true, Some("p-image-oss-fp8"), Some("workflows/p-image-oss_edit.json"));
    let out_cat = run_cli_outcome(&sv(&[
        "live-gpu-still",
        "--root",
        &ws.to_string_lossy(),
        "--shot",
        &shot_id,
        "--prompt",
        "Model catalog driven provider.",
        "--endpoint",
        ep,
        "--dry-run",
        "--json",
    ]));
    assert!(out_cat.ok, "catalog provider failed: {}", out_cat.human_text);
    assert_eq!(out_cat.data["report"]["provider"], "p-image-oss");
    assert_eq!(out_cat.data["report"]["quant_profile"], "fp8");
    assert_eq!(out_cat.data["workflow"]["1"]["inputs"]["unet_name"], P_IMAGE_UNET_FP8);

    let _ = fs::remove_dir_all(&ws);
}

#[test]
fn mock_http_submit_p_image_oss_and_ideogram_46() {
    let (ws, shot_id, _ref_east, _ref_west, extra) = seed_workspace_with_set_and_shot("mock_http");

    let png_path = ws.join("sample_out.png");
    synthesize_keyframe_png(&png_path, 64, 64, 77, SynthTierStyle::Standard).unwrap();
    let png_bytes = fs::read(&png_path).unwrap();
    let _ = fs::remove_file(&png_path);

    let srv = MockStillServer::start(png_bytes);
    let ep = srv.url();
    let pol = write_policy(&ws, &ep);
    let _g = EnvGuard::set(Some(&pol));
    write_models(&ws, true, None, None);

    // 1. Submit p-image-oss to mock ComfyUI HTTP server
    let out_p = run_cli_outcome(&sv(&[
        "live-gpu-still",
        "--root",
        &ws.to_string_lossy(),
        "--shot",
        &shot_id,
        "--provider",
        "p-image-oss",
        "--profile",
        "int8",
        "--prompt",
        "Warm sunrise across courtyard.",
        "--endpoint",
        &ep,
        "--seed",
        "123",
        "--confirm-single-click",
        "--json",
    ]));
    assert!(out_p.ok, "p-image-oss submit failed: {}", out_p.human_text);
    assert_eq!(out_p.data["report"]["provider"], "p-image-oss");
    assert_eq!(
        out_p.data["report"]["set_ref_provenance"]["inherited_ref_ids"],
        json!(["east_day", "west_dusk"])
    );
    {
        let st = srv.st.lock().unwrap();
        assert_eq!(st.uploads.len(), 2);
        assert_eq!(st.prompts.len(), 1);
        assert_eq!(st.prompts[0]["prompt"]["60"]["class_type"], "PH3ImageConditioning");
    }

    // 2. Submit ideogram-4.6 to mock local HTTP /edit server
    let out_i = run_cli_outcome(&sv(&[
        "live-gpu-still",
        "--root",
        &ws.to_string_lossy(),
        "--shot",
        &shot_id,
        "--provider",
        "ideogram-4.6",
        "--set-ref",
        "east_day",
        "--ref",
        &extra.to_string_lossy(),
        "--bbox",
        "10,20,30,40",
        "--prompt",
        "Clean stone doorway texture.",
        "--endpoint",
        &ep,
        "--seed",
        "456",
        "--confirm-single-click",
        "--json",
    ]));
    assert!(out_i.ok, "ideogram-4.6 submit failed: {}", out_i.human_text);
    assert_eq!(out_i.data["report"]["provider"], "ideogram-4.6");
    {
        let st = srv.st.lock().unwrap();
        assert_eq!(st.ideogram_reqs.len(), 1);
        let req_j = &st.ideogram_reqs[0];
        assert_eq!(req_j["prompt"], "Clean stone doorway texture.");
        assert_eq!(req_j["seed"], 456);
        assert_eq!(req_j["region_bbox"], json!({ "x": 10, "y": 20, "width": 30, "height": 40 }));
        assert_eq!(req_j["reference_images"].as_array().unwrap().len(), 1);
    }

    let (proj_after, _) = load_v4_workspace(&ws).unwrap();
    let s = proj_after.shot(&shot_id).unwrap();
    assert_eq!(s.first_frames.len(), 2);
    assert_eq!(
        s.first_frames[0].recipe.as_ref().unwrap().engine,
        "comfyui:p_image_oss"
    );
    assert_eq!(
        s.first_frames[1].recipe.as_ref().unwrap().engine,
        "ideogram:4.6"
    );

    let _ = fs::remove_dir_all(&ws);
}
