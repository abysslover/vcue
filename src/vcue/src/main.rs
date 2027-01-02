//! Unified single-binary `vcue` entrypoint.
//! - Default (no args, `--native`, or `[--root <dir>] [--tab 0..7] [--lang <code>] [--demo] [--diag] [--foreground]`):
//!   prints the localized CLI help hint (`vcue -h`), spawns the pure-Rust native `winit` +
//!   `softbuffer` + `cosmic-text` desktop workbench in a detached session (so the terminal
//!   returns immediately and closing the terminal does not send SIGHUP to the GUI), and exits 0.
//!   Pass `--foreground` or set `VCUE_FOREGROUND=1` to keep the GUI attached to the current terminal.
//! - `--web` or `web` (with optional `[--root <dir>] [--port <port>] [--lang <code>] [--no-open] [--demo]`):
//!   launches the Local Web Studio server on `127.0.0.1:18195` (auto-fallback if busy), prints
//!   the studio URL, and opens the default browser via detached `xdg-open` unless `--no-open`
//!   or `VCUE_NO_OPEN=1` is set.
//! - `--render-frame <path.png> [--tab 0..7] [--width W] [--height H] [--root <dir>] [--demo] [--diag] [--json]`:
//!   renders an offscreen PNG of the native workbench without X11/Wayland and reports live RSS.
//! - `<subcmd> ...` (including `probe-hardware`, `cluster probe`, `pipeline-advisor`, `catalog-update`):
//!   delegates directly to `vcue_core::run_cli` (`vcue -h` prints full concise CLI help).

use serde_json::json;
use std::env;
use std::fs;
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::Duration;
use vcue_gui::{render_frame_to_png, run_native_window, WorkbenchState, WorkbenchTab};
use vcue_web::{start_web_server, WebServerConfig};

const DEFAULT_WEB_PORT: u16 = 18195;
const FOREGROUND_ENV: &str = "VCUE_FOREGROUND";
const DETACHED_CHILD_ENV: &str = "VCUE_DETACHED_CHILD";
const CONFIG_DIR_ENV: &str = "VCUE_CONFIG_DIR";
const DISABLE_USER_PREFS_ENV: &str = "VCUE_DISABLE_USER_PREFS";
const INTERNAL_NATIVE_LAUNCH_PROBE_ENV: &str = "VCUE_INTERNAL_NATIVE_LAUNCH_PROBE";
const INTERNAL_NATIVE_HOLD_MS_ENV: &str = "VCUE_INTERNAL_NATIVE_HOLD_MS";
const MAX_INTERNAL_HOLD_MS: u64 = 2_000;

#[derive(Debug, Clone, PartialEq, Eq)]
struct WebLaunchArgs {
    root: Option<PathBuf>,
    port: u16,
    lang: Option<String>,
    no_open: bool,
    demo: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct NativeLaunchArgs {
    root: Option<PathBuf>,
    tab_idx: usize,
    demo: bool,
    diag: bool,
    lang: Option<String>,
    foreground: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum LaunchMode {
    Web(WebLaunchArgs),
    Native(NativeLaunchArgs),
}

/// Parse studio launch arguments into either default pure-Rust native desktop GUI mode or
/// opt-in `--web` / `web` Local Web Studio mode. Returns `None` for `--render-frame` and all
/// CLI subcommands.
fn parse_launch_mode(args: &[String]) -> Option<LaunchMode> {
    let want_web =
        args.first().map(String::as_str) == Some("web") || args.iter().any(|a| a == "--web");
    if want_web {
        let mut root: Option<PathBuf> = None;
        let mut port: u16 = DEFAULT_WEB_PORT;
        let mut lang: Option<String> = None;
        let mut no_open = false;
        let mut demo = false;
        let mut i = if args.first().map(String::as_str) == Some("web") {
            1
        } else {
            0
        };
        while i < args.len() {
            match args[i].as_str() {
                "--web" => i += 1,
                "--no-open" => {
                    no_open = true;
                    i += 1;
                }
                "--demo" => {
                    demo = true;
                    i += 1;
                }
                "--root" if i + 1 < args.len() => {
                    root = Some(PathBuf::from(&args[i + 1]));
                    i += 2;
                }
                "--port" if i + 1 < args.len() => {
                    port = args[i + 1].parse::<u16>().ok()?;
                    i += 2;
                }
                "--lang" if i + 1 < args.len() => {
                    lang = Some(args[i + 1].clone());
                    i += 2;
                }
                _ => return None,
            }
        }
        return Some(LaunchMode::Web(WebLaunchArgs {
            root,
            port,
            lang,
            no_open,
            demo,
        }));
    }

    let mut root: Option<PathBuf> = None;
    let mut tab_idx: usize = 0;
    let mut demo = false;
    let mut diag = false;
    let mut lang: Option<String> = None;
    let mut foreground = false;
    let mut i = 0usize;
    while i < args.len() {
        match args[i].as_str() {
            "--native" => i += 1,
            "--foreground" => {
                foreground = true;
                i += 1;
            }
            "--demo" => {
                demo = true;
                i += 1;
            }
            "--diag" => {
                diag = true;
                i += 1;
            }
            "--root" if i + 1 < args.len() => {
                root = Some(PathBuf::from(&args[i + 1]));
                i += 2;
            }
            "--lang" if i + 1 < args.len() => {
                lang = Some(args[i + 1].clone());
                i += 2;
            }
            "--tab" if i + 1 < args.len() => {
                tab_idx = args[i + 1].parse::<usize>().ok()?;
                i += 2;
            }
            _ => return None,
        }
    }
    Some(LaunchMode::Native(NativeLaunchArgs {
        root,
        tab_idx,
        demo,
        diag,
        lang,
        foreground,
    }))
}

fn is_env_truthy(name: &str) -> bool {
    matches!(
        env::var(name).ok().as_deref().map(str::trim),
        Some("1") | Some("true") | Some("TRUE") | Some("yes") | Some("YES")
    )
}

fn should_open_browser(no_open_flag: bool) -> bool {
    if no_open_flag {
        return false;
    }
    !is_env_truthy("VCUE_NO_OPEN")
}

fn open_browser_detached(url: &str) {
    let _ = Command::new("xdg-open")
        .arg(url)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn();
}

fn native_startup_hint(lang_code: &str) -> &'static str {
    if lang_code.eq_ignore_ascii_case("ko") {
        "VCUE: 'vcue -h'로 명령을 볼 수 있습니다."
    } else {
        "VCUE: Run 'vcue -h' to see all CLI commands."
    }
}

fn write_startup_hint(lang_code: &str) {
    let mut out = io::stdout().lock();
    let _ = writeln!(out, "{}", native_startup_hint(lang_code));
    let _ = out.flush();
}

fn normalize_lang_code(raw: &str) -> String {
    raw.trim()
        .to_ascii_lowercase()
        .chars()
        .filter(|c| c.is_ascii_alphanumeric() || *c == '-' || *c == '_')
        .collect()
}

fn resolve_prefs_path() -> Option<PathBuf> {
    if let Some(dir) = env::var_os(CONFIG_DIR_ENV) {
        if !dir.is_empty() {
            return Some(PathBuf::from(dir).join("prefs.json"));
        }
    }
    if cfg!(test) {
        return None;
    }
    if env::var_os(DISABLE_USER_PREFS_ENV)
        .is_some_and(|v| !v.is_empty() && v != "0" && v != "false")
    {
        return None;
    }
    if let Some(home) = env::var_os("HOME") {
        if !home.is_empty() {
            return Some(PathBuf::from(home).join(".config").join("vcue").join("prefs.json"));
        }
    }
    if let Some(profile) = env::var_os("USERPROFILE") {
        if !profile.is_empty() {
            return Some(
                PathBuf::from(profile)
                    .join(".config")
                    .join("vcue")
                    .join("prefs.json"),
            );
        }
    }
    None
}

fn read_prefs_lang(path: &Path) -> Option<String> {
    let raw = fs::read_to_string(path).ok()?;
    let val: serde_json::Value = serde_json::from_str(&raw).ok()?;
    let lang = val.get("lang")?.as_str()?.trim();
    if lang.is_empty() {
        None
    } else {
        Some(lang.to_string())
    }
}

/// Resolve the effective startup language code matching `vcue-gui`'s precedence
/// (`--lang` > `VCUE_LANG` > `prefs.json` > `"en"`) without initializing GUI/audio state.
fn resolve_startup_lang_code(lang_override: Option<&str>) -> String {
    let override_lang = lang_override
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToOwned::to_owned);
    let env_lang = env::var("VCUE_LANG")
        .ok()
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty());
    let prefs_lang = resolve_prefs_path().and_then(|p| read_prefs_lang(&p));

    let chosen = override_lang
        .or(env_lang)
        .or(prefs_lang)
        .unwrap_or_else(|| "en".to_string());
    let norm = normalize_lang_code(&chosen);
    if norm.is_empty() {
        "en".to_string()
    } else {
        norm
    }
}

fn should_run_native_in_foreground(foreground_flag: bool, is_detached_child: bool) -> bool {
    foreground_flag || is_detached_child || is_env_truthy(FOREGROUND_ENV)
}

fn build_detached_child_args(original_args: &[String]) -> Vec<String> {
    let mut child_args = original_args.to_vec();
    if !child_args.iter().any(|a| a == "--foreground") {
        child_args.push("--foreground".to_string());
    }
    child_args
}

/// Spawn the current `vcue` executable in a detached session with stdin/stdout/stderr
/// redirected to `/dev/null` so the parent terminal/pipe returns immediately and closing
/// the terminal (SIGHUP) does not terminate the GUI window.
fn spawn_detached_native(original_args: &[String]) -> io::Result<()> {
    let exe = env::current_exe()?;
    let child_args = build_detached_child_args(original_args);
    let mut cmd = Command::new(exe);
    cmd.args(&child_args)
        .env(DETACHED_CHILD_ENV, "1")
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());

    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt;
        extern "C" {
            fn setsid() -> i32;
        }
        // SAFETY: `setsid(2)` is async-signal-safe per POSIX.1-2008 and called in a freshly
        // forked child that is not a process group leader, creating a new session/process group
        // detached from any controlling terminal.
        unsafe {
            cmd.pre_exec(|| {
                if setsid() == -1 {
                    return Err(io::Error::last_os_error());
                }
                Ok(())
            });
        }
    }

    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const DETACHED_PROCESS: u32 = 0x0000_0008;
        const CREATE_NEW_PROCESS_GROUP: u32 = 0x0000_0200;
        cmd.creation_flags(DETACHED_PROCESS | CREATE_NEW_PROCESS_GROUP);
    }

    let _child = cmd.spawn()?;
    Ok(())
}

#[cfg(target_os = "linux")]
fn read_linux_tty_nr() -> Option<i64> {
    let stat = fs::read_to_string("/proc/self/stat").ok()?;
    let rparen = stat.rfind(')')?;
    let fields: Vec<&str> = stat.get(rparen + 2..)?.split_whitespace().collect();
    // After `pid (comm) `: 0=state, 1=ppid, 2=pgrp, 3=session, 4=tty_nr
    fields.get(4)?.parse::<i64>().ok()
}

#[cfg(target_os = "linux")]
fn read_linux_fd_target(fd: u32) -> Option<String> {
    fs::read_link(format!("/proc/self/fd/{fd}"))
        .ok()
        .map(|p| p.display().to_string())
}

/// Internal integration-test probe hook: when `VCUE_INTERNAL_NATIVE_LAUNCH_PROBE` is set to a
/// file path, record detached process metadata without opening a real X11/Wayland GUI window.
fn maybe_run_internal_launch_probe(
    args: &[String],
    launch: &NativeLaunchArgs,
    is_detached_child: bool,
) -> bool {
    let Some(probe_path) = env::var_os(INTERNAL_NATIVE_LAUNCH_PROBE_ENV).filter(|v| !v.is_empty())
    else {
        return false;
    };
    let lang_code = resolve_startup_lang_code(launch.lang.as_deref());
    if !is_detached_child {
        write_startup_hint(&lang_code);
    }

    let pid = std::process::id();
    #[cfg(unix)]
    let (pgid, sid) = {
        extern "C" {
            fn getpgrp() -> i32;
            fn getsid(pid: i32) -> i32;
        }
        unsafe { (getpgrp() as i64, getsid(0) as i64) }
    };
    #[cfg(not(unix))]
    let (pgid, sid) = (-1i64, -1i64);

    #[cfg(target_os = "linux")]
    let (tty_nr, fd0, fd1, fd2) = (
        read_linux_tty_nr(),
        read_linux_fd_target(0),
        read_linux_fd_target(1),
        read_linux_fd_target(2),
    );
    #[cfg(not(target_os = "linux"))]
    let (tty_nr, fd0, fd1, fd2): (Option<i64>, Option<String>, Option<String>, Option<String>) =
        (None, None, None, None);

    let payload = json!({
        "pid": pid,
        "pgid": pgid,
        "sid": sid,
        "tty_nr": tty_nr,
        "fd0": fd0,
        "fd1": fd1,
        "fd2": fd2,
        "cwd": env::current_dir().ok().map(|p| p.display().to_string()),
        "args": args,
        "detached_child": is_detached_child,
        "detached_env_cleared": env::var_os(DETACHED_CHILD_ENV).is_none(),
        "foreground": launch.foreground,
        "lang_code": lang_code,
    });

    let target = PathBuf::from(probe_path);
    let tmp = target.with_extension(format!("tmp.{pid}"));
    if let Ok(bytes) = serde_json::to_vec_pretty(&payload) {
        if fs::write(&tmp, bytes).is_ok() {
            let _ = fs::rename(&tmp, &target);
        }
    }

    if let Some(hold_ms) = env::var(INTERNAL_NATIVE_HOLD_MS_ENV)
        .ok()
        .and_then(|v| v.trim().parse::<u64>().ok())
    {
        std::thread::sleep(Duration::from_millis(hold_ms.min(MAX_INTERNAL_HOLD_MS)));
    }
    true
}

fn run_web_studio(launch: WebLaunchArgs) -> i32 {
    let workspace_dir = launch
        .root
        .unwrap_or_else(|| env::current_dir().unwrap_or_else(|_| PathBuf::from(".")));
    let cfg = WebServerConfig {
        workspace_dir,
        port: launch.port,
        auto_port_fallback: true,
        lang_override: launch.lang,
        demo: launch.demo,
    };
    let handle = match start_web_server(cfg) {
        Ok(h) => h,
        Err(e) => {
            eprintln!("vcue web studio error: {e}");
            return 1;
        }
    };
    let url = format!("{}/", handle.url());
    println!("VCUE Web Studio: {url} (run 'vcue -h' for CLI commands)");
    println!("Press Ctrl+C to stop. (Run `vcue` with no flags for the native desktop window.)");

    if should_open_browser(launch.no_open) {
        open_browser_detached(&url);
    }

    loop {
        std::thread::sleep(Duration::from_secs(3600));
    }
}

fn run_render_frame(args: &[String]) -> i32 {
    let mut out_path: Option<PathBuf> = None;
    let mut root: Option<PathBuf> = None;
    let mut tab_idx: usize = 0;
    let mut width: u32 = 1366;
    let mut height: u32 = 840;
    let mut demo = false;
    let mut diag = false;
    let mut want_json = false;
    let mut lang: Option<String> = None;

    let mut i = 0usize;
    while i < args.len() {
        match args[i].as_str() {
            "--render-frame" if i + 1 < args.len() => {
                out_path = Some(PathBuf::from(&args[i + 1]));
                i += 1;
            }
            "--root" if i + 1 < args.len() => {
                root = Some(PathBuf::from(&args[i + 1]));
                i += 1;
            }
            "--lang" if i + 1 < args.len() => {
                lang = Some(args[i + 1].clone());
                i += 1;
            }
            "--tab" if i + 1 < args.len() => {
                if let Ok(t) = args[i + 1].parse::<usize>() {
                    tab_idx = t;
                }
                i += 1;
            }
            "--width" if i + 1 < args.len() => {
                if let Ok(w) = args[i + 1].parse::<u32>() {
                    width = w;
                }
                i += 1;
            }
            "--height" if i + 1 < args.len() => {
                if let Ok(h) = args[i + 1].parse::<u32>() {
                    height = h;
                }
                i += 1;
            }
            "--demo" => demo = true,
            "--diag" => diag = true,
            "--json" => want_json = true,
            _ => {}
        }
        i += 1;
    }

    let Some(path) = out_path else {
        eprintln!("vcue: --render-frame requires an output PNG path");
        return 2;
    };

    let mut state = if demo {
        WorkbenchState::demo_with_lang(root.as_deref(), lang.as_deref())
    } else {
        WorkbenchState::load_workspace_with_lang(root.as_deref(), lang.as_deref())
    };
    state.set_initial_tab(WorkbenchTab::from_index(tab_idx));
    state.show_diagnostics = diag;

    match render_frame_to_png(&mut state, width, height, &path) {
        Ok(rep) => {
            if want_json {
                let payload = json!({
                    "status": "ok",
                    "demo": state.is_demo,
                    "diag": state.show_diagnostics,
                    "load_errors": state.load_errors,
                    "path": rep.path.display().to_string(),
                    "width": rep.width,
                    "height": rep.height,
                    "tab": state.active_tab.label(),
                    "rss_kib": rep.rss_kib,
                    "rss_mib": (rep.rss_mib * 100.0).round() / 100.0,
                    "mem_level": format!("{:?}", rep.mem_level),
                });
                println!("{}", serde_json::to_string_pretty(&payload).unwrap());
            } else {
                let mode_tag = if state.is_demo { "demo" } else { "workspace" };
                println!(
                    "vcue render-frame ({mode_tag}): {} ({}x{}, tab='{}', diag={}, RSS={:.2} MiB, level={:?})",
                    rep.path.display(),
                    rep.width,
                    rep.height,
                    state.active_tab.label(),
                    state.show_diagnostics,
                    rep.rss_mib,
                    rep.mem_level
                );
            }
            0
        }
        Err(e) => {
            eprintln!("vcue render-frame error: {e}");
            1
        }
    }
}

fn main() {
    let is_detached_child = is_env_truthy(DETACHED_CHILD_ENV);
    if is_detached_child {
        // Clear internal marker while still single-threaded so subprocesses spawned by
        // the GUI never inherit `VCUE_DETACHED_CHILD=1`.
        env::remove_var(DETACHED_CHILD_ENV);
    }

    let args: Vec<String> = env::args().skip(1).collect();

    if args.iter().any(|a| a == "--render-frame") {
        let code = run_render_frame(&args);
        if code != 0 {
            std::process::exit(code);
        }
        return;
    }

    if let Some(mode) = parse_launch_mode(&args) {
        match mode {
            LaunchMode::Web(web_args) => {
                let code = run_web_studio(web_args);
                if code != 0 {
                    std::process::exit(code);
                }
            }
            LaunchMode::Native(launch) => {
                if !should_run_native_in_foreground(launch.foreground, is_detached_child) {
                    if let Err(err) = spawn_detached_native(&args) {
                        let _ = writeln!(io::stderr(), "vcue: failed to launch detached GUI: {err}");
                        std::process::exit(1);
                    }
                    let lang_code = resolve_startup_lang_code(launch.lang.as_deref());
                    write_startup_hint(&lang_code);
                    return;
                }

                if maybe_run_internal_launch_probe(&args, &launch, is_detached_child) {
                    return;
                }

                let mut state = if launch.demo {
                    WorkbenchState::demo_with_lang(launch.root.as_deref(), launch.lang.as_deref())
                } else {
                    WorkbenchState::new_loading_workspace(
                        launch.root.as_deref(),
                        launch.lang.as_deref(),
                    )
                };
                state.set_initial_tab(WorkbenchTab::from_index(launch.tab_idx));
                state.show_diagnostics = launch.diag;
                if !is_detached_child {
                    write_startup_hint(state.i18n.active_code());
                }
                if let Err(err) = run_native_window(state) {
                    let _ = writeln!(io::stderr(), "vcue gui error: {err}");
                    std::process::exit(1);
                }
            }
        }
        return;
    }

    let code = vcue_core::run_cli(&args);
    if code != 0 {
        std::process::exit(code);
    }
}

#[cfg(test)]
#[path = "main_tests.rs"]
mod tests;
