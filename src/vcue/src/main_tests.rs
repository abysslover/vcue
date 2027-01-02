use super::{
    build_detached_child_args, native_startup_hint, normalize_lang_code, parse_launch_mode,
    LaunchMode, NativeLaunchArgs, WebLaunchArgs, DEFAULT_WEB_PORT,
};
use std::path::PathBuf;

fn sv(items: &[&str]) -> Vec<String> {
    items.iter().map(|s| s.to_string()).collect()
}

#[test]
fn default_and_native_launch_args_parse_cleanly() {
    assert_eq!(
        parse_launch_mode(&sv(&[])),
        Some(LaunchMode::Native(NativeLaunchArgs {
            root: None,
            tab_idx: 0,
            demo: false,
            diag: false,
            lang: None,
            foreground: false,
        }))
    );
    assert_eq!(
        parse_launch_mode(&sv(&[
            "--root", "ws_dir", "--tab", "2", "--lang", "ko", "--demo", "--diag"
        ])),
        Some(LaunchMode::Native(NativeLaunchArgs {
            root: Some(PathBuf::from("ws_dir")),
            tab_idx: 2,
            demo: true,
            diag: true,
            lang: Some("ko".to_string()),
            foreground: false,
        }))
    );
    assert_eq!(
        parse_launch_mode(&sv(&["--native"])),
        Some(LaunchMode::Native(NativeLaunchArgs {
            root: None,
            tab_idx: 0,
            demo: false,
            diag: false,
            lang: None,
            foreground: false,
        }))
    );
    assert_eq!(
        parse_launch_mode(&sv(&[
            "--native", "--demo", "--tab", "5", "--diag", "--lang", "en"
        ])),
        Some(LaunchMode::Native(NativeLaunchArgs {
            root: None,
            tab_idx: 5,
            demo: true,
            diag: true,
            lang: Some("en".to_string()),
            foreground: false,
        }))
    );
    assert_eq!(
        parse_launch_mode(&sv(&["--foreground"])),
        Some(LaunchMode::Native(NativeLaunchArgs {
            root: None,
            tab_idx: 0,
            demo: false,
            diag: false,
            lang: None,
            foreground: true,
        }))
    );
    assert_eq!(
        parse_launch_mode(&sv(&[
            "--native",
            "--foreground",
            "--root",
            "ws_dir",
            "--lang",
            "ko",
        ])),
        Some(LaunchMode::Native(NativeLaunchArgs {
            root: Some(PathBuf::from("ws_dir")),
            tab_idx: 0,
            demo: false,
            diag: false,
            lang: Some("ko".to_string()),
            foreground: true,
        }))
    );
    assert_eq!(parse_launch_mode(&sv(&["--tab", "bad"])), None);
    assert_eq!(parse_launch_mode(&sv(&["--native", "--tab", "bad"])), None);
}

#[test]
fn detached_child_args_append_foreground_once() {
    assert_eq!(build_detached_child_args(&sv(&[])), sv(&["--foreground"]));
    assert_eq!(
        build_detached_child_args(&sv(&["--root", "ws", "--lang", "ko"])),
        sv(&["--root", "ws", "--lang", "ko", "--foreground"])
    );
    assert_eq!(
        build_detached_child_args(&sv(&["--foreground", "--demo"])),
        sv(&["--foreground", "--demo"])
    );
}

#[test]
fn lang_code_normalization_matches_i18n_rules() {
    assert_eq!(normalize_lang_code(" KO "), "ko");
    assert_eq!(normalize_lang_code("en_US"), "en_us");
    assert_eq!(normalize_lang_code("ko-KR!"), "ko-kr");
}

#[test]
fn web_launch_args_parse_flag_and_subcommand() {
    assert_eq!(
        parse_launch_mode(&sv(&["--web"])),
        Some(LaunchMode::Web(WebLaunchArgs {
            root: None,
            port: DEFAULT_WEB_PORT,
            lang: None,
            no_open: false,
            demo: false,
        }))
    );
    assert_eq!(
        parse_launch_mode(&sv(&[
            "--web", "--root", "my_ws", "--port", "19002", "--no-open", "--lang", "en"
        ])),
        Some(LaunchMode::Web(WebLaunchArgs {
            root: Some(PathBuf::from("my_ws")),
            port: 19002,
            lang: Some("en".to_string()),
            no_open: true,
            demo: false,
        }))
    );
    assert_eq!(
        parse_launch_mode(&sv(&[
            "web",
            "--root",
            "ws_dir",
            "--port",
            "19001",
            "--lang",
            "ko",
            "--no-open",
            "--demo",
        ])),
        Some(LaunchMode::Web(WebLaunchArgs {
            root: Some(PathBuf::from("ws_dir")),
            port: 19001,
            lang: Some("ko".to_string()),
            no_open: true,
            demo: true,
        }))
    );
    assert_eq!(
        parse_launch_mode(&sv(&["--web", "--port", "not_a_port"])),
        None
    );
    assert_eq!(
        parse_launch_mode(&sv(&["web", "--port", "not_a_port"])),
        None
    );
}

#[test]
fn cli_subcommands_do_not_match_studio_launch() {
    assert_eq!(parse_launch_mode(&sv(&["status"])), None);
    assert_eq!(
        parse_launch_mode(&sv(&["init-sample", "--out", "dir"])),
        None
    );
    assert_eq!(
        parse_launch_mode(&sv(&[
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
        parse_launch_mode(&sv(&[
            "export-subtitles",
            "--root",
            "dir",
            "--out",
            "out.srt"
        ])),
        None
    );
    assert_eq!(
        parse_launch_mode(&sv(&[
            "import-v4",
            "--director-root",
            "src",
            "--episode",
            "gen_09",
            "--out",
            "out"
        ])),
        None
    );
    assert_eq!(parse_launch_mode(&sv(&["models-status"])), None);
    assert_eq!(parse_launch_mode(&sv(&["tier-plan"])), None);
    assert_eq!(
        parse_launch_mode(&sv(&["tier-set", "--shot", "s1", "--tier", "highlight"])),
        None
    );
    assert_eq!(
        parse_launch_mode(&sv(&["run-stage", "--stage", "tts"])),
        None
    );
    assert_eq!(
        parse_launch_mode(&sv(&["batch-phase", "--phase", "draft"])),
        None
    );
    assert_eq!(parse_launch_mode(&sv(&["prefilter"])), None);
    assert_eq!(
        parse_launch_mode(&sv(&[
            "import-take",
            "--root",
            "dir",
            "--shot",
            "sh_01",
            "--video",
            "clip.mp4",
            "--changed-only"
        ])),
        None
    );
    assert_eq!(
        parse_launch_mode(&sv(&[
            "import-take",
            "--root",
            "dir",
            "--shot",
            "sh_01",
            "--video",
            "clip.mp4",
            "--keep-selection"
        ])),
        None
    );
    assert_eq!(
        parse_launch_mode(&sv(&[
            "import-voice",
            "--root",
            "dir",
            "--dir",
            "voices",
            "--changed-only"
        ])),
        None
    );
    assert_eq!(
        parse_launch_mode(&sv(&[
            "bgm-label",
            "--root",
            "dir",
            "--id",
            "bgm_cand_0001",
            "--label",
            "A 대금 언약"
        ])),
        None
    );
    assert_eq!(
        parse_launch_mode(&sv(&[
            "v4-export",
            "--root",
            "dir",
            "--out",
            "part1.mp4",
            "--part",
            "1부"
        ])),
        None
    );
    assert_eq!(
        parse_launch_mode(&sv(&[
            "export-subtitles",
            "--root",
            "dir",
            "--out",
            "part1.srt",
            "--part",
            "1부"
        ])),
        None
    );
    assert_eq!(
        parse_launch_mode(&sv(&[
            "add-shot",
            "--root",
            "dir",
            "--before",
            "a2.05b",
            "--id",
            "a2.05c",
            "--dry-run"
        ])),
        None
    );
    assert_eq!(
        parse_launch_mode(&sv(&[
            "add-set-ref",
            "dir",
            "--set",
            "set_era1_F_noah_vineyard",
            "--label",
            "F-동-낮",
            "--image",
            "ref.png",
            "--dry-run"
        ])),
        None
    );
    assert_eq!(
        parse_launch_mode(&sv(&[
            "objects",
            "list",
            "--root",
            "dir",
            "--json"
        ])),
        None
    );
    assert_eq!(
        parse_launch_mode(&sv(&[
            "probe-hardware",
            "--root",
            "dir",
            "--apply",
            "--json"
        ])),
        None
    );
    assert_eq!(
        parse_launch_mode(&sv(&[
            "cluster",
            "probe",
            "--root",
            "dir",
            "--include-remote-ssh",
            "--json"
        ])),
        None
    );
    assert_eq!(
        parse_launch_mode(&sv(&[
            "pipeline-advisor",
            "--root",
            "dir",
            "--refresh",
            "--dry-run",
            "--json"
        ])),
        None
    );
    assert_eq!(
        parse_launch_mode(&sv(&[
            "catalog-update",
            "list",
            "--root",
            "dir",
            "--json"
        ])),
        None
    );
    assert_eq!(
        parse_launch_mode(&sv(&[
            "catalog-update",
            "review",
            "prop-2027-01-01-001",
            "--root",
            "dir",
            "--json"
        ])),
        None
    );
    assert_eq!(
        parse_launch_mode(&sv(&[
            "catalog-update",
            "apply",
            "prop-2027-01-01-001",
            "--root",
            "dir",
            "--dry-run",
            "--json"
        ])),
        None
    );
    assert_eq!(
        parse_launch_mode(&sv(&[
            "catalog-update",
            "rollback",
            "--root",
            "dir",
            "--to",
            "0.0.62",
            "--json"
        ])),
        None
    );
    assert_eq!(parse_launch_mode(&sv(&["--help"])), None);
    assert_eq!(parse_launch_mode(&sv(&["--version"])), None);
    assert_eq!(
        parse_launch_mode(&sv(&["--render-frame", "out.png", "--diag"])),
        None
    );
}

#[test]
fn startup_hint_matches_effective_language() {
    assert_eq!(
        native_startup_hint("en"),
        "VCUE: Run 'vcue -h' to see all CLI commands."
    );
    assert_eq!(
        native_startup_hint("ko"),
        "VCUE: 'vcue -h'로 명령을 볼 수 있습니다."
    );
    assert_eq!(
        native_startup_hint("KO"),
        "VCUE: 'vcue -h'로 명령을 볼 수 있습니다."
    );
    assert_eq!(
        native_startup_hint("ja"),
        "VCUE: Run 'vcue -h' to see all CLI commands."
    );
}
