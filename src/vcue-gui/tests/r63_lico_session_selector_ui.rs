//! R63 (`v0.0.52`, Card #25 option `a`) GUI regression tests:
//! - Non-blocking popup toggle + async session list refresh via fake `lico` on `PATH`
//! - Configured video sessions shown; non-matching/excluded sessions filtered out
//! - Clicking/selecting a session persists `remarks.lico_session`, triggers async verification, and closes popup
//! - Manual input fallback works (`FocusLicoManualInput`) and respects `allow_manual_input: false`
//! - `Esc` (`Action::CancelActive`) closes the session picker popup cleanly
//! - Offscreen `render_to_buffer` at `1280x720` & `700x460` (`ko` & `en`) verifies non-clipped
//!   popup bounds and clickable session option hit targets!

use std::env;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Mutex;
use std::time::{Duration, Instant};
use vcue_core::{
    create_gen09_sample_project, get_remarks_lico_session, GLOBAL_LICO_SESSIONS_ENV,
};
use vcue_gui::{render_to_buffer, WorkbenchState};
use vcue_gui_primitives::controls::{Action, Controls, TextInputTarget};

static SEQ: AtomicU64 = AtomicU64::new(1);
static ENV_LOCK: Mutex<()> = Mutex::new(());

fn temp_dir(tag: &str) -> PathBuf {
    let n = SEQ.fetch_add(1, Ordering::Relaxed);
    let base = env::var_os("TMPDIR")
        .map(PathBuf::from)
        .unwrap_or_else(env::temp_dir);
    let d = base.join(format!("vcue_r63_gui_{tag}_{}_{n}", std::process::id()));
    let _ = fs::remove_dir_all(&d);
    fs::create_dir_all(&d).expect("mkdir");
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
    fs::write(path, body).expect("write mock");
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mut perms = fs::metadata(path).expect("meta").permissions();
        perms.set_mode(0o755);
        fs::set_permissions(path, perms).expect("chmod");
    }
}

#[test]
fn r63_gui_lico_session_picker_async_select_manual_fallback_esc_and_geometry() {
    let _lock = ENV_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let _env = EnvRestore::capture(&[
        "VCUE_LICO_BIN",
        "PATH",
        "HOME",
        "XDG_CONFIG_HOME",
        GLOBAL_LICO_SESSIONS_ENV,
    ]);
    let root = temp_dir("picker_e2e");
    let bin_dir = root.join("bin");
    let fake_home = root.join("home");
    let ws = root.join("ws_gen09");
    fs::create_dir_all(&bin_dir).expect("mkdir bin");
    fs::create_dir_all(&fake_home).expect("mkdir home");
    create_gen09_sample_project(&ws).expect("sample");
    fs::create_dir_all(ws.join(".lico")).expect("mkdir .lico");

    // Project config filters strictly to video-related sessions and excludes Reviewer.
    fs::write(
        ws.join(".lico/vcue_sessions.json"),
        r#"{
            "schema": "vcue.lico_sessions/v1",
            "name_patterns": ["*Director*", "*Video*"],
            "exclude_names": ["Pri-VCUE-Reviewer"],
            "allow_manual_input": true
        }"#,
    )
    .expect("write project config");

    // Realistic fake `lico` on PATH with 220ms delay on `session list` to prove UI never blocks.
    let fake_lico = bin_dir.join("lico");
    write_exec(
        &fake_lico,
        "#!/bin/sh\n\
         if [ \"$1\" = \"session\" ] && [ \"$2\" = \"list\" ]; then\n\
           sleep 0.22\n\
           printf '[{\"generation\":1,\"seq\":1,\"session\":\"s1111111aaaaaaaa\",\"state\":\"idle\"},{\"generation\":1,\"seq\":2,\"session\":\"s2222222bbbbbbbb\",\"state\":\"busy\"},{\"generation\":1,\"seq\":3,\"session\":\"s3333333cccccccc\",\"state\":\"idle\"},{\"generation\":1,\"seq\":4,\"session\":\"s4444444dddddddd\",\"state\":\"idle\"}]\\n'\n\
           exit 0\n\
         fi\n\
         if [ \"$1\" = \"session\" ] && [ \"$2\" = \"show\" ]; then\n\
           case \"$3\" in\n\
             s1111111aaaaaaaa) printf '{\"session\":\"s1111111aaaaaaaa\",\"name\":\"Pri-Director-Critique\",\"state\":\"idle\",\"busy\":false,\"folder\":\"/data/studio/ws_gen09\",\"kind\":\"claude\"}\\n'; exit 0 ;;\n\
             s2222222bbbbbbbb) printf '{\"session\":\"s2222222bbbbbbbb\",\"name\":\"Shot-Video-Gen\",\"state\":\"busy\",\"busy\":true,\"folder\":\"/data/studio/ep09_video\",\"kind\":\"codex\"}\\n'; exit 0 ;;\n\
             s3333333cccccccc) printf '{\"session\":\"s3333333cccccccc\",\"name\":\"Pri-VCUE-Reviewer\",\"state\":\"idle\",\"busy\":false,\"folder\":\"/data/studio/ws_gen09\",\"kind\":\"claude\"}\\n'; exit 0 ;;\n\
             s4444444dddddddd) printf '{\"session\":\"s4444444dddddddd\",\"name\":\"General-Ops-Bot\",\"state\":\"idle\",\"busy\":false,\"folder\":\"/data/ops\",\"kind\":\"claude\"}\\n'; exit 0 ;;\n\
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

    let mut s = WorkbenchState::load_workspace_with_lang(Some(&ws), Some("ko"));
    s.use_null_audio_backend();

    // 1. Toggle popup -> returns immediately (< 80ms), worker runs off UI thread!
    let t0 = Instant::now();
    s.apply_action(Action::ToggleLicoSessionPicker);
    assert!(
        t0.elapsed() < Duration::from_millis(80),
        "ToggleLicoSessionPicker must not block UI thread (took {:?})",
        t0.elapsed()
    );
    assert!(s.remarks.show_lico_picker);
    assert!(s.remarks.lico_sessions_loading);
    assert!(s.has_pending_async_ui());

    s.wait_for_background_jobs();
    assert!(!s.remarks.lico_sessions_loading);
    let catalog = s
        .remarks
        .lico_sessions_catalog
        .as_ref()
        .expect("catalog populated");
    let names: Vec<&str> = catalog.entries.iter().map(|e| e.name.as_str()).collect();
    assert_eq!(names, vec!["Pri-Director-Critique", "Shot-Video-Gen"]);
    assert!(
        !names.contains(&"Pri-VCUE-Reviewer") && !names.contains(&"General-Ops-Bot"),
        "non-matching & excluded sessions must not appear"
    );

    // 2. Render offscreen at 1280x720 and 700x460 in both KO and EN and verify hit targets & bounds!
    let mut fs_sys = cosmic_text::FontSystem::new();
    let mut swash = cosmic_text::SwashCache::new();
    for lang in ["ko", "en"] {
        assert!(s.i18n.set_language(lang));
        for (w, h) in [(1280usize, 720usize), (700usize, 460usize)] {
            let mut buf = vec![0u32; w * h];
            let mut controls = Controls::default();
            render_to_buffer(&s, &mut controls, &mut fs_sys, &mut swash, &mut buf, w, h);

            let remarks_bar_y0 = (h - 34) as f32 - 36.0 - 4.0;
            let director_hit = controls
                .hits
                .iter()
                .find(|hb| hb.action == Action::SelectLicoSessionOption("Pri-Director-Critique".into()))
                .unwrap_or_else(|| {
                    panic!("missing SelectLicoSessionOption('Pri-Director-Critique') at {w}x{h} ({lang})")
                });
            let video_hit = controls
                .hits
                .iter()
                .find(|hb| hb.action == Action::SelectLicoSessionOption("Shot-Video-Gen".into()))
                .unwrap_or_else(|| {
                    panic!("missing SelectLicoSessionOption('Shot-Video-Gen') at {w}x{h} ({lang})")
                });
            for hit in [director_hit, video_hit] {
                assert!(
                    hit.rect[0] >= 0.0
                        && hit.rect[1] >= 0.0
                        && hit.rect[2] <= w as f32
                        && hit.rect[3] <= remarks_bar_y0,
                    "session option hit rect {:?} clipped or overlapped remarks bar at {w}x{h} ({lang})",
                    hit.rect
                );
                let cx = (hit.rect[0] + hit.rect[2]) * 0.5;
                let cy = (hit.rect[1] + hit.rect[3]) * 0.5;
                assert_eq!(
                    controls.hit_at(cx, cy),
                    Some(hit.action.clone()),
                    "clicking center of session row must resolve to SelectLicoSessionOption at {w}x{h} ({lang})"
                );
            }
            assert!(
                controls.hits.iter().any(|hb| hb.action == Action::RefreshLicoSessions),
                "missing RefreshLicoSessions button at {w}x{h} ({lang})"
            );
            assert!(
                controls.hits.iter().any(|hb| hb.action == Action::CloseLicoSessionPicker),
                "missing CloseLicoSessionPicker button at {w}x{h} ({lang})"
            );
            assert!(
                controls.hits.iter().any(|hb| hb.action == Action::FocusLicoManualInput),
                "missing FocusLicoManualInput button at {w}x{h} ({lang})"
            );
        }
    }

    // 3. Click/select a configured video session -> updates immediately, persists, verifies, closes!
    s.apply_action(Action::SelectLicoSessionOption("Shot-Video-Gen".to_string()));
    assert!(!s.remarks.show_lico_picker, "selecting session must close popup");
    assert_eq!(s.remarks.lico_session.as_deref(), Some("Shot-Video-Gen"));
    s.wait_for_background_jobs();
    assert_eq!(s.remarks.lico_session.as_deref(), Some("Shot-Video-Gen"));
    assert_eq!(
        get_remarks_lico_session(&ws).expect("disk").as_deref(),
        Some("Shot-Video-Gen")
    );

    // 4. Esc (`Action::CancelActive`) closes open popup cleanly
    s.apply_action(Action::ToggleLicoSessionPicker);
    assert!(s.remarks.show_lico_picker);
    s.apply_action(Action::CancelActive);
    assert!(!s.remarks.show_lico_picker, "Esc must close session picker popup");

    // 5. Manual input fallback via FocusLicoManualInput works seamlessly
    s.apply_action(Action::ToggleLicoSessionPicker);
    s.wait_for_background_jobs();
    s.apply_action(Action::FocusLicoManualInput);
    assert!(!s.remarks.show_lico_picker);
    assert_eq!(s.focused_text_input, Some(TextInputTarget::LicoSessionInput));
    s.remarks.lico_session_input = "Pri-Director-Critique".to_string();
    s.apply_action(Action::BlurTextInput);
    s.wait_for_background_jobs();
    assert_eq!(
        s.remarks.lico_session.as_deref(),
        Some("Pri-Director-Critique")
    );
    assert_eq!(
        get_remarks_lico_session(&ws).expect("disk").as_deref(),
        Some("Pri-Director-Critique")
    );

    // 6. When config sets `allow_manual_input: false`, manual input button is hidden!
    fs::write(
        ws.join(".lico/vcue_sessions.json"),
        r#"{
            "schema": "vcue.lico_sessions/v1",
            "name_patterns": ["*Director*"],
            "allow_manual_input": false
        }"#,
    )
    .expect("write disallow manual");
    s.apply_action(Action::ToggleLicoSessionPicker);
    s.wait_for_background_jobs();
    let mut buf = vec![0u32; 1280 * 720];
    let mut controls = Controls::default();
    render_to_buffer(&s, &mut controls, &mut fs_sys, &mut swash, &mut buf, 1280, 720);
    assert!(
        !controls.hits.iter().any(|hb| hb.action == Action::FocusLicoManualInput),
        "manual input button must be hidden when allow_manual_input is false"
    );

    let _ = fs::remove_dir_all(&root);
}

#[test]
fn r63_gui_duplicate_session_names_display_kind_and_id_and_store_unambiguous_id() {
    let _lock = ENV_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let _env = EnvRestore::capture(&[
        "VCUE_LICO_BIN",
        "PATH",
        "HOME",
        "XDG_CONFIG_HOME",
        GLOBAL_LICO_SESSIONS_ENV,
    ]);
    let root = temp_dir("dup_name_gui");
    let bin_dir = root.join("bin");
    let fake_home = root.join("home");
    let ws = root.join("ws_gen09");
    fs::create_dir_all(&bin_dir).expect("mkdir bin");
    fs::create_dir_all(&fake_home).expect("mkdir home");
    create_gen09_sample_project(&ws).expect("sample");
    fs::create_dir_all(ws.join(".lico")).expect("mkdir .lico");

    fs::write(
        ws.join(".lico/vcue_sessions.json"),
        r#"{
            "schema": "vcue.lico_sessions/v1",
            "name_patterns": ["*Director*"]
        }"#,
    )
    .expect("write config");

    // Two live sessions both named "Pri-Director-Critique" (agy vs claude)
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
             s8aaaf8f888f81d1c) printf '{\"session\":\"s8aaaf8f888f81d1c\",\"name\":\"Pri-Director-Critique\",\"state\":\"idle\",\"busy\":false,\"folder\":\"/data/studio/ws_gen09\",\"kind\":\"agy\"}\\n'; exit 0 ;;\n\
             s6da918a00293e337) printf '{\"session\":\"s6da918a00293e337\",\"name\":\"Pri-Director-Critique\",\"state\":\"idle\",\"busy\":false,\"folder\":\"/data/studio/ws_gen09\",\"kind\":\"claude\"}\\n'; exit 0 ;;\n\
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

    let mut s = WorkbenchState::load_workspace_with_lang(Some(&ws), Some("ko"));
    s.use_null_audio_backend();
    s.apply_action(Action::ToggleLicoSessionPicker);
    s.wait_for_background_jobs();

    let cat = s
        .remarks
        .lico_sessions_catalog
        .as_ref()
        .expect("catalog loaded");
    assert_eq!(cat.entries.len(), 2);
    assert!(cat.entries.iter().all(|e| e.ambiguous_name));
    assert_eq!(
        cat.entries[0].display_label(false),
        "Pri-Director-Critique (agy s8aaaf8)"
    );
    assert_eq!(
        cat.entries[1].display_label(false),
        "Pri-Director-Critique (claude s6da918)"
    );

    // Offscreen render must emit DISTINCT unambiguous session-ID hit targets (NOT ambiguous name!)
    let mut fs_sys = cosmic_text::FontSystem::new();
    let mut swash = cosmic_text::SwashCache::new();
    let mut buf = vec![0u32; 1280 * 720];
    let mut controls = Controls::default();
    render_to_buffer(&s, &mut controls, &mut fs_sys, &mut swash, &mut buf, 1280, 720);

    let agy_hit = controls
        .hits
        .iter()
        .find(|hb| hb.action == Action::SelectLicoSessionOption("s8aaaf8f888f81d1c".into()))
        .expect("duplicate-name agy row must emit full session ID")
        .rect;
    let claude_hit = controls
        .hits
        .iter()
        .find(|hb| hb.action == Action::SelectLicoSessionOption("s6da918a00293e337".into()))
        .expect("duplicate-name claude row must emit full session ID")
        .rect;
    assert!(
        !controls
            .hits
            .iter()
            .any(|hb| hb.action == Action::SelectLicoSessionOption("Pri-Director-Critique".into())),
        "ambiguous name must NOT be emitted as SelectLicoSessionOption target"
    );
    assert_ne!(agy_hit, claude_hit);

    // Click the claude session row center -> saves unambiguous ID & passes verify without Ambiguous error!
    let cx = (claude_hit[0] + claude_hit[2]) * 0.5;
    let cy = (claude_hit[1] + claude_hit[3]) * 0.5;
    let act = controls.hit_at(cx, cy).expect("hit claude row");
    assert_eq!(
        act,
        Action::SelectLicoSessionOption("s6da918a00293e337".into())
    );
    s.apply_action(act);
    s.wait_for_background_jobs();
    assert!(!s.remarks.show_lico_picker);
    assert!(!s.remarks.lico_session_error);
    assert_eq!(s.remarks.lico_session.as_deref(), Some("s6da918a00293e337"));
    assert_eq!(
        get_remarks_lico_session(&ws).expect("disk").as_deref(),
        Some("s6da918a00293e337")
    );

    let _ = fs::remove_dir_all(&root);
}
