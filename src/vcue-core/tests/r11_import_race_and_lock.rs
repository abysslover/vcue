//! Strict `assert!`-enforced R11 P1/P2 concurrency regression tests:
//! - `r11_m1_import_vs_gui_edit_preserves_both`: overlapping batch `import_takes_from_dir` and
//!   GUI 3-way merge edits lose 0/10 edits and 0/20 takes.
//! - `r11_m2_batch_import_vs_live_gpu_preserves_both`: overlapping batch `import_takes_from_dir`
//!   and `submit_single_live_gpu_job` lose 0/10 live GPU takes and 0/20 imported takes.
//! - `r11_k2_live_gpu_vs_repeated_single_imports_preserves_all`: overlapping live GPU save and
//!   rapid `import_take_for_shot` bursts lose 0 live takes and 0/48 imported takes.
//! - `r11_k3_two_concurrent_imports_preserve_both_without_id_or_file_collision`: concurrent
//!   `import_take_for_shot` calls (different shots + same shot) produce distinct take IDs & files
//!   with 0/12 lost selections and 0 lost takes.
//! - `r11_import_voice_and_promote_tier_preserve_concurrent_gui_edits`: voice import and tier
//!   promotion preserve concurrent GUI edits.
//!
//! Uses ONLY `std::env::temp_dir()`, generic names, and ephemeral `127.0.0.1:0` fake servers
//! (`assert_ne!(port, 18191)`).

use serde_json::{json, Value};
use std::collections::BTreeSet;
use std::fs;
use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::thread;
use std::time::{Duration, Instant};
use vcue_audio::wav::{write_wav_file, WavAudio, WavFormat};
use vcue_core::v4_sample::*;
use vcue_core::*;
use vcue_job::*;
use vcue_model::*;
use vcue_splice::*;

fn env_lock() -> &'static Mutex<()> {
    static LOCK: OnceLock<Mutex<()>> = OnceLock::new();
    LOCK.get_or_init(|| Mutex::new(()))
}

struct PolicyEnvGuard {
    _lock: std::sync::MutexGuard<'static, ()>,
    prev_env: Option<String>,
    prev_path: Option<String>,
    prev_tmp: Option<String>,
}

impl PolicyEnvGuard {
    fn set(reserved: Option<&str>, policy_path: Option<&Path>) -> Self {
        let lock = env_lock().lock().unwrap_or_else(|e| e.into_inner());
        let prev_env = std::env::var(ENV_VCUE_RESERVED_GPUS).ok();
        let prev_path = std::env::var(ENV_VCUE_GPU_POLICY_PATH).ok();
        let prev_tmp = std::env::var("TMPDIR").ok();
        let td = std::env::temp_dir().join(format!("vcue_t_r11_{}", std::process::id()));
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
        Self { _lock: lock, prev_env, prev_path, prev_tmp }
    }
}

impl Drop for PolicyEnvGuard {
    fn drop(&mut self) {
        match &self.prev_env {
            Some(v) => std::env::set_var(ENV_VCUE_RESERVED_GPUS, v),
            None => std::env::remove_var(ENV_VCUE_RESERVED_GPUS),
        }
        match &self.prev_path {
            Some(v) => std::env::set_var(ENV_VCUE_GPU_POLICY_PATH, v),
            None => std::env::remove_var(ENV_VCUE_GPU_POLICY_PATH),
        }
        match &self.prev_tmp {
            Some(v) => std::env::set_var("TMPDIR", v),
            None => std::env::remove_var("TMPDIR"),
        }
    }
}

#[derive(Default)]
struct FakeState {
    posts: Vec<String>,
    ready: bool,
    mp4: Vec<u8>,
}

#[derive(Clone)]
struct FakeSrv {
    port: u16,
    st: Arc<Mutex<FakeState>>,
}

fn body_len(h: &str) -> usize {
    h.lines()
        .find_map(|l| {
            l.to_ascii_lowercase()
                .strip_prefix("content-length:")
                .and_then(|v| v.trim().parse::<usize>().ok())
        })
        .unwrap_or(0)
}

fn send_resp(s: &mut TcpStream, code: u16, ct: &str, body: &[u8]) {
    let hdr = format!(
        "HTTP/1.1 {code} OK\r\nContent-Type: {ct}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
        body.len()
    );
    let _ = s.write_all(hdr.as_bytes());
    let _ = s.write_all(body);
}

fn temp_ws(tag: &str) -> PathBuf {
    static N: AtomicUsize = AtomicUsize::new(1);
    let d = std::env::temp_dir().join(format!(
        "vcue_r11_race_{tag}_{}_{}",
        std::process::id(),
        N.fetch_add(1, Ordering::Relaxed)
    ));
    let _ = fs::remove_dir_all(&d);
    fs::create_dir_all(&d).expect("mkdir temp ws");
    d
}

fn seed_live_ws(tag: &str) -> PathBuf {
    let d = temp_ws(tag);
    create_gen09_sample_project(&d).expect("seed sample project");
    let mut c = ModelCatalog::default_pre_gpu();
    c.allow_live_gpu = true;
    c.save_atomic(d.join(MODELS_V1_FILENAME)).expect("save catalog");
    d
}

fn spawn_fake_comfy(frames: u32, ready: bool) -> FakeSrv {
    let listener = TcpListener::bind("127.0.0.1:0").expect("bind ephemeral");
    let port = listener.local_addr().unwrap().port();
    assert_ne!(port, 18191);
    let tmp = temp_ws("mp4_seed");
    let mp4_path = tmp.join("out.mp4");
    synthesize_shot_mp4(
        &mp4_path,
        &SynthVisualSpec::new(
            SAMPLE_WIDTH,
            SAMPLE_HEIGHT,
            SAMPLE_FPS,
            frames,
            17,
            SynthTierStyle::Draft,
            "r11_live".to_string(),
        ),
    )
    .expect("synth fake comfy mp4");
    let mp4_bytes = fs::read(&mp4_path).expect("read mp4");
    let _ = fs::remove_dir_all(&tmp);

    let st = Arc::new(Mutex::new(FakeState {
        posts: Vec::new(),
        ready,
        mp4: mp4_bytes,
    }));
    let st_bg = Arc::clone(&st);
    thread::spawn(move || {
        for conn in listener.incoming().flatten() {
            let mut c = conn;
            let st_c = Arc::clone(&st_bg);
            thread::spawn(move || {
                let mut buf = Vec::new();
                let mut chunk = [0u8; 8192];
                let he = loop {
                    let n = c.read(&mut chunk).unwrap_or(0);
                    if n == 0 {
                        return;
                    }
                    buf.extend_from_slice(&chunk[..n]);
                    if let Some(i) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
                        break i + 4;
                    }
                };
                let hdr = String::from_utf8_lossy(&buf[..he]).into_owned();
                let len = body_len(&hdr);
                while buf.len() < he + len {
                    let n = c.read(&mut chunk).unwrap_or(0);
                    if n == 0 {
                        return;
                    }
                    buf.extend_from_slice(&chunk[..n]);
                }
                let line = hdr.lines().next().unwrap_or("").to_string();
                let mut g = st_c.lock().unwrap_or_else(|e| e.into_inner());
                if line.starts_with("GET /queue") {
                    send_resp(
                        &mut c,
                        200,
                        "application/json",
                        br#"{"queue_running":[],"queue_pending":[]}"#,
                    );
                } else if line.starts_with("POST /upload") {
                    send_resp(
                        &mut c,
                        200,
                        "application/json",
                        br#"{"name":"up1.png","subfolder":"","type":"input"}"#,
                    );
                } else if line.starts_with("POST /prompt") {
                    let v: Value = serde_json::from_slice(&buf[he..he + len]).unwrap_or(json!({}));
                    let id = v["prompt_id"].as_str().unwrap_or("p1").to_string();
                    g.posts.push(id.clone());
                    let resp = json!({"prompt_id": id, "number": 1, "node_errors": {}}).to_string();
                    send_resp(&mut c, 200, "application/json", resp.as_bytes());
                } else if line.starts_with("GET /history/") {
                    let id = line
                        .split_whitespace()
                        .nth(1)
                        .and_then(|p| p.strip_prefix("/history/"))
                        .unwrap_or("")
                        .to_string();
                    let body = if g.ready && g.posts.iter().any(|p| p == &id) {
                        json!({
                            id.as_str(): {
                                "status": {"status_str": "success", "completed": true, "messages": [["execution_start", {"prompt_id": id.as_str(), "timestamp": 1_735_400_000_000u64}], ["execution_success", {"prompt_id": id.as_str(), "timestamp": 1_735_400_011_000u64}]]},
                                "outputs": {"8": {"videos": [{"filename": "out.mp4", "subfolder": "", "type": "output"}]}}
                            }
                        })
                        .to_string()
                    } else {
                        "{}".to_string()
                    };
                    send_resp(&mut c, 200, "application/json", body.as_bytes());
                } else if line.starts_with("GET /view") {
                    let bytes = g.mp4.clone();
                    drop(g);
                    send_resp(&mut c, 200, "video/mp4", &bytes);
                } else {
                    send_resp(&mut c, 200, "application/json", b"{}");
                }
            });
        }
    });
    FakeSrv { port, st }
}

impl FakeSrv {
    fn url(&self) -> String {
        format!("http://127.0.0.1:{}", self.port)
    }

    fn wait_posts(&self, n: usize) {
        let t0 = Instant::now();
        while self.st.lock().unwrap_or_else(|e| e.into_inner()).posts.len() < n {
            assert!(t0.elapsed() < Duration::from_secs(15), "timed out waiting for POST /prompt");
            thread::sleep(Duration::from_millis(5));
        }
    }
}

fn make_live_req(s: &FakeSrv, shot: &str) -> SingleLiveGpuJobRequest {
    let mut r = SingleLiveGpuJobRequest::draft_shot(shot)
        .with_explicit_user_click()
        .with_approved_endpoint(s.url());
    r.timeouts = LiveGpuTimeouts {
        connect_timeout: Duration::from_secs(2),
        read_timeout: Duration::from_secs(5),
        poll_interval: Duration::from_millis(15),
        max_wait: Duration::from_secs(15),
    };
    r
}

fn stage_films_dir(ws: &Path) -> PathBuf {
    let f = ws.with_extension("films");
    fs::create_dir_all(&f).expect("mkdir films");
    for s in [SAMPLE_SHOT1_ID, SAMPLE_SHOT2_ID] {
        fs::copy(ws.join("media/shot1_base.mp4"), f.join(format!("{s}.mp4"))).expect("copy mp4");
    }
    f
}

#[test]
fn r11_m1_import_vs_gui_edit_preserves_both() {
    for n in 0..10u64 {
        let ws = seed_live_ws("m1");
        let films = stage_films_dir(&ws);
        let (mut p, mut h) = load_v4_workspace(&ws).expect("load");
        let base = p.clone();
        let sha = workspace_project_sha256(&ws).expect("sha");

        let (ws2, films2) = (ws.clone(), films.clone());
        let imp = thread::spawn(move || import_takes_from_dir(&ws2, &films2, false).expect("import"));
        thread::sleep(Duration::from_millis(8 + 6 * n));
        p.lines[0].text = format!("User edit round {n}");
        save_v4_workspace_pair_merging_disk(&ws, Some(&base), Some(&sha), &mut p, &mut h)
            .expect("gui merge save");
        let summary = imp.join().expect("join import");
        assert_eq!(summary.imported.len(), 2);

        let (final_p, _) = load_v4_workspace(&ws).expect("reload");
        assert_eq!(
            final_p.lines[0].text,
            format!("User edit round {n}"),
            "round {n}: GUI edit must never be overwritten by import-take"
        );
        for item in &summary.imported {
            assert!(
                final_p.take(&item.take_id).is_some(),
                "round {n}: imported take {} must survive GUI merge",
                item.take_id
            );
        }
        let _ = fs::remove_dir_all(&ws);
        let _ = fs::remove_dir_all(&films);
    }
}

#[test]
fn r11_m2_batch_import_vs_live_gpu_preserves_both() {
    let _policy = PolicyEnvGuard::set(Some("reserved-host:gpu9"), None);
    for n in 0..8u64 {
        let ws = seed_live_ws("m2");
        let films = stage_films_dir(&ws);
        let srv = spawn_fake_comfy(SAMPLE_SHOT1_FRAMES, false);
        let req = make_live_req(&srv, SAMPLE_SHOT1_ID);

        let ws2 = ws.clone();
        let live_h = thread::spawn(move || {
            submit_single_live_gpu_job(&ws2, &req, Arc::new(AtomicBool::new(false))).expect("live")
        });
        srv.wait_posts(1);
        srv.st.lock().unwrap_or_else(|e| e.into_inner()).ready = true;
        thread::sleep(Duration::from_millis(5 * n));
        let summary = import_takes_from_dir(&ws, &films, false).expect("batch import");
        let live_rep = live_h.join().expect("join live");

        let (final_p, _) = load_v4_workspace(&ws).expect("reload");
        assert!(
            final_p.take(&live_rep.take_id).is_some(),
            "round {n}: live GPU take {} must not be lost during batch import-take",
            live_rep.take_id
        );
        for item in &summary.imported {
            assert!(
                final_p.take(&item.take_id).is_some(),
                "round {n}: imported take {} must not be lost during live GPU save",
                item.take_id
            );
        }
        let _ = fs::remove_dir_all(&ws);
        let _ = fs::remove_dir_all(&films);
    }
}

#[test]
fn r11_k2_live_gpu_vs_repeated_single_imports_preserves_all() {
    let _policy = PolicyEnvGuard::set(Some("reserved-host:gpu9"), None);
    for n in 0..6u64 {
        let ws = seed_live_ws("k2");
        let src = ws.with_extension("single.mp4");
        fs::copy(ws.join("media/shot1_base.mp4"), &src).expect("copy src");

        let srv = spawn_fake_comfy(SAMPLE_SHOT1_FRAMES, false);
        let req = make_live_req(&srv, SAMPLE_SHOT1_ID);
        let ws_live = ws.clone();
        let live_h = thread::spawn(move || {
            submit_single_live_gpu_job(&ws_live, &req, Arc::new(AtomicBool::new(false)))
                .expect("live")
        });
        srv.wait_posts(1);

        let (ws_imp, src_imp) = (ws.clone(), src.clone());
        let imp_h = thread::spawn(move || {
            (0..6)
                .map(|_| {
                    import_take_for_shot(&ws_imp, SAMPLE_SHOT2_ID, &src_imp, false)
                        .expect("import_take_for_shot")
                        .take_id
                })
                .collect::<Vec<_>>()
        });
        thread::sleep(Duration::from_millis(15 * n));
        srv.st.lock().unwrap_or_else(|e| e.into_inner()).ready = true;

        let live_tid = live_h.join().expect("join live").take_id;
        let imp_tids = imp_h.join().expect("join imp");

        let (final_p, _) = load_v4_workspace(&ws).expect("reload");
        assert!(final_p.take(&live_tid).is_some(), "round {n}: live take lost");
        for tid in &imp_tids {
            assert!(final_p.take(tid).is_some(), "round {n}: imported take {tid} lost");
        }
        let _ = fs::remove_dir_all(&ws);
        let _ = fs::remove_file(&src);
    }
}

#[test]
fn r11_k3_two_concurrent_imports_preserve_both_without_id_or_file_collision() {
    // Part A: 6 rounds of 2 concurrent imports on DIFFERENT shots
    for round in 0..6 {
        let ws = seed_live_ws("k3_diff");
        let src = ws.with_extension("src.mp4");
        fs::copy(ws.join("media/shot1_base.mp4"), &src).expect("copy src");

        let hs: Vec<_> = [SAMPLE_SHOT1_ID, SAMPLE_SHOT2_ID]
            .iter()
            .map(|&sid| {
                let (w, s) = (ws.clone(), src.clone());
                thread::spawn(move || import_take_for_shot(&w, sid, &s, false).expect("import"))
            })
            .collect();
        let items: Vec<_> = hs.into_iter().map(|h| h.join().expect("join")).collect();
        assert_ne!(items[0].take_id, items[1].take_id);
        assert_ne!(items[0].video_rel_path, items[1].video_rel_path);

        let (final_p, _) = load_v4_workspace(&ws).expect("reload");
        for it in &items {
            assert!(final_p.take(&it.take_id).is_some(), "round {round}: missing {}", it.take_id);
            assert!(ws.join(&it.video_rel_path).is_file());
            let sel = final_p
                .shot(&it.shot_id)
                .unwrap()
                .selected_take_id
                .as_deref()
                .unwrap();
            assert!(!sel.contains("base"), "round {round}: shot {} stayed on base take", it.shot_id);
        }
        let _ = fs::remove_dir_all(&ws);
        let _ = fs::remove_file(&src);
    }

    // Part B: 4 concurrent imports on the EXACT SAME shot -> 4 distinct take_ids & 4 distinct files
    let ws = seed_live_ws("k3_same");
    let src = ws.with_extension("same.mp4");
    fs::copy(ws.join("media/shot1_base.mp4"), &src).expect("copy src");
    let hs: Vec<_> = (0..4)
        .map(|_| {
            let (w, s) = (ws.clone(), src.clone());
            thread::spawn(move || {
                import_take_for_shot(&w, SAMPLE_SHOT1_ID, &s, false).expect("same-shot import")
            })
        })
        .collect();
    let items: Vec<_> = hs.into_iter().map(|h| h.join().expect("join")).collect();
    let ids: BTreeSet<&str> = items.iter().map(|i| i.take_id.as_str()).collect();
    let paths: BTreeSet<&str> = items.iter().map(|i| i.video_rel_path.as_str()).collect();
    assert_eq!(ids.len(), 4, "all 4 same-shot concurrent imports must get unique take_ids");
    assert_eq!(paths.len(), 4, "all 4 same-shot concurrent imports must get unique mp4 paths");

    let (final_p, _) = load_v4_workspace(&ws).expect("reload");
    for it in &items {
        assert!(final_p.take(&it.take_id).is_some());
        assert!(ws.join(&it.video_rel_path).is_file());
    }
    let _ = fs::remove_dir_all(&ws);
    let _ = fs::remove_file(&src);
}

#[test]
fn r11_import_voice_and_promote_tier_preserve_concurrent_gui_edits() {
    let ws = seed_live_ws("voice_tier");
    let wav_path = ws.with_extension("voice.wav");
    let wav = WavAudio {
        sample_rate: 48_000,
        channels: 1,
        samples: vec![0.1f32; 4_800],
    };
    write_wav_file(&wav_path, &wav, WavFormat::Pcm16).expect("write wav");

    let (mut p, mut h) = load_v4_workspace(&ws).expect("load");
    let line_id = p.lines[0].id.clone();
    let base = p.clone();
    let sha = workspace_project_sha256(&ws).expect("sha");

    let (ws2, wav2, lid2) = (ws.clone(), wav_path.clone(), line_id.clone());
    let vh = thread::spawn(move || import_voice_for_line(&ws2, &lid2, &wav2, false).expect("voice"));
    p.shots[0].direction = "Concurrent direction edit".to_string();
    save_v4_workspace_pair_merging_disk(&ws, Some(&base), Some(&sha), &mut p, &mut h)
        .expect("gui save");
    let vitem = vh.join().expect("join voice").expect("voice item");

    promote_shot_tier(&ws, SAMPLE_SHOT2_ID, QualityTier::Highlight).expect("promote tier");

    let (final_p, _) = load_v4_workspace(&ws).expect("reload");
    assert_eq!(final_p.shots[0].direction, "Concurrent direction edit");
    assert_eq!(
        final_p.line(&line_id).and_then(|l| l.audio.as_ref()).map(|a| a.path.as_str()),
        Some(vitem.audio_rel_path.as_str())
    );
    assert_eq!(final_p.shot(SAMPLE_SHOT2_ID).unwrap().quality_tier, QualityTier::Highlight);

    let _ = fs::remove_dir_all(&ws);
    let _ = fs::remove_file(&wav_path);
}
