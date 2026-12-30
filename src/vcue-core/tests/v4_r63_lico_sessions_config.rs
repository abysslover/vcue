//! R63 (`v0.0.52`, Card #25 option `a`) Core regression tests:
//! - 2-tier `.lico/vcue_sessions.json` config discovery & precedence (global + project)
//! - Exact name/ID, wildcard `name_patterns`, path-boundary `folder_prefixes`, `exclude_names`
//! - Malformed JSON non-fatal warning & clean fallback (never panics)
//! - Real subprocess invocation with fake `lico` script on `PATH` (`session list` + `session show`)

use std::env;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Mutex;
use std::time::Duration;
use vcue_core::{
    filter_lico_sessions, global_lico_sessions_config_path, list_configured_lico_sessions,
    load_lico_sessions_config, wildcard_match_case_insensitive, LicoSessionOption,
    LicoSessionsConfig, GLOBAL_LICO_SESSIONS_ENV,
};

static SEQ: AtomicU64 = AtomicU64::new(1);
static ENV_LOCK: Mutex<()> = Mutex::new(());

fn temp_dir(tag: &str) -> PathBuf {
    let n = SEQ.fetch_add(1, Ordering::Relaxed);
    let base = env::var_os("TMPDIR")
        .map(PathBuf::from)
        .unwrap_or_else(env::temp_dir);
    let d = base.join(format!("vcue_r63_core_{tag}_{}_{n}", std::process::id()));
    let _ = fs::remove_dir_all(&d);
    fs::create_dir_all(&d).expect("mkdir temp");
    d
}

struct EnvRestore {
    saved: Vec<(&'static str, Option<String>)>,
}

impl EnvRestore {
    fn capture(keys: &[&'static str]) -> Self {
        let saved = keys.iter().map(|&k| (k, env::var(k).ok())).collect();
        Self { saved }
    }
}

impl Drop for EnvRestore {
    fn drop(&mut self) {
        for (k, v) in &self.saved {
            match v {
                Some(val) => env::set_var(k, val),
                None => env::remove_var(k),
            }
        }
    }
}

fn write_exec(path: &Path, body: &str) {
    fs::write(path, body).expect("write fake lico");
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mut perms = fs::metadata(path).expect("meta").permissions();
        perms.set_mode(0o755);
        fs::set_permissions(path, perms).expect("chmod");
    }
}

#[test]
fn r63_global_and_project_config_precedence_and_replace_semantics() {
    let _lock = ENV_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let _env = EnvRestore::capture(&[GLOBAL_LICO_SESSIONS_ENV, "XDG_CONFIG_HOME", "HOME"]);
    let root = temp_dir("precedence");
    let ws = root.join("ws_project");
    let global_cfg = root.join("global_vcue_sessions.json");
    let proj_cfg = ws.join(".lico/vcue_sessions.json");
    fs::create_dir_all(ws.join(".lico")).expect("mkdir .lico");

    // Verify global path resolution priority: env override > XDG_CONFIG_HOME > HOME/.config
    let fake_home = root.join("fake_home");
    let fake_xdg = root.join("fake_xdg");
    env::remove_var(GLOBAL_LICO_SESSIONS_ENV);
    env::remove_var("XDG_CONFIG_HOME");
    env::set_var("HOME", &fake_home);
    assert_eq!(
        global_lico_sessions_config_path(),
        Some(fake_home.join(".config/lico/vcue_sessions.json"))
    );
    env::set_var("XDG_CONFIG_HOME", &fake_xdg);
    assert_eq!(
        global_lico_sessions_config_path(),
        Some(fake_xdg.join("lico/vcue_sessions.json"))
    );
    env::set_var(GLOBAL_LICO_SESSIONS_ENV, &global_cfg);
    assert_eq!(global_lico_sessions_config_path(), Some(global_cfg.clone()));

    // 1. Neither file exists -> default allow_manual_input=true, has_config=false
    let none_loaded = load_lico_sessions_config(&ws);
    assert!(!none_loaded.has_config);
    assert_eq!(none_loaded.source_label, "none");
    assert!(none_loaded.config.allow_manual_input);
    assert!(none_loaded.warning.is_none());

    // 2. Global only
    fs::write(
        &global_cfg,
        r#"{
            "schema": "vcue.lico_sessions/v1",
            "name_patterns": ["*Director*", "*Video*"],
            "exclude_names": ["Pri-VCUE-Reviewer"],
            "allow_manual_input": true
        }"#,
    )
    .expect("write global");
    let g_loaded = load_lico_sessions_config(&ws);
    assert!(g_loaded.has_config);
    assert_eq!(g_loaded.source_label, "global");
    assert_eq!(g_loaded.config.name_patterns, vec!["*Director*", "*Video*"]);
    assert_eq!(g_loaded.config.exclude_names, vec!["Pri-VCUE-Reviewer"]);
    assert!(g_loaded.config.allow_manual_input);

    // 3. Project overrides only allow_manual_input (no allowlist rules) -> inherits global patterns!
    fs::write(&proj_cfg, r#"{ "allow_manual_input": false }"#).expect("write proj override");
    let m_loaded = load_lico_sessions_config(&ws);
    assert_eq!(m_loaded.source_label, "project+global");
    assert_eq!(m_loaded.config.name_patterns, vec!["*Director*", "*Video*"]);
    assert_eq!(m_loaded.config.exclude_names, vec!["Pri-VCUE-Reviewer"]);
    assert!(!m_loaded.config.allow_manual_input);

    // 4. Project defines non-empty allowlist rule -> project allowlist replaces global allowlist,
    //    while inheriting global exclude_names unless overridden.
    fs::write(
        &proj_cfg,
        r#"{
            "sessions": ["@Ep02-Video-Lead"]
        }"#,
    )
    .expect("write proj allow");
    let p_loaded = load_lico_sessions_config(&ws);
    assert_eq!(p_loaded.source_label, "project");
    assert_eq!(p_loaded.config.sessions, vec!["Ep02-Video-Lead"]);
    assert!(p_loaded.config.name_patterns.is_empty());
    assert_eq!(p_loaded.config.exclude_names, vec!["Pri-VCUE-Reviewer"]);
    assert!(p_loaded.config.allow_manual_input);

    // 5. Project with `"replace": true` completely discards global (even exclude_names!)
    fs::write(
        &proj_cfg,
        r#"{
            "replace": true,
            "sessions": ["Strict-Only"]
        }"#,
    )
    .expect("write proj replace");
    let r_loaded = load_lico_sessions_config(&ws);
    assert_eq!(r_loaded.source_label, "project");
    assert_eq!(r_loaded.config.sessions, vec!["Strict-Only"]);
    assert!(r_loaded.config.exclude_names.is_empty());
    assert!(r_loaded.config.allow_manual_input);

    let _ = fs::remove_dir_all(&root);
}

#[test]
fn r63_filtering_exact_wildcard_folder_prefix_and_exclusions() {
    assert!(wildcard_match_case_insensitive("*director*", "Pri-Director-Critique"));
    assert!(wildcard_match_case_insensitive("pri-*", "PRI-Video"));
    assert!(!wildcard_match_case_insensitive("pri-*", "Sub-Pri-Video"));

    let live = vec![
        LicoSessionOption {
            id: "s1111111a".into(),
            name: "Pri-Director-Critique".into(),
            state: Some("idle".into()),
            busy: false,
            folder: Some("/data/studio/ws_gen09".into()),
            kind: Some("claude".into()),
            ambiguous_name: false,
        },
        LicoSessionOption {
            id: "s2222222b".into(),
            name: "Pri-VCUE-Reviewer".into(),
            state: Some("idle".into()),
            busy: false,
            folder: Some("/data/studio/ws_gen09".into()),
            kind: Some("claude".into()),
            ambiguous_name: false,
        },
        LicoSessionOption {
            id: "s3333333c".into(),
            name: "Render-Worker-01".into(),
            state: Some("busy".into()),
            busy: true,
            folder: Some("/data/video/ep09/shots".into()),
            kind: Some("codex".into()),
            ambiguous_name: false,
        },
        LicoSessionOption {
            id: "s4444444d".into(),
            name: "Neighbor-Folder".into(),
            state: Some("idle".into()),
            busy: false,
            folder: Some("/data/video_other/ep09".into()),
            kind: Some("codex".into()),
            ambiguous_name: false,
        },
        LicoSessionOption {
            id: "s5555555e".into(),
            name: "Exact-ID-Target".into(),
            state: Some("idle".into()),
            busy: false,
            folder: Some("/var/studio/other".into()),
            kind: Some("agy".into()),
            ambiguous_name: false,
        },
        LicoSessionOption {
            id: "s6666666f".into(),
            name: "Unrelated-Chat".into(),
            state: Some("idle".into()),
            busy: false,
            folder: Some("/home/vincent/notes".into()),
            kind: Some("claude".into()),
            ambiguous_name: false,
        },
    ];

    let cfg = LicoSessionsConfig {
        sessions: vec!["s5555555e".into()],
        name_patterns: vec!["*Director*".into(), "*VCUE*".into()],
        folder_prefixes: vec!["/data/video".into()],
        exclude_names: vec!["Pri-VCUE-Reviewer".into()],
        allow_manual_input: true,
        ..Default::default()
    };

    let filtered = filter_lico_sessions(&live, &cfg);
    let names: Vec<&str> = filtered.iter().map(|s| s.name.as_str()).collect();
    assert_eq!(
        names,
        vec![
            "Pri-Director-Critique",
            "Render-Worker-01",
            "Exact-ID-Target"
        ],
        "expected exact ID, wildcard pattern, and path-boundary folder prefix matches with Reviewer excluded"
    );
    assert_eq!(filtered[1].folder_basename(), Some("shots"));
}

#[test]
fn r63_malformed_json_returns_non_fatal_warning_and_falls_back_cleanly() {
    let _lock = ENV_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let _env = EnvRestore::capture(&[GLOBAL_LICO_SESSIONS_ENV, "XDG_CONFIG_HOME", "HOME"]);
    let root = temp_dir("malformed");
    let ws = root.join("ws");
    fs::create_dir_all(ws.join(".lico")).expect("mkdir .lico");

    let global_cfg = root.join("global_bad.json");
    let proj_cfg = ws.join(".lico/vcue_sessions.json");
    env::set_var(GLOBAL_LICO_SESSIONS_ENV, &global_cfg);

    // Case A: valid global + malformed project -> warning + falls back to global cleanly
    fs::write(&global_cfg, r#"{ "name_patterns": ["*Video*"] }"#).expect("write global");
    fs::write(&proj_cfg, "{ not valid json").expect("write bad proj");
    let res_a = load_lico_sessions_config(&ws);
    assert!(res_a.has_config);
    assert_eq!(res_a.source_label, "global");
    assert_eq!(res_a.config.name_patterns, vec!["*Video*"]);
    assert!(
        res_a.warning.as_deref().is_some_and(|w| w.contains("Invalid JSON")),
        "expected non-fatal warning, got {:?}",
        res_a.warning
    );

    // Case B: both malformed -> warning + safe empty default (no panic!)
    fs::write(&global_cfg, "[broken").expect("write bad global");
    let res_b = load_lico_sessions_config(&ws);
    assert!(!res_b.has_config);
    assert_eq!(res_b.source_label, "none");
    assert!(res_b.config.allow_manual_input);
    assert!(res_b.warning.is_some());

    let _ = fs::remove_dir_all(&root);
}

#[test]
fn r63_real_subprocess_fake_lico_on_path_lists_and_filters_sessions() {
    let _lock = ENV_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let _env = EnvRestore::capture(&[
        "VCUE_LICO_BIN",
        "PATH",
        "HOME",
        "XDG_CONFIG_HOME",
        GLOBAL_LICO_SESSIONS_ENV,
    ]);
    let root = temp_dir("subproc_path");
    let bin_dir = root.join("bin");
    let fake_home = root.join("home");
    let ws = root.join("ws_gen09");
    fs::create_dir_all(&bin_dir).expect("mkdir bin");
    fs::create_dir_all(&fake_home).expect("mkdir home");
    fs::create_dir_all(ws.join(".lico")).expect("mkdir .lico");

    // Put fake `lico` ONLY on PATH (clear VCUE_LICO_BIN and ensure $HOME/bin/lico does not exist).
    let fake_lico = bin_dir.join("lico");
    write_exec(
        &fake_lico,
        "#!/bin/sh\n\
         if [ \"$1\" = \"session\" ] && [ \"$2\" = \"list\" ]; then\n\
           printf '[{\"generation\":1,\"seq\":1,\"session\":\"s111111100000001\",\"state\":\"idle\"},{\"generation\":1,\"seq\":2,\"session\":\"s222222200000002\",\"state\":\"busy\"},{\"generation\":1,\"seq\":3,\"session\":\"s333333300000003\",\"state\":\"idle\"}]\\n'\n\
           exit 0\n\
         fi\n\
         if [ \"$1\" = \"session\" ] && [ \"$2\" = \"show\" ]; then\n\
           case \"$3\" in\n\
             s111111100000001) printf '{\"session\":\"s111111100000001\",\"name\":\"Pri-Director-Video\",\"state\":\"idle\",\"busy\":false,\"folder\":\"/data/video/ws_gen09\",\"kind\":\"claude\"}\\n'; exit 0 ;;\n\
             s222222200000002) printf '{\"session\":\"s222222200000002\",\"name\":\"Pri-VCUE-Reviewer\",\"state\":\"busy\",\"busy\":true,\"folder\":\"/data/video/ws_gen09\",\"kind\":\"codex\"}\\n'; exit 0 ;;\n\
             s333333300000003) printf '{\"session\":\"s333333300000003\",\"name\":\"Billing-Helper\",\"state\":\"idle\",\"busy\":false,\"folder\":\"/data/ops/billing\",\"kind\":\"claude\"}\\n'; exit 0 ;;\n\
             *) echo 'unknown session' >&2; exit 2 ;;\n\
           esac\n\
         fi\n\
         exit 1\n",
    );

    let orig_path = env::var("PATH").unwrap_or_default();
    env::remove_var("VCUE_LICO_BIN");
    env::remove_var("XDG_CONFIG_HOME");
    env::remove_var(GLOBAL_LICO_SESSIONS_ENV);
    env::set_var("HOME", &fake_home);
    env::set_var("PATH", format!("{}:{orig_path}", bin_dir.display()));

    // 1. Without any config file -> exposes all 3 live sessions with helpful hint in warning
    let all_cat = list_configured_lico_sessions(&ws, Duration::from_secs(4));
    assert_eq!(all_cat.source_label, "none");
    assert!(all_cat.allow_manual_input);
    assert_eq!(all_cat.entries.len(), 3);
    assert!(
        all_cat
            .warning
            .as_deref()
            .is_some_and(|w| w.contains(".lico/vcue_sessions.json")),
        "expected no-config hint, got {:?}",
        all_cat.warning
    );

    // 2. With project `.lico/vcue_sessions.json` -> ONLY Pri-Director-Video matches
    fs::write(
        ws.join(".lico/vcue_sessions.json"),
        r#"{
            "schema": "vcue.lico_sessions/v1",
            "name_patterns": ["*Director*", "*Video*"],
            "folder_prefixes": ["/data/video"],
            "exclude_names": ["Pri-VCUE-Reviewer"],
            "allow_manual_input": true
        }"#,
    )
    .expect("write project config");

    let filt_cat = list_configured_lico_sessions(&ws, Duration::from_secs(4));
    assert_eq!(filt_cat.source_label, "project");
    assert!(filt_cat.warning.is_none());
    assert_eq!(filt_cat.entries.len(), 1);
    assert_eq!(filt_cat.entries[0].id, "s111111100000001");
    assert_eq!(filt_cat.entries[0].name, "Pri-Director-Video");
    assert_eq!(filt_cat.entries[0].state.as_deref(), Some("idle"));
    assert!(!filt_cat.entries[0].busy);
    assert_eq!(
        filt_cat.entries[0].folder.as_deref(),
        Some("/data/video/ws_gen09")
    );
    assert_eq!(filt_cat.entries[0].kind.as_deref(), Some("claude"));
    assert!(!filt_cat.entries[0].ambiguous_name);
    assert_eq!(filt_cat.entries[0].preferred_select_value(), "Pri-Director-Video");

    let _ = fs::remove_dir_all(&root);
}

#[test]
fn r63_duplicate_live_session_names_flagged_ambiguous_even_after_folder_filtering() {
    let _lock = ENV_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let _env = EnvRestore::capture(&[
        "VCUE_LICO_BIN",
        "PATH",
        "HOME",
        "XDG_CONFIG_HOME",
        GLOBAL_LICO_SESSIONS_ENV,
    ]);
    let root = temp_dir("dup_names");
    let bin_dir = root.join("bin");
    let fake_home = root.join("home");
    let ws = root.join("ws_gen09");
    fs::create_dir_all(&bin_dir).expect("mkdir bin");
    fs::create_dir_all(&fake_home).expect("mkdir home");
    fs::create_dir_all(ws.join(".lico")).expect("mkdir .lico");

    // Mirrors real-world Pri-Director-Critique duplicate-name incident:
    // s8aaaf8f888f81d1c (agy) + s6da918a00293e337 (claude)
    let fake_lico = bin_dir.join("lico");
    write_exec(
        &fake_lico,
        "#!/bin/sh\n\
         if [ \"$1\" = \"session\" ] && [ \"$2\" = \"list\" ]; then\n\
           printf '[{\"generation\":1,\"seq\":1,\"session\":\"s8aaaf8f888f81d1c\",\"state\":\"idle\"},{\"generation\":1,\"seq\":2,\"session\":\"s6da918a00293e337\",\"state\":\"idle\"}]\\n'\n\
           exit 0\n\
         fi\n\
         if [ \"$1\" = \"session\" ] && [ \"$2\" = \"show\" ]; then\n\
           case \"$3\" in\n\
             s8aaaf8f888f81d1c) printf '{\"session\":\"s8aaaf8f888f81d1c\",\"name\":\"Pri-Director-Critique\",\"state\":\"idle\",\"busy\":false,\"folder\":\"/data/other/agy\",\"kind\":\"agy\"}\\n'; exit 0 ;;\n\
             s6da918a00293e337) printf '{\"session\":\"s6da918a00293e337\",\"name\":\"Pri-Director-Critique\",\"state\":\"idle\",\"busy\":false,\"folder\":\"/data/video/ws_gen09\",\"kind\":\"claude\"}\\n'; exit 0 ;;\n\
             *) echo 'unknown session' >&2; exit 2 ;;\n\
           esac\n\
         fi\n\
         exit 1\n",
    );

    let orig_path = env::var("PATH").unwrap_or_default();
    env::remove_var("VCUE_LICO_BIN");
    env::remove_var("XDG_CONFIG_HOME");
    env::remove_var(GLOBAL_LICO_SESSIONS_ENV);
    env::set_var("HOME", &fake_home);
    env::set_var("PATH", format!("{}:{orig_path}", bin_dir.display()));

    // Filter down to only the claude folder -> only 1 entry in catalog, yet STILL ambiguous live!
    fs::write(
        ws.join(".lico/vcue_sessions.json"),
        r#"{
            "schema": "vcue.lico_sessions/v1",
            "folder_prefixes": ["/data/video"]
        }"#,
    )
    .expect("write config");

    let cat = list_configured_lico_sessions(&ws, Duration::from_secs(4));
    assert_eq!(cat.entries.len(), 1);
    let only = &cat.entries[0];
    assert_eq!(only.id, "s6da918a00293e337");
    assert!(
        only.ambiguous_name,
        "must detect duplicate live session names BEFORE filtering"
    );
    assert_eq!(only.preferred_select_value(), "s6da918a00293e337");
    assert_eq!(
        only.display_label(false),
        "Pri-Director-Critique (claude s6da918)"
    );

    let _ = fs::remove_dir_all(&root);
}
