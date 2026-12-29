//! End-to-end fake ComfyUI server and correction job-list tests for Order 2
//! (`still_image_graph_builder` + `still_image_correction` + `live-gpu-still`).

use serde_json::{json, Value};
use std::fs;
use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::thread;
use std::time::Duration;
use vcue_core::v4_sample::*;
use vcue_core::*;
use vcue_job::*;
use vcue_model::*;

fn env_lock() -> &'static Mutex<()> {
    static LOCK: OnceLock<Mutex<()>> = OnceLock::new();
    LOCK.get_or_init(|| Mutex::new(()))
}

struct EnvGuard {
    _lock: std::sync::MutexGuard<'static, ()>,
    prev_res: Option<String>,
    prev_pol: Option<String>,
    prev_tmp: Option<String>,
}

impl EnvGuard {
    fn set(reserved: Option<&str>, policy_path: Option<&Path>) -> Self {
        let lock = env_lock().lock().unwrap_or_else(|e| e.into_inner());
        let prev_res = std::env::var(ENV_VCUE_RESERVED_GPUS).ok();
        let prev_pol = std::env::var(ENV_VCUE_GPU_POLICY_PATH).ok();
        let prev_tmp = std::env::var("TMPDIR").ok();
        let td = std::env::temp_dir().join(format!("vcue_t_still_{}", std::process::id()));
        let _ = fs::create_dir_all(&td);
        std::env::set_var("TMPDIR", &td);
        match reserved {
            Some(v) => std::env::set_var(ENV_VCUE_RESERVED_GPUS, v),
            None => std::env::remove_var(ENV_VCUE_RESERVED_GPUS),
        }
        match policy_path {
            Some(p) => std::env::set_var(ENV_VCUE_GPU_POLICY_PATH, p),
            None => std::env::remove_var(ENV_VCUE_GPU_POLICY_PATH),
        }
        Self { _lock: lock, prev_res, prev_pol, prev_tmp }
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
    static BASE: OnceLock<PathBuf> = OnceLock::new();
    static N: AtomicUsize = AtomicUsize::new(1);
    let base = {
        let _g = env_lock().lock().unwrap_or_else(|e| e.into_inner());
        BASE.get_or_init(std::env::temp_dir).clone()
    };
    let d = base.join(format!(
        "vcue_still_e2e_{tag}_{}_{}",
        std::process::id(),
        N.fetch_add(1, Ordering::SeqCst)
    ));
    let _ = fs::remove_dir_all(&d);
    fs::create_dir_all(&d).unwrap();
    d
}

fn minimal_png(rgb: [u8; 3]) -> Vec<u8> {
    let mut raw_scanline = vec![0u8, rgb[0], rgb[1], rgb[2]];
    let mut zlib = vec![0x78, 0x01, 0x01];
    let len = raw_scanline.len() as u16;
    zlib.extend_from_slice(&len.to_le_bytes());
    zlib.extend_from_slice(&(!len).to_le_bytes());
    zlib.append(&mut raw_scanline);
    let (mut s1, mut s2) = (1u32, 0u32);
    for b in [0u8, rgb[0], rgb[1], rgb[2]] {
        s1 = (s1 + b as u32) % 65521;
        s2 = (s2 + s1) % 65521;
    }
    zlib.extend_from_slice(&((s2 << 16) | s1).to_be_bytes());
    fn chunk(tag: &[u8; 4], data: &[u8]) -> Vec<u8> {
        let mut out = Vec::new();
        out.extend_from_slice(&(data.len() as u32).to_be_bytes());
        out.extend_from_slice(tag);
        out.extend_from_slice(data);
        let mut crc: u32 = 0xffff_ffff;
        for &b in tag.iter().chain(data.iter()) {
            crc ^= b as u32;
            for _ in 0..8 {
                crc = if (crc & 1) != 0 {
                    (crc >> 1) ^ 0xedb8_8320
                } else {
                    crc >> 1
                };
            }
        }
        out.extend_from_slice(&(!crc).to_be_bytes());
        out
    }
    let mut png = b"\x89PNG\r\n\x1a\n".to_vec();
    let mut ihdr = Vec::new();
    ihdr.extend_from_slice(&1u32.to_be_bytes());
    ihdr.extend_from_slice(&1u32.to_be_bytes());
    ihdr.extend_from_slice(&[8, 2, 0, 0, 0]);
    png.extend_from_slice(&chunk(b"IHDR", &ihdr));
    png.extend_from_slice(&chunk(b"IDAT", &zlib));
    png.extend_from_slice(&chunk(b"IEND", &[]));
    png
}

#[derive(Default)]
struct StillServerState {
    uploads: Vec<String>,
    prompts: Vec<Value>,
    png: Vec<u8>,
}

struct FakeStillComfyServer {
    port: u16,
    st: Arc<Mutex<StillServerState>>,
    stop: Arc<AtomicBool>,
}

impl FakeStillComfyServer {
    fn start() -> Self {
        let l = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = l.local_addr().unwrap().port();
        assert_ne!(port, 18191);
        l.set_nonblocking(true).unwrap();

        let st = Arc::new(Mutex::new(StillServerState {
            png: minimal_png([200, 150, 100]),
            ..Default::default()
        }));
        let stop = Arc::new(AtomicBool::new(false));
        let (st2, stop2) = (Arc::clone(&st), Arc::clone(&stop));
        thread::spawn(move || {
            while !stop2.load(Ordering::SeqCst) {
                match l.accept() {
                    Ok((mut conn, _)) => {
                        let st = Arc::clone(&st2);
                        thread::spawn(move || handle_still_conn(&mut conn, &st));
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

impl Drop for FakeStillComfyServer {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::SeqCst);
    }
}

fn handle_still_conn(conn: &mut TcpStream, st: &Arc<Mutex<StillServerState>>) {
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
            k.trim()
                .eq_ignore_ascii_case("content-length")
                .then(|| v.trim().parse().ok())
                .flatten()
        })
        .unwrap_or(0);
    while buf.len() < he + cl {
        match conn.read(&mut tmp) {
            Ok(0) => break,
            Ok(n) => buf.extend_from_slice(&tmp[..n]),
            Err(_) => return,
        }
    }
    let body = &buf[he..(he + cl).min(buf.len())];
    let line = h.lines().next().unwrap_or("");
    let send = |s: &mut TcpStream, code: u16, ct: &str, b: &[u8]| {
        let _ = s.write_all(
            format!(
                "HTTP/1.1 {code} OK\r\nContent-Type: {ct}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                b.len()
            )
            .as_bytes(),
        );
        let _ = s.write_all(b);
    };

    if line.starts_with("POST /upload/image") {
        let body_str = String::from_utf8_lossy(body);
        let fname = body_str
            .split("filename=\"")
            .nth(1)
            .and_then(|s| s.split('"').next())
            .unwrap_or("still.png")
            .to_string();
        st.lock().unwrap().uploads.push(fname.clone());
        send(
            conn,
            200,
            "application/json",
            json!({ "name": fname, "subfolder": "", "type": "input" })
                .to_string()
                .as_bytes(),
        );
    } else if line.starts_with("POST /prompt") {
        let v: Value = serde_json::from_slice(body).unwrap_or(json!({}));
        let pid = v["prompt_id"].as_str().unwrap_or("still_pid").to_string();
        st.lock().unwrap().prompts.push(v);
        send(
            conn,
            200,
            "application/json",
            json!({ "prompt_id": pid }).to_string().as_bytes(),
        );
    } else if line.starts_with("GET /history/") {
        let id = line
            .split_whitespace()
            .nth(1)
            .unwrap_or("")
            .trim_start_matches("/history/");
        let resp = json!({
            id: {
                "status": { "status_str": "success", "completed": true, "messages": [["execution_start", {"prompt_id": id, "timestamp": 1_735_400_000_000u64}], ["execution_success", {"prompt_id": id, "timestamp": 1_735_400_004_500u64}]] },
                "outputs": {
                    "27": {
                        "images": [{ "filename": "mg_still_00001.png", "subfolder": "", "type": "output" }]
                    }
                }
            }
        })
        .to_string();
        send(conn, 200, "application/json", resp.as_bytes());
    } else if line.starts_with("GET /view") {
        let png = st.lock().unwrap().png.clone();
        send(conn, 200, "image/png", &png);
    } else {
        send(
            conn,
            200,
            "application/json",
            br#"{"queue_running":[],"queue_pending":[]}"#,
        );
    }
}

fn setup_still_ws(tag: &str) -> (PathBuf, PathBuf) {
    let ws = temp_ws(tag);
    create_gen09_sample_project(&ws).unwrap();
    let mut cat = ModelCatalog::default_pre_gpu();
    cat.allow_live_gpu = true;
    cat.save_atomic(ws.join(MODELS_V1_FILENAME)).unwrap();
    let cluster_json = json!({
        "schema": SCHEMA_CLUSTER,
        "default_node": "gpu1",
        "nodes": [{
            "id": "gpu1",
            "host": "127.0.0.1",
            "via": "ssh_tunnel",
            "allow": true,
            "gpus": [{ "index": 0, "name": "H100", "vram_gb": 80, "role": "general", "allow": true, "port": 28194 }]
        }],
        "never_gpus": ["reserved-llm:gpu7"]
    });
    fs::write(
        ws.join("vcue_cluster.json"),
        serde_json::to_string_pretty(&cluster_json).unwrap(),
    )
    .unwrap();
    let missing_policy = ws.join("missing.json");
    (ws, missing_policy)
}

#[test]
fn live_gpu_still_registers_unapproved_keyframe_candidate_for_1_2_3_refs() {
    let (ws, missing) = setup_still_ws("kf_cand");
    let _env = EnvGuard::set(Some("reserved-node:gpu7"), Some(&missing));
    let srv = FakeStillComfyServer::start();

    let p1 = ws.join("refs/r1.png");
    let p2 = ws.join("refs/r2.png");
    let p3 = ws.join("refs/r3.png");
    fs::create_dir_all(ws.join("refs")).unwrap();
    fs::write(&p1, minimal_png([10, 20, 30])).unwrap();
    fs::write(&p2, minimal_png([40, 50, 60])).unwrap();
    fs::write(&p3, minimal_png([70, 80, 90])).unwrap();

    let imgs = [
        p1.display().to_string(),
        p2.display().to_string(),
        p3.display().to_string(),
    ];
    let mut expected_uploads = 0usize;
    let mut expected_prompts = 0usize;

    for ref_n in [1usize, 2, 3] {
        let slice: Vec<String> = imgs[..ref_n].to_vec();
        let args = json!({
            "shot": SAMPLE_SHOT1_ID,
            "change": format!("Adjust collar colour for ref_n={ref_n}."),
            "image": slice,
            "seed": 600 + ref_n as u64,
            "node": "gpu1",
            "gpu": 0,
            "endpoint": srv.url(),
            "confirm_single_click": true
        });

        // Dry run outputs graph with 0 network calls
        let dry = dispatch(
            "live-gpu-still",
            &args,
            &DispatchOptions {
                json: true,
                dry_run: true,
                root: Some(ws.clone()),
            },
        );
        assert!(dry.ok, "dry-run failed: {}", dry.human_text);
        assert_eq!(dry.data["workflow"]["20"]["class_type"], "TextEncodeQwenImageEditPlus");
        assert_eq!(srv.st.lock().unwrap().prompts.len(), expected_prompts);

        // Live run uploads ref_n images, posts 1 graph, registers keyframe candidate WITHOUT approving
        let live = dispatch(
            "live-gpu-still",
            &args,
            &DispatchOptions {
                json: true,
                dry_run: false,
                root: Some(ws.clone()),
            },
        );
        assert!(live.ok, "live-gpu-still failed: {}", live.human_text);
        expected_uploads += ref_n;
        expected_prompts += 1;
        {
            let st = srv.st.lock().unwrap();
            assert_eq!(st.uploads.len(), expected_uploads);
            assert_eq!(st.prompts.len(), expected_prompts);
            let posted = &st.prompts.last().unwrap()["prompt"];
            assert_eq!(
                normalize_graph_for_comparison(posted),
                normalize_graph_for_comparison(&dry.data["workflow"])
            );
            assert!(posted["20"]["inputs"]
                .get(format!("image{ref_n}"))
                .is_some());
        }

        let cand_id = live.data["report"]["candidate_id"]
            .as_str()
            .expect("candidate_id recorded");
        assert_eq!(live.data["report"]["approved_first_frame_unchanged"], true);

        let (proj, _) = load_v4_workspace(&ws).unwrap();
        let shot = proj.shot(SAMPLE_SHOT1_ID).unwrap();
        assert_eq!(shot.selected_first_frame_id.as_deref(), Some(cand_id));
        assert!(
            shot.approved_first_frame_id.is_none(),
            "still generation MUST NEVER auto-approve keyframe candidate"
        );
        let cand = shot.first_frame(cand_id).expect("candidate in shot.first_frames");
        let recipe = cand.recipe.as_ref().expect("recipe on candidate");
        assert_eq!(recipe.seed, 600 + ref_n as u64);
        assert_eq!(recipe.inputs.len(), ref_n);
        assert!(recipe.prompt.starts_with(CORRECTION_KEEP_PREFIX));
        assert!(recipe.prompt.ends_with(CORRECTION_CAMERA_SUFFIX));
    }
}

#[test]
fn ed_shorthand_job_list_builder_supports_multi_seed_and_chained_outputs() {
    let ws = temp_ws("ed_jobs");
    fs::create_dir_all(ws.join("pose/s01")).unwrap();
    fs::create_dir_all(ws.join("places")).unwrap();
    fs::write(ws.join("pose/s01/101.png"), minimal_png([1, 2, 3])).unwrap();
    fs::write(ws.join("places/valley.png"), minimal_png([4, 5, 6])).unwrap();

    // Job 1 produces pose/s01/201_1.png and pose/s01/201_2.png;
    // Job 2 chains on pose/s01/201_1.png (not yet on disk, produced by Job 1!) + places/valley.png
    let out_file = ws.join("jobs/corr.json");
    let res = dispatch(
        "live-gpu-still",
        &json!({
            "write_jobs": out_file.display().to_string(),
            "spec": [
                "s01/201|s01/101|Smooth the collar weave.|2",
                "s01/202|s01/201_1,places/valley.png|Match valley light of picture 2."
            ]
        }),
        &DispatchOptions {
            json: true,
            dry_run: false,
            root: Some(ws.clone()),
        },
    );
    assert!(res.ok, "write_jobs failed: {}", res.human_text);
    assert_eq!(res.data["count"], 3);
    assert!(out_file.is_file());

    let jobs: Vec<StillCorrectionJobItem> =
        serde_json::from_str(&fs::read_to_string(&out_file).unwrap()).unwrap();
    assert_eq!(jobs.len(), 3);
    assert_eq!(jobs[0].out, "pose/s01/201_1.png");
    assert_eq!(jobs[0].make, "still");
    assert_eq!(jobs[0].args["seed"], 1);
    assert_eq!(jobs[1].out, "pose/s01/201_2.png");
    assert_eq!(jobs[1].args["seed"], 2);
    assert_eq!(jobs[2].out, "pose/s01/202.png");
    assert_eq!(jobs[2].args["images"].as_array().unwrap().len(), 2);

    // Missing source image (not on disk and not produced by earlier job) -> refused
    let bad = dispatch(
        "live-gpu-still",
        &json!({
            "write_jobs": ws.join("jobs/bad.json").display().to_string(),
            "spec": "s01/300|s01/nonexistent|Change sky."
        }),
        &DispatchOptions {
            json: true,
            dry_run: false,
            root: Some(ws),
        },
    );
    assert!(!bad.ok);
}
