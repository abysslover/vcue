use std::collections::BTreeSet;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::{SystemTime, UNIX_EPOCH};
use vcue_gui_primitives::controls::{Action, FilePickerKind, TextInputTarget};
use vcue_gui_primitives::i18n::{I18n, LangPack, BUILTIN_EN_JSON, BUILTIN_KO_JSON};
use vcue_gui_primitives::prefs::{UserPrefs, CONFIG_DIR_ENV, MAX_RECENT_PROJECTS};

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
    assert_eq!(i18n.t("export.final_master"), "Export Final Master");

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
    assert_eq!(i18n.t("header.diagnostics"), "진단(D)");
    assert_eq!(i18n.t("export.final_master"), "최종 마스터 내보내기");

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
