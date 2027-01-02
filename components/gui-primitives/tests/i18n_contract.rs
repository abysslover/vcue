use std::collections::BTreeSet;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::{SystemTime, UNIX_EPOCH};
use vcue_gui_primitives::controls::{Action, FilePickerKind, TextInputTarget};
use vcue_gui_primitives::i18n::{I18n, LangPack, BUILTIN_EN_JSON, BUILTIN_KO_JSON};
use vcue_gui_primitives::prefs::{
    UserPrefs, CONFIG_DIR_ENV, MAX_RECENT_PLANS, MAX_RECENT_PROJECTS,
};

static ENV_LOCK: Mutex<()> = Mutex::new(());

struct TempDirGuard {
    path: PathBuf,
}

impl TempDirGuard {
    fn new(tag: &str) -> Self {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0);
        let dir = std::env::temp_dir().join(format!(
            "vcue_i18n_test_{}_{}_{}",
            tag,
            std::process::id(),
            nanos
        ));
        fs::create_dir_all(&dir).expect("create temp test dir");
        Self { path: dir }
    }

    fn path(&self) -> &Path {
        &self.path
    }
}

impl Drop for TempDirGuard {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.path);
    }
}

#[test]
fn english_is_default_and_korean_switches_cleanly() {
    let _guard = ENV_LOCK.lock().unwrap();
    let cfg = TempDirGuard::new("default_en");
    std::env::set_var(CONFIG_DIR_ENV, cfg.path());

    let mut i18n = I18n::new("en", &[]);
    assert_eq!(i18n.active_code(), "en");
    assert_eq!(i18n.active_label(), "EN");
    assert_eq!(i18n.available_codes(), vec!["en", "ko"]);
    assert_eq!(i18n.t("header.tab.plan"), "1. Plan");
    assert_eq!(i18n.t("welcome.card.import_plan"), "Import Plan (.md)");
    assert_eq!(i18n.t("export.final_master"), "Export Final Master [e]");

    // Unknown language code falls back to English
    let unknown = I18n::new("xx-unknown", &[]);
    assert_eq!(unknown.active_code(), "en");
    assert!(!i18n.set_language("zz"));
    assert_eq!(i18n.active_code(), "en");

    // Switch to Korean cleanly
    assert!(i18n.set_language("ko"));
    assert_eq!(i18n.active_code(), "ko");
    assert_eq!(i18n.active_label(), "한국어");
    assert_eq!(i18n.t("header.tab.plan"), "1. 기획");
    assert_eq!(i18n.t("header.diagnostics"), "진단 [d]");
    assert_eq!(i18n.t("export.final_master"), "최종 마스터 내보내기 [e]");

    // Cycle wraps cleanly between en and ko
    assert_eq!(i18n.cycle_language(), "en");
    assert_eq!(i18n.cycle_language(), "ko");
    assert_eq!(i18n.cycle_language(), "en");

    // Fallback helper tr_or never returns ugly raw key when fallback is supplied
    assert_eq!(i18n.tr_or("nonexistent.key.xyz", "Safe Fallback"), "Safe Fallback");
    assert_eq!(i18n.t("nonexistent.key.xyz"), "nonexistent.key.xyz");

    std::env::remove_var(CONFIG_DIR_ENV);
}

#[test]
fn en_and_ko_catalogs_have_exact_key_parity_and_no_middle_dot() {
    assert!(!BUILTIN_EN_JSON.contains('\u{00B7}'));
    assert!(!BUILTIN_KO_JSON.contains('\u{00B7}'));

    let en = LangPack::parse_json("en", BUILTIN_EN_JSON).expect("parse en.json");
    let ko = LangPack::parse_json("ko", BUILTIN_KO_JSON).expect("parse ko.json");

    assert_eq!(en.label, "EN");
    assert_eq!(ko.label, "한국어");
    assert!(en.len() >= 150, "expected comprehensive catalog, got {} keys", en.len());

    let en_keys: BTreeSet<&String> = en.entries().keys().collect();
    let ko_keys: BTreeSet<&String> = ko.entries().keys().collect();

    let missing_in_ko: Vec<&&String> = en_keys.difference(&ko_keys).collect();
    let extra_in_ko: Vec<&&String> = ko_keys.difference(&en_keys).collect();
    assert!(
        missing_in_ko.is_empty(),
        "keys missing in locales/ko.json: {missing_in_ko:?}"
    );
    assert!(
        extra_in_ko.is_empty(),
        "extra keys in locales/ko.json missing from locales/en.json: {extra_in_ko:?}"
    );

    for (k, v) in en.entries() {
        assert!(!v.trim().is_empty(), "empty en.json value for key '{k}'");
    }
    for (k, v) in ko.entries() {
        assert!(!v.trim().is_empty(), "empty ko.json value for key '{k}'");
    }
}

#[test]
fn external_custom_pack_loads_and_falls_back_to_english_for_missing_keys() {
    let _guard = ENV_LOCK.lock().unwrap();
    let cfg = TempDirGuard::new("ext_cfg");
    let ws = TempDirGuard::new("ext_ws");
    std::env::set_var(CONFIG_DIR_ENV, cfg.path());

    let ws_locales = ws.path().join("locales");
    fs::create_dir_all(&ws_locales).unwrap();
    fs::write(
        ws_locales.join("ja.json"),
        r#"{
            "_label": "日本語",
            "header.tab.plan": "1. 企画",
            "header.diagnostics": "診断 (D)",
            "status.language_changed": "言語を{label}に切り替えました"
        }"#,
    )
    .unwrap();
    // Corrupt JSON file must be silently ignored without panic
    fs::write(ws_locales.join("broken.json"), "{ not valid json").unwrap();

    let mut i18n = I18n::new("ja", &[ws.path()]);
    assert_eq!(i18n.active_code(), "ja");
    assert_eq!(i18n.active_label(), "日本語");
    assert_eq!(i18n.available_codes(), vec!["en", "ko", "ja"]);

    // Translated keys come from ja.json
    assert_eq!(i18n.t("header.tab.plan"), "1. 企画");
    assert_eq!(i18n.t("header.diagnostics"), "診断 (D)");

    // Untranslated keys gracefully fall back to English (en), never empty or raw key
    assert_eq!(i18n.t("header.tab.export"), "5. Export");
    assert_eq!(i18n.t("welcome.card.new_project"), "New Blank Project");
    assert_eq!(i18n.t("picker.select_folder"), "Select This Folder");

    // Template interpolation works in custom pack and in English fallback
    assert_eq!(
        i18n.tf("status.language_changed", &[("label", "日本語")]),
        "言語を日本語に切り替えました"
    );
    assert_eq!(
        i18n.tf(
            "plan.header_summary",
            &[("title", "Ep 1"), ("shots", "12"), ("tc", "01:04:00")]
        ),
        "Ep 1 | 12 shots (01:04:00)"
    );

    // Cycle includes ja
    assert_eq!(i18n.cycle_language(), "en");
    assert_eq!(i18n.cycle_language(), "ko");
    assert_eq!(i18n.cycle_language(), "ja");

    // Also verify discovery from $VCUE_CONFIG_DIR/locales/*.json and JSON escapes
    let cfg_locales = cfg.path().join("locales");
    fs::create_dir_all(&cfg_locales).unwrap();
    fs::write(
        cfg_locales.join("fr.json"),
        r#"{
            "_label": "Fran\u00e7ais",
            "header.tab.plan": "1. Plan \"FR\""
        }"#,
    )
    .unwrap();
    let i18n_fr = I18n::new("fr", &[]);
    assert_eq!(i18n_fr.active_code(), "fr");
    assert_eq!(i18n_fr.active_label(), "Français");
    assert_eq!(i18n_fr.t("header.tab.plan"), "1. Plan \"FR\"");
    assert_eq!(i18n_fr.t("header.tab.audio"), "3. Audio");

    std::env::remove_var(CONFIG_DIR_ENV);
}

#[test]
fn tf_interpolation_handles_multiple_vars_and_no_double_substitution() {
    let _guard = ENV_LOCK.lock().unwrap();
    let cfg = TempDirGuard::new("tf_cfg");
    std::env::set_var(CONFIG_DIR_ENV, cfg.path());

    let mut i18n = I18n::new("en", &[]);
    assert_eq!(
        i18n.tf("footer.summary", &[("running", "2"), ("review", "3")]),
        "2 running, 3 to review"
    );
    // Replacement value containing "{review}" must not be substituted a second time
    assert_eq!(
        i18n.tf("footer.summary", &[("running", "{review}"), ("review", "9")]),
        "{review} running, 9 to review"
    );

    assert!(i18n.set_language("ko"));
    assert_eq!(
        i18n.tf("footer.summary", &[("running", "2"), ("review", "3")]),
        "2개 생성 중, 3개 확인 필요"
    );

    std::env::remove_var(CONFIG_DIR_ENV);
}

#[test]
fn user_prefs_persist_deduplicate_and_cap_recent_under_isolated_config_dir() {
    let _guard = ENV_LOCK.lock().unwrap();
    let cfg = TempDirGuard::new("prefs_cfg");
    std::env::set_var(CONFIG_DIR_ENV, cfg.path());

    // Missing prefs file yields clean English/dark defaults
    let mut prefs = UserPrefs::load();
    assert_eq!(prefs.lang, "en");
    assert_eq!(prefs.theme, "dark");
    assert!(prefs.recent_projects.is_empty());

    prefs.lang = "ko".to_string();
    prefs.theme = "light".to_string();
    for idx in 0..10 {
        let p = PathBuf::from(format!("projects/ep_{idx:02} \"draft\""));
        prefs.record_recent(&p);
    }
    // Re-recording an older entry promotes it to front without duplicating
    prefs.record_recent(Path::new("projects/ep_05 \"draft\""));

    assert_eq!(prefs.recent_projects.len(), MAX_RECENT_PROJECTS);
    assert_eq!(prefs.recent_projects[0], "projects/ep_05 \"draft\"");
    assert_eq!(prefs.recent_projects[1], "projects/ep_09 \"draft\"");
    assert_eq!(
        prefs
            .recent_projects
            .iter()
            .filter(|p| p.as_str() == "projects/ep_05 \"draft\"")
            .count(),
        1
    );

    prefs.save().expect("save prefs.json");
    let reloaded = UserPrefs::load();
    assert_eq!(reloaded, prefs);

    // Corrupt prefs.json must degrade to defaults without panicking
    fs::write(cfg.path().join("prefs.json"), "{ corrupt").unwrap();
    assert_eq!(UserPrefs::load(), UserPrefs::default());

    std::env::remove_var(CONFIG_DIR_ENV);
}

#[test]
fn user_prefs_path_memory_roundtrip_and_legacy_backwards_compatibility() {
    let _guard = ENV_LOCK.lock().unwrap();
    let cfg = TempDirGuard::new("prefs_mem");
    std::env::set_var(CONFIG_DIR_ENV, cfg.path());

    // 1. Minimal legacy prefs.json without new path-memory fields parses cleanly
    let legacy_json = r#"{
  "lang": "ko",
  "theme": "light",
  "recent_projects": [
    "/studio/projects/ep01"
  ]
}"#;
    let legacy = UserPrefs::parse_json(legacy_json).expect("parse legacy prefs.json");
    assert_eq!(legacy.lang, "ko");
    assert_eq!(legacy.theme, "light");
    assert_eq!(legacy.recent_projects, vec!["/studio/projects/ep01"]);
    assert_eq!(legacy.last_plan_path, None);
    assert_eq!(legacy.last_plan_dir, None);
    assert_eq!(legacy.last_media_dir, None);
    assert_eq!(legacy.last_project_dir, None);
    assert!(legacy.recent_plans.is_empty());
    assert_eq!(legacy.blender_bin, None);

    // 2. Full path memory round-trip, deduplication, and 8-entry cap
    let mut prefs = UserPrefs::default();
    for idx in 0..10 {
        let p = PathBuf::from(format!("/mnt/cloud_mount/plans/ch{idx:02}_plan.md"));
        prefs.record_recent_plan(&p);
    }
    // Re-recording an earlier plan promotes it to index 0 and updates last_plan_path / last_plan_dir
    let promoted = Path::new("/mnt/cloud_mount/plans/ch03_plan.md");
    prefs.record_recent_plan(promoted);
    assert_eq!(
        prefs.last_plan_path.as_deref(),
        Some("/mnt/cloud_mount/plans/ch03_plan.md")
    );
    assert_eq!(
        prefs.last_plan_dir.as_deref(),
        Some("/mnt/cloud_mount/plans")
    );
    assert_eq!(prefs.recent_plans.len(), MAX_RECENT_PLANS);
    assert_eq!(prefs.recent_plans[0], "/mnt/cloud_mount/plans/ch03_plan.md");
    assert_eq!(prefs.recent_plans[1], "/mnt/cloud_mount/plans/ch09_plan.md");
    assert_eq!(
        prefs
            .recent_plans
            .iter()
            .filter(|p| p.as_str() == "/mnt/cloud_mount/plans/ch03_plan.md")
            .count(),
        1
    );

    prefs.record_media_dir(Path::new("/mnt/cloud_mount/media/voices \"v2\""));
    prefs.record_project_dir(Path::new("/mnt/cloud_mount/projects"));
    prefs.set_blender_bin(Some("/opt/blender/4.2/blender"));
    assert_eq!(
        prefs.last_media_dir.as_deref(),
        Some("/mnt/cloud_mount/media/voices \"v2\"")
    );
    assert_eq!(
        prefs.last_project_dir.as_deref(),
        Some("/mnt/cloud_mount/projects")
    );
    assert_eq!(
        prefs.blender_bin.as_deref(),
        Some("/opt/blender/4.2/blender")
    );

    prefs.save().expect("save full prefs.json");
    let reloaded = UserPrefs::load();
    assert_eq!(reloaded, prefs);

    // 3. Explicit null fields parse back cleanly as None
    let null_fields = UserPrefs::parse_json(
        r#"{"lang":"en","theme":"dark","recent_projects":[],"last_plan_path":null,"last_plan_dir":null,"last_media_dir":null,"last_project_dir":null,"recent_plans":[],"blender_bin":null}"#,
    )
    .expect("parse null optional fields");
    assert_eq!(null_fields, UserPrefs::default());

    std::env::remove_var(CONFIG_DIR_ENV);
}

#[test]
fn updated_controls_enums_cover_all_required_variants() {
    let picker_kinds = [
        FilePickerKind::Script,
        FilePickerKind::VoiceWav,
        FilePickerKind::VideoMp4,
        FilePickerKind::CandidateMp4,
        FilePickerKind::KeyframePng,
        FilePickerKind::PlanMarkdown,
        FilePickerKind::ProjectFolder,
        FilePickerKind::EpisodeFolder,
    ];
    assert_eq!(picker_kinds.len(), 8);

    let text_targets = [
        TextInputTarget::ActiveLineText,
        TextInputTarget::RepairInstruction,
        TextInputTarget::ShotTitle,
        TextInputTarget::ShotPrompt,
        TextInputTarget::LineSpeaker,
        TextInputTarget::CharacterName,
    ];
    assert_eq!(text_targets.len(), 6);

    let actions = [
        Action::CycleLanguage,
        Action::NewBlankProject,
        Action::OpenProjectFolder,
        Action::ImportMarkdownPlan,
        Action::ImportEpisodeFolder,
        Action::OpenRecentProject(0),
        Action::AddShot,
        Action::DeleteShot(0),
        Action::MoveShotUp(1),
        Action::MoveShotDown(0),
        Action::AdjustShotDuration(5),
        Action::AddLine,
        Action::DeleteLine(0),
        Action::AddCharacter,
        Action::ScrollShotList(1),
        Action::ScrollLineList(-1),
        Action::ScrollPicker(3),
        Action::BrowsePickerDir(0),
        Action::BrowsePickerParent,
        Action::BrowsePickerHome,
        Action::BrowsePickerWorkspace,
        Action::ConfirmPickerFolder,
        Action::NextWorkflowStep,
        Action::OpenDemoMode,
    ];
    assert_eq!(actions.len(), 24);
}

#[test]
fn object_tab_controls_and_renumbered_locales_match_contract() {
    let picker = FilePickerKind::ObjectRefPng;
    assert_eq!(picker, FilePickerKind::ObjectRefPng);

    let obj_targets = [
        TextInputTarget::ObjectName,
        TextInputTarget::ObjectNotes,
        TextInputTarget::ObjectPrompt,
    ];
    assert_eq!(obj_targets.len(), 3);

    let obj_actions = [
        Action::SelectObject(0),
        Action::ScrollObjectList(-1),
        Action::StepObject(1),
        Action::PageObject(1),
        Action::AddObject(0),
        Action::CycleObjectCategory,
        Action::SelectObjectRef(0),
        Action::OpenObjectLightbox(0, 0),
        Action::CloseObjectLightbox,
        Action::ToggleObjectLock,
        Action::ImportObjectRefImage,
        Action::CycleObjectProvider,
        Action::LinkObjectCurrentShot,
        Action::RequestObjectGeneration,
    ];
    assert_eq!(obj_actions.len(), 14);

    let en = LangPack::parse_json("en", BUILTIN_EN_JSON).expect("parse en.json");
    let ko = LangPack::parse_json("ko", BUILTIN_KO_JSON).expect("parse ko.json");
    assert_eq!(en.entries().get("header.tab.objects").map(String::as_str), Some("3. Objects"));
    assert_eq!(ko.entries().get("header.tab.objects").map(String::as_str), Some("3. 객체"));
    assert_eq!(en.entries().get("header.tab.blocking").map(String::as_str), Some("4. Blocking"));
    assert_eq!(ko.entries().get("header.tab.blocking").map(String::as_str), Some("4. 블로킹"));
    assert_eq!(en.entries().get("header.tab.web_audio").map(String::as_str), Some("5. Audio"));
    assert_eq!(ko.entries().get("header.tab.web_audio").map(String::as_str), Some("5. 오디오"));
    assert_eq!(en.entries().get("header.tab.web_video").map(String::as_str), Some("6. Video"));
    assert_eq!(ko.entries().get("header.tab.web_video").map(String::as_str), Some("6. 영상"));
    assert_eq!(en.entries().get("header.tab.web_export").map(String::as_str), Some("7. Export"));
    assert_eq!(ko.entries().get("header.tab.web_export").map(String::as_str), Some("7. 내보내기"));
    assert_eq!(en.entries().get("remarks.tab.objects").map(String::as_str), Some("Objects"));
    assert_eq!(ko.entries().get("remarks.tab.objects").map(String::as_str), Some("객체"));
    assert_eq!(en.entries().get("characters.next_objects").map(String::as_str), Some("Next: 3. Objects [j]"));
    assert_eq!(ko.entries().get("characters.next_objects").map(String::as_str), Some("다음: 3. 객체 [j]"));
    assert_eq!(en.entries().get("objects.next_blocking").map(String::as_str), Some("Next: 4. Blocking [j]"));
    assert_eq!(ko.entries().get("objects.next_blocking").map(String::as_str), Some("다음: 4. 블로킹 [j]"));
    // Legacy keys kept intact for backward compatibility.
    assert_eq!(en.entries().get("header.tab.audio").map(String::as_str), Some("3. Audio"));
    assert_eq!(en.entries().get("header.tab.video").map(String::as_str), Some("4. Video"));
    assert_eq!(en.entries().get("header.tab.export").map(String::as_str), Some("5. Export"));
    // Bracketed lowercase keyboard shortcuts on shortcut-backed buttons.
    assert_eq!(ko.entries().get("video.play").map(String::as_str), Some("재생 [space]"));
    assert_eq!(en.entries().get("video.play").map(String::as_str), Some("Play [space]"));
    assert_eq!(ko.entries().get("video.step_back").map(String::as_str), Some("-1f [←]"));
    assert_eq!(en.entries().get("video.step_fwd").map(String::as_str), Some("+1f [→]"));
    assert_eq!(ko.entries().get("video.review.jump_btn").map(String::as_str), Some("이동 [g]"));
    assert_eq!(en.entries().get("video.review.jump_btn").map(String::as_str), Some("Go [g]"));
    assert_eq!(ko.entries().get("video.expand.open_btn").map(String::as_str), Some("확대 [f]"));
    assert_eq!(en.entries().get("video.expand.exit_btn").map(String::as_str), Some("Restore [f/esc]"));
    assert_eq!(ko.entries().get("header.diag_short").map(String::as_str), Some("진단 [d]"));
    assert_eq!(en.entries().get("header.theme").map(String::as_str), Some("Theme [t]"));
}

#[test]
fn v0064_keyboard_first_actions_hints_and_tab_remark_contract() {
    let nav_actions = [
        Action::ToggleClickHints,
        Action::ToggleShortcutHelp,
        Action::CycleReviewLoopMode,
        Action::CycleReviewSpeed,
        Action::StepReviewSpeed(1),
        Action::StepShot(1),
        Action::StepLine(-1),
    ];
    assert_eq!(nav_actions.len(), 7);

    let en = LangPack::parse_json("en", BUILTIN_EN_JSON).expect("parse en.json");
    let ko = LangPack::parse_json("ko", BUILTIN_KO_JSON).expect("parse ko.json");

    // Remark bar [tab] discovery and control shortcuts
    for (pack_name, pack) in [("en", &en), ("ko", &ko)] {
        assert_eq!(
            pack.entries().get("remarks.tab_hint").map(String::as_str),
            Some("[tab]"),
            "{pack_name}: remarks.tab_hint"
        );
        let placeholder = pack.entries().get("remarks.placeholder").expect("remarks.placeholder");
        assert!(placeholder.starts_with("[tab] "), "{pack_name}: {placeholder}");
        assert!(pack.entries().get("remarks.send").unwrap().contains("[enter]"));
        assert!(pack.entries().get("remarks.drawer_btn").unwrap().contains("[b]"));
        assert!(pack.entries().get("remarks.drawer_btn_replied").unwrap().contains("[b]"));
        assert!(pack.entries().get("remarks.about.video").unwrap().contains("[a]"));
        assert!(pack.entries().get("remarks.about.voice").unwrap().contains("[a]"));
        assert!(pack.entries().get("remarks.about.music").unwrap().contains("[a]"));
        assert!(pack.entries().get("remarks.lico_picker.select_btn").unwrap().contains("[u]"));
        assert!(pack.entries().get("remarks.refresh").unwrap().contains("[r]"));
        assert!(pack.entries().get("remarks.close").unwrap().contains("[esc]"));

        // Header hints [/], shortcut help [?], and core shortcuts
        assert!(pack.entries().get("header.import_md").unwrap().contains("[i]"));
        assert!(pack.entries().get("header.open").unwrap().contains("[o]"));
        assert!(pack.entries().get("header.cancel_job").unwrap().contains("[esc]"));
        assert!(pack.entries().get("header.hints").unwrap().contains("[/]"));
        assert_eq!(
            pack.entries().get("header.shortcuts_btn").map(String::as_str),
            Some("[?]")
        );

        // Watch / video / steppers
        assert!(pack.entries().get("video.review.clear_range").unwrap().contains("[x]"));
        assert!(pack.entries().get("v0.subtitle.cinema_toggle").unwrap().contains("[h]"));
        assert!(pack.entries().get("v0.shot_chars.btn").unwrap().contains("[e]"));
        assert!(pack.entries().get("v0.shot_chars.btn_count").unwrap().contains("[e]"));
        for k in [
            "stepper.next_characters",
            "characters.next_objects",
            "objects.next_blocking",
            "stepper.next_blocking",
            "stepper.next_audio",
            "stepper.next_video",
            "stepper.next_export",
        ] {
            assert!(
                pack.entries().get(k).unwrap().contains("[j]"),
                "{pack_name}: {k} missing [j]"
            );
        }

        // Footer, click-hint banner, and shortcut help modal
        let footer = pack.entries().get("footer.shortcuts").unwrap();
        for tok in ["[tab]", "[/]", "[?]", "[space]", "[f]", "[b]", "[1-8]"] {
            assert!(footer.contains(tok), "{pack_name}: footer.shortcuts missing {tok}");
        }
        assert!(pack.entries().get("hints.banner").unwrap().contains("{typed}"));
        assert!(pack.entries().get("hints.empty").unwrap().contains("[esc]"));
        assert!(pack.entries().get("shortcut_help.title").unwrap().contains("[? / esc"));
        assert!(pack.entries().get("shortcut_help.close_btn").unwrap().contains("[esc]"));
        for k in [
            "shortcut_help.sec_remark",
            "shortcut_help.sec_hints",
            "shortcut_help.sec_global",
            "shortcut_help.sec_tab",
            "shortcut_help.hint_desc",
        ] {
            assert!(
                pack.entries().get(k).is_some_and(|v| !v.trim().is_empty()),
                "{pack_name}: missing {k}"
            );
        }
        assert!(pack.entries().get("shortcut_help.hint_desc").unwrap().contains("[/]"));
    }

    // Zero U+00B7 across both catalogs
    assert!(!BUILTIN_EN_JSON.contains('\u{00B7}'));
    assert!(!BUILTIN_KO_JSON.contains('\u{00B7}'));
}

#[test]
fn v0065_diag_hardware_advisor_locale_keys_match_contract() {
    let en = LangPack::parse_json("en", BUILTIN_EN_JSON).expect("parse en.json");
    let ko = LangPack::parse_json("ko", BUILTIN_KO_JSON).expect("parse ko.json");

    let required_keys = [
        "diag.advisor_title",
        "diag.advisor_probing",
        "diag.advisor_hw_line",
        "diag.advisor_bind_line",
        "diag.advisor_catalog_ver",
        "diag.advisor_proposals_none",
        "diag.advisor_proposals_pending",
        "diag.advisor_proposals_hint",
        "diag.advisor_none",
    ];
    for (pack_name, pack) in [("en", &en), ("ko", &ko)] {
        for key in required_keys {
            let val = pack
                .entries()
                .get(key)
                .unwrap_or_else(|| panic!("{pack_name}: missing key {key}"));
            assert!(!val.trim().is_empty(), "{pack_name}: empty value for {key}");
            assert!(!val.contains('\u{00B7}'), "{pack_name}: U+00B7 found in {key}");
        }
        let hw = pack.entries().get("diag.advisor_hw_line").unwrap();
        for tok in ["{vram}", "{source}", "{slots}", "{excluded}"] {
            assert!(hw.contains(tok), "{pack_name}: diag.advisor_hw_line missing {tok}");
        }
        let bind = pack.entries().get("diag.advisor_bind_line").unwrap();
        for tok in ["{slot}", "{still}", "{tts}"] {
            assert!(bind.contains(tok), "{pack_name}: diag.advisor_bind_line missing {tok}");
        }
        assert!(pack.entries().get("diag.advisor_catalog_ver").unwrap().contains("{ver}"));
        assert!(pack.entries().get("diag.advisor_proposals_pending").unwrap().contains("{count}"));
        let hint = pack.entries().get("diag.advisor_proposals_hint").unwrap();
        assert!(hint.contains("{ids}"), "{pack_name}: diag.advisor_proposals_hint missing {{ids}}");
        assert!(
            hint.contains("vcue catalog-update review {id}"),
            "{pack_name}: diag.advisor_proposals_hint missing CLI review hint"
        );
    }

    assert!(!BUILTIN_EN_JSON.contains('\u{00B7}'));
    assert!(!BUILTIN_KO_JSON.contains('\u{00B7}'));
}
