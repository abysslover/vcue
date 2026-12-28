//! Unified single-binary `vcue` entrypoint.
//! - No args or `[--root <dir>] [--tab 0..4] [--demo] [--diag]`: launches the native `winit` +
//!   `softbuffer` + `cosmic-text` Korean 5-tab workbench directly. Without `--demo`, loads real
//!   `vcue_project.json` + `vcue_history.json` workspace files only.
//! - `--render-frame <path.png> [--tab 0..4] [--width W] [--height H] [--root <dir>] [--demo] [--diag] [--json]`:
//!   renders an offscreen PNG of the native workbench without X11/Wayland and reports live RSS.
//! - `<subcmd> ...`: delegates directly to `vcue_core::run_cli`.

use serde_json::json;
use std::env;
use std::path::PathBuf;
use vcue_gui::{render_frame_to_png, run_native_window, WorkbenchState, WorkbenchTab};

#[derive(Debug, Clone, PartialEq, Eq)]
struct GuiLaunchArgs {
    root: Option<PathBuf>,
    tab_idx: usize,
    demo: bool,
    diag: bool,
    lang: Option<String>,
}

/// Parse GUI-only startup flags (`[--root <dir>] [--tab <0..4>] [--lang <code>] [--demo] [--diag]`).
/// Returns `Some(GuiLaunchArgs)` when no CLI subcommand or `--render-frame` is present.
fn parse_gui_launch_args(args: &[String]) -> Option<GuiLaunchArgs> {
    let mut root: Option<PathBuf> = None;
    let mut tab_idx: usize = 0;
    let mut demo = false;
    let mut diag = false;
    let mut lang: Option<String> = None;
    let mut i = 0usize;
    while i < args.len() {
        match args[i].as_str() {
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
                let parsed = args[i + 1].parse::<usize>().ok()?;
                tab_idx = parsed;
                i += 2;
            }
            _ => return None,
        }
    }
    Some(GuiLaunchArgs {
        root,
        tab_idx,
        demo,
        diag,
        lang,
    })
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
    state.active_tab = WorkbenchTab::from_index(tab_idx);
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
    let args: Vec<String> = env::args().skip(1).collect();

    if args.iter().any(|a| a == "--render-frame") {
        let code = run_render_frame(&args);
        if code != 0 {
            std::process::exit(code);
        }
        return;
    }

    if let Some(launch) = parse_gui_launch_args(&args) {
        let mut state = if launch.demo {
            WorkbenchState::demo_with_lang(launch.root.as_deref(), launch.lang.as_deref())
        } else {
            WorkbenchState::load_workspace_with_lang(launch.root.as_deref(), launch.lang.as_deref())
        };
        state.active_tab = WorkbenchTab::from_index(launch.tab_idx);
        state.show_diagnostics = launch.diag;
        if let Err(err) = run_native_window(state) {
            eprintln!("vcue gui error: {err}");
            std::process::exit(1);
        }
        return;
    }

    let code = vcue_core::run_cli(&args);
    if code != 0 {
        std::process::exit(code);
    }
}

#[cfg(test)]
mod tests {
    use super::{parse_gui_launch_args, GuiLaunchArgs};
    use std::path::PathBuf;

    fn sv(items: &[&str]) -> Vec<String> {
        items.iter().map(|s| s.to_string()).collect()
    }

    #[test]
    fn gui_launch_args_parse_root_tab_demo_diag_and_lang() {
        assert_eq!(
            parse_gui_launch_args(&sv(&[])),
            Some(GuiLaunchArgs {
                root: None,
                tab_idx: 0,
                demo: false,
                diag: false,
                lang: None,
            })
        );
        assert_eq!(
            parse_gui_launch_args(&sv(&["--demo", "--tab", "4", "--diag", "--lang", "ko"])),
            Some(GuiLaunchArgs {
                root: None,
                tab_idx: 4,
                demo: true,
                diag: true,
                lang: Some("ko".to_string()),
            })
        );
        assert_eq!(
            parse_gui_launch_args(&sv(&["--root", "ws_dir", "--tab", "3", "--lang", "en"])),
            Some(GuiLaunchArgs {
                root: Some(PathBuf::from("ws_dir")),
                tab_idx: 3,
                demo: false,
                diag: false,
                lang: Some("en".to_string()),
            })
        );
    }

    #[test]
    fn cli_subcommands_do_not_match_gui_launch() {
        assert_eq!(parse_gui_launch_args(&sv(&["status"])), None);
        assert_eq!(parse_gui_launch_args(&sv(&["init-sample", "--out", "dir"])), None);
        assert_eq!(
            parse_gui_launch_args(&sv(&[
                "v4-export",
                "--root",
                "dir",
                "--out",
                "out.mp4",
                "--overwrite"
            ])),
            None
        );
        assert_eq!(
            parse_gui_launch_args(&sv(&["import-v4", "--director-root", "src", "--episode", "gen_09", "--out", "out"])),
            None
        );
        assert_eq!(parse_gui_launch_args(&sv(&["models-status"])), None);
        assert_eq!(parse_gui_launch_args(&sv(&["tier-plan"])), None);
        assert_eq!(
            parse_gui_launch_args(&sv(&["tier-set", "--shot", "s1", "--tier", "highlight"])),
            None
        );
        assert_eq!(
            parse_gui_launch_args(&sv(&["run-stage", "--stage", "tts"])),
            None
        );
        assert_eq!(
            parse_gui_launch_args(&sv(&["batch-phase", "--phase", "draft"])),
            None
        );
        assert_eq!(parse_gui_launch_args(&sv(&["prefilter"])), None);
        assert_eq!(parse_gui_launch_args(&sv(&["--help"])), None);
        assert_eq!(parse_gui_launch_args(&sv(&["--version"])), None);
        assert_eq!(
            parse_gui_launch_args(&sv(&["--render-frame", "out.png", "--diag"])),
            None
        );
        assert_eq!(parse_gui_launch_args(&sv(&["--tab", "bad"])), None);
    }
}
