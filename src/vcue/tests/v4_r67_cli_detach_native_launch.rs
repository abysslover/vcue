//! R67 (v0.0.56) End-to-end binary tests for `vcue` native GUI detached launch:
//! 1. Default `vcue` (native GUI launch) prints the localized `vcue -h` startup hint,
//!    flushes stdout, spawns the GUI child in a new detached session (`setsid`, no controlling
//!    tty, stdin/stdout/stderr -> `/dev/null`), and exits 0 immediately BEFORE the child finishes
//!    — so shell pipes / subshells never hang waiting for EOF and terminal close (SIGHUP)
//!    cannot kill the GUI window.
//! 2. Language resolution in the detaching parent matches `vcue-gui` (`--lang` > `VCUE_LANG` >
//!    `prefs.json` > `"en"`).
//! 3. `--foreground` and `VCUE_FOREGROUND=1` run synchronously in the current process and emit
//!    the startup hint exactly once.
//! 4. CLI commands (`vcue -h`, `vcue --version`, `vcue commands --json`) remain synchronous and
//!    untouched; broken stdout pipe in detached mode never panics.

use serde_json::Value;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
#[cfg(unix)]
use std::process::Stdio;
use std::sync::atomic::{AtomicU64, Ordering};
use std::thread;
use std::time::{Duration, Instant};

static SEQ: AtomicU64 = AtomicU64::new(1);

fn temp_dir(tag: &str) -> PathBuf {
    let n = SEQ.fetch_add(1, Ordering::Relaxed);
    let d = std::env::temp_dir().join(format!(
        "vcue_r67_detach_{tag}_{}_{}",
        std::process::id(),
        n
    ));
    let _ = fs::remove_dir_all(&d);
    fs::create_dir_all(&d).expect("mkdir temp test dir");
    d
}

fn wait_for_probe(path: &Path, timeout: Duration) -> Value {
    let start = Instant::now();
    while start.elapsed() < timeout {
        if let Ok(raw) = fs::read_to_string(path) {
            if let Ok(v) = serde_json::from_str::<Value>(&raw) {
                return v;
            }
        }
        thread::sleep(Duration::from_millis(10));
    }
    panic!("timed out waiting for launch probe at {}", path.display());
}

#[cfg(unix)]
fn wait_for_pid_exit(pid: i32, timeout: Duration) {
    extern "C" {
        fn kill(pid: i32, sig: i32) -> i32;
    }
    let start = Instant::now();
    while start.elapsed() < timeout {
        // `kill(pid, 0)` returns -1 with ESRCH once the process has exited and been reaped.
        if unsafe { kill(pid, 0) } != 0 {
            return;
        }
        thread::sleep(Duration::from_millis(20));
    }
    panic!("detached test probe child pid={pid} did not exit within {:?}", timeout);
}

#[cfg(not(unix))]
fn wait_for_pid_exit(_pid: i32, _timeout: Duration) {}

#[test]
fn detached_native_launch_returns_immediately_with_ko_hint_and_new_session() {
    let bin = env!("CARGO_BIN_EXE_vcue");
    let root = temp_dir("ko_detached");
    let cfg_dir = root.join("cfg");
    let ws_dir = root.join("ws");
    fs::create_dir_all(&cfg_dir).unwrap();
    fs::create_dir_all(&ws_dir).unwrap();
    let probe_path = root.join("probe.json");

    let t0 = Instant::now();
    let output = Command::new(bin)
        .current_dir(&root)
        .args([
            "--root",
            ws_dir.to_str().unwrap(),
            "--tab",
            "2",
            "--lang",
            "ko",
            "--demo",
            "--diag",
        ])
        .env("VCUE_CONFIG_DIR", &cfg_dir)
        .env_remove("VCUE_LANG")
        .env_remove("VCUE_FOREGROUND")
        .env_remove("VCUE_DETACHED_CHILD")
        .env("VCUE_INTERNAL_NATIVE_LAUNCH_PROBE", &probe_path)
        .env("VCUE_INTERNAL_NATIVE_HOLD_MS", "600")
        .output()
        .expect("spawn vcue");
    let parent_elapsed = t0.elapsed();

    assert!(
        output.status.success(),
        "detached parent must exit 0; status={:?}, stderr={}",
        output.status,
        String::from_utf8_lossy(&output.stderr)
    );
    assert!(
        parent_elapsed < Duration::from_millis(450),
        "parent must return immediately before 600ms child hold (proving non-blocking detach and closed stdout/stderr pipes); elapsed={:?}",
        parent_elapsed
    );

    let stdout = String::from_utf8_lossy(&output.stdout);
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert_eq!(stdout, "VCUE: 'vcue -h'로 명령을 볼 수 있습니다.\n");
    assert!(stderr.is_empty(), "expected empty stderr, got: {stderr:?}");

    let probe = wait_for_probe(&probe_path, Duration::from_secs(2));
    let child_pid = probe["pid"].as_i64().expect("probe pid");
    assert_eq!(probe["detached_child"].as_bool(), Some(true));
    assert_eq!(probe["detached_env_cleared"].as_bool(), Some(true));
    assert_eq!(probe["foreground"].as_bool(), Some(true));
    assert_eq!(probe["lang_code"].as_str(), Some("ko"));
    assert_eq!(
        probe["cwd"].as_str().map(PathBuf::from),
        Some(fs::canonicalize(&root).unwrap_or_else(|_| root.clone()))
    );

    let forwarded: Vec<&str> = probe["args"]
        .as_array()
        .expect("probe args")
        .iter()
        .map(|v| v.as_str().unwrap())
        .collect();
    assert_eq!(
        forwarded,
        vec![
            "--root",
            ws_dir.to_str().unwrap(),
            "--tab",
            "2",
            "--lang",
            "ko",
            "--demo",
            "--diag",
            "--foreground",
        ]
    );

    #[cfg(unix)]
    {
        extern "C" {
            fn getsid(pid: i32) -> i32;
        }
        let test_sid = unsafe { getsid(0) as i64 };
        let child_pgid = probe["pgid"].as_i64().expect("probe pgid");
        let child_sid = probe["sid"].as_i64().expect("probe sid");
        assert_eq!(
            child_sid, child_pid,
            "detached child must be its own session leader (setsid)"
        );
        assert_eq!(
            child_pgid, child_pid,
            "detached child must be its own process group leader"
        );
        assert_ne!(
            child_sid, test_sid,
            "detached child must not share caller's terminal session"
        );
    }

    #[cfg(target_os = "linux")]
    {
        assert_eq!(
            probe["tty_nr"].as_i64(),
            Some(0),
            "detached child must have no controlling terminal (tty_nr == 0)"
        );
        assert_eq!(probe["fd0"].as_str(), Some("/dev/null"));
        assert_eq!(probe["fd1"].as_str(), Some("/dev/null"));
        assert_eq!(probe["fd2"].as_str(), Some("/dev/null"));
    }

    wait_for_pid_exit(child_pid as i32, Duration::from_secs(3));
    let _ = fs::remove_dir_all(&root);
}

#[test]
fn detached_native_launch_respects_prefs_lang_and_cli_override() {
    let bin = env!("CARGO_BIN_EXE_vcue");
    let root = temp_dir("prefs_lang");
    let cfg_dir = root.join("cfg");
    fs::create_dir_all(&cfg_dir).unwrap();
    fs::write(cfg_dir.join("prefs.json"), r#"{"lang":"ko"}"#).unwrap();

    // 1) Inherits `ko` from prefs.json
    let probe_ko = root.join("probe_ko.json");
    let out_ko = Command::new(bin)
        .env("VCUE_CONFIG_DIR", &cfg_dir)
        .env_remove("VCUE_LANG")
        .env_remove("VCUE_FOREGROUND")
        .env_remove("VCUE_DETACHED_CHILD")
        .env("VCUE_INTERNAL_NATIVE_LAUNCH_PROBE", &probe_ko)
        .env("VCUE_INTERNAL_NATIVE_HOLD_MS", "50")
        .output()
        .expect("spawn vcue prefs ko");
    assert!(out_ko.status.success());
    assert_eq!(
        String::from_utf8_lossy(&out_ko.stdout),
        "VCUE: 'vcue -h'로 명령을 볼 수 있습니다.\n"
    );
    let p_ko = wait_for_probe(&probe_ko, Duration::from_secs(2));
    wait_for_pid_exit(p_ko["pid"].as_i64().unwrap() as i32, Duration::from_secs(3));

    // 2) Explicit `--lang en` overrides prefs.json
    let probe_en = root.join("probe_en.json");
    let out_en = Command::new(bin)
        .args(["--lang", "en"])
        .env("VCUE_CONFIG_DIR", &cfg_dir)
        .env_remove("VCUE_LANG")
        .env_remove("VCUE_FOREGROUND")
        .env_remove("VCUE_DETACHED_CHILD")
        .env("VCUE_INTERNAL_NATIVE_LAUNCH_PROBE", &probe_en)
        .env("VCUE_INTERNAL_NATIVE_HOLD_MS", "50")
        .output()
        .expect("spawn vcue override en");
    assert!(out_en.status.success());
    assert_eq!(
        String::from_utf8_lossy(&out_en.stdout),
        "VCUE: Run 'vcue -h' to see all CLI commands.\n"
    );
    let p_en = wait_for_probe(&probe_en, Duration::from_secs(2));
    wait_for_pid_exit(p_en["pid"].as_i64().unwrap() as i32, Duration::from_secs(3));

    let _ = fs::remove_dir_all(&root);
}

#[test]
fn foreground_flag_and_env_stay_synchronous_with_single_hint() {
    let bin = env!("CARGO_BIN_EXE_vcue");
    let root = temp_dir("foreground");
    let cfg_dir = root.join("cfg");
    fs::create_dir_all(&cfg_dir).unwrap();

    // 1) Explicit `--foreground`
    let probe_flag = root.join("probe_flag.json");
    let t0 = Instant::now();
    let out_flag = Command::new(bin)
        .args(["--foreground", "--lang", "en"])
        .env("VCUE_CONFIG_DIR", &cfg_dir)
        .env_remove("VCUE_LANG")
        .env_remove("VCUE_FOREGROUND")
        .env_remove("VCUE_DETACHED_CHILD")
        .env("VCUE_INTERNAL_NATIVE_LAUNCH_PROBE", &probe_flag)
        .env("VCUE_INTERNAL_NATIVE_HOLD_MS", "250")
        .output()
        .expect("spawn vcue --foreground");
    let flag_elapsed = t0.elapsed();
    assert!(out_flag.status.success());
    assert!(
        flag_elapsed >= Duration::from_millis(200),
        "--foreground must run synchronously (elapsed={:?})",
        flag_elapsed
    );
    assert_eq!(
        String::from_utf8_lossy(&out_flag.stdout),
        "VCUE: Run 'vcue -h' to see all CLI commands.\n"
    );
    let p_flag = wait_for_probe(&probe_flag, Duration::from_secs(2));
    assert_eq!(p_flag["detached_child"].as_bool(), Some(false));

    // 2) `VCUE_FOREGROUND=1`
    let probe_env = root.join("probe_env.json");
    let t1 = Instant::now();
    let out_env = Command::new(bin)
        .args(["--lang", "ko"])
        .env("VCUE_CONFIG_DIR", &cfg_dir)
        .env("VCUE_FOREGROUND", "1")
        .env_remove("VCUE_LANG")
        .env_remove("VCUE_DETACHED_CHILD")
        .env("VCUE_INTERNAL_NATIVE_LAUNCH_PROBE", &probe_env)
        .env("VCUE_INTERNAL_NATIVE_HOLD_MS", "250")
        .output()
        .expect("spawn vcue with VCUE_FOREGROUND=1");
    let env_elapsed = t1.elapsed();
    assert!(out_env.status.success());
    assert!(
        env_elapsed >= Duration::from_millis(200),
        "VCUE_FOREGROUND=1 must run synchronously (elapsed={:?})",
        env_elapsed
    );
    assert_eq!(
        String::from_utf8_lossy(&out_env.stdout),
        "VCUE: 'vcue -h'로 명령을 볼 수 있습니다.\n"
    );
    let p_env = wait_for_probe(&probe_env, Duration::from_secs(2));
    assert_eq!(p_env["detached_child"].as_bool(), Some(false));

    let _ = fs::remove_dir_all(&root);
}

#[test]
fn help_version_and_cli_subcommands_remain_synchronous() {
    let bin = env!("CARGO_BIN_EXE_vcue");

    let help = Command::new(bin).arg("-h").output().expect("vcue -h");
    assert!(help.status.success());
    let help_text = String::from_utf8_lossy(&help.stdout);
    assert!(
        help_text.contains("--foreground") && help_text.contains("detached by default"),
        "vcue -h should document detached default and --foreground:\n{help_text}"
    );

    let ver = Command::new(bin)
        .arg("--version")
        .output()
        .expect("vcue --version");
    assert!(ver.status.success());
    assert!(!String::from_utf8_lossy(&ver.stdout).trim().is_empty());

    let cmds = Command::new(bin)
        .args(["commands", "--json"])
        .output()
        .expect("vcue commands --json");
    assert!(cmds.status.success());
    let parsed: Value =
        serde_json::from_slice(&cmds.stdout).expect("vcue commands --json valid JSON");
    assert!(parsed.is_object() || parsed.is_array());
}

#[cfg(unix)]
#[test]
fn detached_launch_tolerates_broken_stdout_pipe_without_panic() {
    use std::os::unix::io::FromRawFd;

    extern "C" {
        fn pipe(fds: *mut i32) -> i32;
        fn close(fd: i32) -> i32;
    }
    let mut fds = [-1i32; 2];
    assert_eq!(unsafe { pipe(fds.as_mut_ptr()) }, 0);
    let broken_stdout = unsafe {
        close(fds[0]);
        Stdio::from_raw_fd(fds[1])
    };

    let bin = env!("CARGO_BIN_EXE_vcue");
    let root = temp_dir("broken_stdout");
    let cfg_dir = root.join("cfg");
    fs::create_dir_all(&cfg_dir).unwrap();
    let probe_path = root.join("probe.json");

    let output = Command::new(bin)
        .args(["--lang", "en"])
        .stdout(broken_stdout)
        .stderr(Stdio::piped())
        .env("VCUE_CONFIG_DIR", &cfg_dir)
        .env_remove("VCUE_FOREGROUND")
        .env_remove("VCUE_DETACHED_CHILD")
        .env("VCUE_INTERNAL_NATIVE_LAUNCH_PROBE", &probe_path)
        .env("VCUE_INTERNAL_NATIVE_HOLD_MS", "50")
        .output()
        .expect("spawn vcue with broken stdout");

    assert!(
        output.status.success(),
        "detached parent must not panic on broken stdout pipe; stderr={}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert!(
        output.stderr.is_empty(),
        "expected empty stderr on broken stdout pipe, got: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    let probe = wait_for_probe(&probe_path, Duration::from_secs(2));
    wait_for_pid_exit(probe["pid"].as_i64().unwrap() as i32, Duration::from_secs(3));

    let _ = fs::remove_dir_all(&root);
}
