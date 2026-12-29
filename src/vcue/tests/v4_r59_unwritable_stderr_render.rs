//! R59 (v0.0.45) End-to-end binary CLI tests for best-effort stderr warning emission:
//! 1. When `stderr` is `/dev/full` (ENOSPC) or a broken pipe (closed reader -> SIGPIPE/EPIPE),
//!    both `vcue live-gpu-shot` and `vcue render-batch-queue` still complete rendering with
//!    exit code 0, valid JSON stdout, and the expected output MP4 files.
//! 2. When `stderr` is writable, the exact 20-step voice silence warning is emitted once before
//!    submission as in v0.0.44.
//! 3. `SIGPIPE` disposition is only changed during the warning write: `vcue commands` with a
//!    closed stdout pipe still fails/terminates instead of ignoring stdout pipe closure.

#[cfg(unix)]
mod unix_tests {
    use serde_json::{json, Value};
    use std::f32::consts::PI;
    use std::fs::{self, File};
    use std::io::{Read, Write};
    use std::net::{TcpListener, TcpStream};
    use std::os::unix::io::FromRawFd;
    use std::path::{Path, PathBuf};
    use std::process::{Command, Stdio};
    use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
    use std::sync::Arc;
    use std::thread;
    use std::time::Duration;
    use vcue_core::{create_gen09_sample_project, load_v4_workspace, save_v4_workspace_pair};

    static SEQ: AtomicU64 = AtomicU64::new(1);

    fn temp_ws(tag: &str) -> PathBuf {
        let n = SEQ.fetch_add(1, Ordering::Relaxed);
        let d = std::env::temp_dir().join(format!(
            "vcue_r59_stderr_{tag}_{}_{}",
            std::process::id(),
            n
        ));
        let _ = fs::remove_dir_all(&d);
        fs::create_dir_all(&d).expect("mkdir ws");
        d
    }

    fn write_pcm16_wav(path: &Path, lead_s: f64, speech_s: f64, trail_s: f64) {
        let sr = 16_000u32;
        let n_lead = (lead_s * sr as f64).round() as usize;
        let n_speech = (speech_s * sr as f64).round() as usize;
        let n_trail = (trail_s * sr as f64).round() as usize;
        let total = n_lead + n_speech + n_trail;
        let data_bytes = (total * 2) as u32;
        let mut buf = Vec::with_capacity(44 + data_bytes as usize);
        buf.extend_from_slice(b"RIFF");
        buf.extend_from_slice(&(36 + data_bytes).to_le_bytes());
        buf.extend_from_slice(b"WAVE");
        buf.extend_from_slice(b"fmt ");
        buf.extend_from_slice(&16u32.to_le_bytes());
        buf.extend_from_slice(&1u16.to_le_bytes());
        buf.extend_from_slice(&1u16.to_le_bytes());
        buf.extend_from_slice(&sr.to_le_bytes());
        buf.extend_from_slice(&(sr * 2).to_le_bytes());
        buf.extend_from_slice(&2u16.to_le_bytes());
        buf.extend_from_slice(&16u16.to_le_bytes());
        buf.extend_from_slice(b"data");
        buf.extend_from_slice(&data_bytes.to_le_bytes());
        for i in 0..total {
            let s = if i >= n_lead && i < n_lead + n_speech {
                let t = (i - n_lead) as f32 / sr as f32;
                ((2.0 * PI * 220.0 * t).sin() * 0.35 * 32767.0) as i16
            } else {
                0i16
            };
            buf.extend_from_slice(&s.to_le_bytes());
        }
        fs::write(path, buf).expect("write wav");
    }

    /// Create a POSIX pipe whose read end is closed immediately so any write to the returned
    /// `Stdio` deterministically hits EPIPE / SIGPIPE in the kernel.
    fn broken_pipe_stdio() -> Stdio {
        extern "C" {
            fn pipe(fds: *mut i32) -> i32;
            fn close(fd: i32) -> i32;
        }
        let mut fds = [-1i32; 2];
        assert_eq!(unsafe { pipe(fds.as_mut_ptr()) }, 0, "pipe() failed");
        unsafe {
            close(fds[0]);
            Stdio::from_raw_fd(fds[1])
        }
    }

    fn send_http(conn: &mut TcpStream, status: &str, ct: &str, body: &[u8]) {
        let hdr = format!(
            "HTTP/1.1 {status}\r\nContent-Type: {ct}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
            body.len()
        );
        let _ = conn.write_all(hdr.as_bytes());
        let _ = conn.write_all(body);
        let _ = conn.flush();
    }

    fn handle_comfy(conn: &mut TcpStream, mp4_bytes: &[u8]) {
        let _ = conn.set_read_timeout(Some(Duration::from_secs(3)));
        let mut buf = Vec::new();
        let mut tmp = [0u8; 4096];
        let he = loop {
            match conn.read(&mut tmp) {
                Ok(0) => return,
                Ok(n) => {
                    buf.extend_from_slice(&tmp[..n]);
                    if let Some(pos) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
                        break pos + 4;
                    }
                }
                Err(_) => return,
            }
        };
        let hdr = String::from_utf8_lossy(&buf[..he]).into_owned();
        let cl: usize = hdr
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
        let req_line = hdr.lines().next().unwrap_or("");
        let path = req_line.split_whitespace().nth(1).unwrap_or("/");

        if req_line.starts_with("POST /upload/image") {
            let body_s = String::from_utf8_lossy(body);
            let fname = body_s
                .split("filename=\"")
                .nth(1)
                .and_then(|s| s.split('"').next())
                .unwrap_or("uploaded.bin")
                .to_string();
            let resp = json!({ "name": fname, "subfolder": "", "type": "input" }).to_string();
            send_http(conn, "200 OK", "application/json", resp.as_bytes());
        } else if req_line.starts_with("POST /prompt") {
            let v: Value = serde_json::from_slice(body).unwrap_or(Value::Null);
            let pid = v
                .get("prompt_id")
                .and_then(Value::as_str)
                .unwrap_or("pid_r59")
                .to_string();
            let resp = json!({ "prompt_id": pid }).to_string();
            send_http(conn, "200 OK", "application/json", resp.as_bytes());
        } else if req_line.starts_with("GET /queue") {
            send_http(
                conn,
                "200 OK",
                "application/json",
                br#"{"queue_running":[],"queue_pending":[]}"#,
            );
        } else if let Some(pid) = path.strip_prefix("/history/") {
            let resp = json!({
                pid: {
                    "status": { "status_str": "success", "completed": true },
                    "outputs": { "12": { "videos": [{ "filename": "out.mp4", "subfolder": "", "type": "output" }] } }
                }
            })
            .to_string();
            send_http(conn, "200 OK", "application/json", resp.as_bytes());
        } else if path.starts_with("/view?") {
            send_http(conn, "200 OK", "video/mp4", mp4_bytes);
        } else {
            send_http(conn, "404 Not Found", "text/plain", b"not found");
        }
    }

    struct SucceedingMockComfy {
        addr: String,
        stop: Arc<AtomicBool>,
        handle: Option<thread::JoinHandle<()>>,
    }

    impl SucceedingMockComfy {
        fn start(mp4_bytes: Vec<u8>) -> Self {
            let listener = TcpListener::bind("127.0.0.1:0").expect("bind mock comfy");
            let port = listener.local_addr().unwrap().port();
            listener.set_nonblocking(true).unwrap();
            let stop = Arc::new(AtomicBool::new(false));
            let stop_bg = Arc::clone(&stop);
            let mp4 = Arc::new(mp4_bytes);
            let handle = thread::spawn(move || {
                while !stop_bg.load(Ordering::SeqCst) {
                    match listener.accept() {
                        Ok((mut stream, _)) => handle_comfy(&mut stream, &mp4),
                        Err(ref e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                            thread::sleep(Duration::from_millis(10));
                        }
                        Err(_) => break,
                    }
                }
            });
            Self {
                addr: format!("http://127.0.0.1:{port}"),
                stop,
                handle: Some(handle),
            }
        }
    }

    impl Drop for SucceedingMockComfy {
        fn drop(&mut self) {
            self.stop.store(true, Ordering::SeqCst);
            if let Some(h) = self.handle.take() {
                let _ = h.join();
            }
        }
    }

    fn setup_workspace(tag: &str, endpoint: &str) -> (PathBuf, String, PathBuf, PathBuf, PathBuf, u32) {
        let ws = temp_ws(tag);
        create_gen09_sample_project(&ws).expect("sample");
        let (mut p0, h0) = load_v4_workspace(&ws).expect("load0");
        let s1 = p0.chapter.shot_ids[0].clone();
        let frames = 56u32; // 5 + 17 * 3
        p0.shot_mut(&s1).unwrap().duration_frames = frames;
        save_v4_workspace_pair(&ws, &p0, &h0).expect("save 56f duration");

        let models_path = ws.join("vcue_models.json");
        let mut mv: Value =
            serde_json::from_slice(&fs::read(&models_path).unwrap()).unwrap();
        mv["allow_live_gpu"] = json!(true);
        fs::write(&models_path, serde_json::to_vec_pretty(&mv).unwrap()).unwrap();

        let first_png = ws.join("sheets/shem_front.png");
        let long_wav = ws.join("voice_long.wav");
        write_pcm16_wav(&long_wav, 1.20, 1.0, 0.10);

        let policy_path = ws.join("gpu_policy.json");
        fs::write(
            &policy_path,
            serde_json::to_vec_pretty(&json!({
                "approved_endpoint": endpoint,
                "approved_local_endpoint": "http://127.0.0.1:18191",
                "max_batch_jobs": 4,
                "reserved_gpus": ["other_reserved:gpu0"]
            }))
            .unwrap(),
        )
        .unwrap();
        (ws, s1, first_png, long_wav, policy_path, frames)
    }

    enum StderrMode {
        Normal,
        DevFull,
        BrokenPipe,
    }

    fn make_stderr(mode: &StderrMode) -> Stdio {
        match mode {
            StderrMode::Normal => Stdio::piped(),
            StderrMode::DevFull => Stdio::from(
                File::options()
                    .write(true)
                    .open("/dev/full")
                    .expect("open /dev/full"),
            ),
            StderrMode::BrokenPipe => broken_pipe_stdio(),
        }
    }

    #[test]
    fn r59_live_and_batch_complete_with_dev_full_and_broken_stderr_pipe_and_stdout_sigpipe_unchanged() {
        let bin = env!("CARGO_BIN_EXE_vcue");

        // Synthesize a minimal 56-frame MP4 for the mock ComfyUI server
        let seed_dir = temp_ws("seed_mp4");
        let seed_mp4 = seed_dir.join("mock_56f.mp4");
        let ff = Command::new("ffmpeg")
            .args([
                "-hide_banner", "-loglevel", "error", "-y",
                "-f", "lavfi", "-i", "color=c=blue:s=160x90:r=24",
                "-frames:v", "56", "-pix_fmt", "yuv420p",
                &seed_mp4.display().to_string(),
            ])
            .status()
            .expect("invoke ffmpeg");
        assert!(ff.success(), "ffmpeg failed to synthesize 56f mock mp4");
        let sample_mp4_bytes = fs::read(&seed_mp4).unwrap();
        let _ = fs::remove_dir_all(&seed_dir);

        let mock = SucceedingMockComfy::start(sample_mp4_bytes);

        for (label, mode) in [
            ("normal", StderrMode::Normal),
            ("dev_full", StderrMode::DevFull),
            ("broken_pipe", StderrMode::BrokenPipe),
        ] {
            let (ws, s1, first_png, long_wav, policy_path, frames) =
                setup_workspace(label, &mock.addr);
            let ws_s = ws.display().to_string();
            let first_s = first_png.display().to_string();
            let long_s = long_wav.display().to_string();
            let lock_tmp = ws.join("lock_tmp");
            fs::create_dir_all(&lock_tmp).unwrap();
            let expected_prefix = format!("warning: shot '{s1}' 20-step voice has long edge silence");

            // 1. live-gpu-shot
            let live_out = Command::new(bin)
                .env("VCUE_GPU_POLICY_PATH", &policy_path)
                .env("TMPDIR", &lock_tmp)
                .args([
                    "live-gpu-shot", "--root", &ws_s, "--shot", &s1,
                    "--steps", "20", "--width", "1344", "--height", "768", "--node", "gpu1",
                    "--first", &first_s, "--voice", &long_s,
                    "--confirm-single-click", "--max-wait-secs", "15", "--json",
                ])
                .stdout(Stdio::piped())
                .stderr(make_stderr(&mode))
                .output()
                .expect("run live-gpu-shot");
            assert_eq!(
                live_out.status.code(),
                Some(0),
                "live-gpu-shot ({label}) must exit 0; status={:?} stdout={} stderr={}",
                live_out.status,
                String::from_utf8_lossy(&live_out.stdout),
                String::from_utf8_lossy(&live_out.stderr)
            );
            let live_json: Value =
                serde_json::from_slice(&live_out.stdout).expect("live stdout valid JSON");
            assert_eq!(live_json["status"], "ok");
            assert_eq!(
                live_json["report"]["voice_silence_warnings"].as_array().unwrap().len(),
                1
            );
            let take_rel = live_json["report"]["video_rel_path"].as_str().unwrap();
            assert!(ws.join(take_rel).is_file(), "downloaded live take must exist on disk");
            if matches!(mode, StderrMode::Normal) {
                let se = String::from_utf8_lossy(&live_out.stderr);
                assert_eq!(se.matches(&expected_prefix).count(), 1, "stderr={se}");
            }

            // 2. render-batch-queue
            let jobs_path = ws.join("jobs.json");
            let out_rel = "renders/r59_batch_out.mp4";
            fs::write(
                &jobs_path,
                serde_json::to_vec_pretty(&json!([
                    {
                        "make": "film",
                        "out": out_rel,
                        "shot_id": s1,
                        "args": {
                            "prompt": "r59 speaking shot",
                            "seed": 19,
                            "w": 1344,
                            "h": 768,
                            "n": frames,
                            "steps": 20,
                            "first": first_s,
                            "voice": long_s
                        }
                    }
                ]))
                .unwrap(),
            )
            .unwrap();

            let batch_out = Command::new(bin)
                .env("VCUE_GPU_POLICY_PATH", &policy_path)
                .env("TMPDIR", &lock_tmp)
                .args([
                    "render-batch-queue", "--root", &ws_s,
                    "--jobs", &jobs_path.display().to_string(),
                    "--machine", "gpu1", "--endpoint", &mock.addr,
                    "--max-wait-secs", "15", "--json",
                ])
                .stdout(Stdio::piped())
                .stderr(make_stderr(&mode))
                .output()
                .expect("run render-batch-queue");
            assert_eq!(
                batch_out.status.code(),
                Some(0),
                "render-batch-queue ({label}) must exit 0; status={:?} stdout={} stderr={}",
                batch_out.status,
                String::from_utf8_lossy(&batch_out.stdout),
                String::from_utf8_lossy(&batch_out.stderr)
            );
            let batch_json: Value =
                serde_json::from_slice(&batch_out.stdout).expect("batch stdout valid JSON");
            assert_eq!(batch_json["status"], "ok");
            assert_eq!(batch_json["report"]["completed"], 1);
            assert_eq!(
                batch_json["report"]["voice_silence_warnings"].as_array().unwrap().len(),
                1
            );
            assert!(ws.join(out_rel).is_file(), "rendered batch MP4 must exist on disk");
            if matches!(mode, StderrMode::Normal) {
                let se = String::from_utf8_lossy(&batch_out.stderr);
                assert_eq!(se.matches(&expected_prefix).count(), 1, "stderr={se}");
            }

            let _ = fs::remove_dir_all(&ws);
        }

        // 3. Criterion 3: broken stdout pipe on `vcue commands` is NOT masked by SIGPIPE changes
        let broken_stdout = Command::new(bin)
            .args(["commands"])
            .stdout(broken_pipe_stdio())
            .stderr(Stdio::piped())
            .output()
            .expect("run vcue commands with closed stdout pipe");
        assert!(
            !broken_stdout.status.success(),
            "vcue commands with closed stdout pipe must not silently succeed: {:?}",
            broken_stdout.status
        );
    }
}
