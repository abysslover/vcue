//! End-to-end UX verification for English-first + Lico-style language packs,
//! welcoming Start Screen, zero-CLI Genesis Chapter 9 v3.1 Markdown plan import,
//! full Shot/Line/Character CRUD + Undo/Redo, and folder-navigable File & Folder Browser.

use std::fs;
use std::path::PathBuf;
use std::sync::{Mutex, MutexGuard};
use std::time::{SystemTime, UNIX_EPOCH};
use vcue_core::validate_chapter_line_timings;
use vcue_gui::{render_frame_to_png, WorkbenchState as S, WorkbenchTab};
use vcue_gui_primitives::controls::{Action as A, FilePickerKind as K, TextInputTarget as T};
use vcue_gui_primitives::prefs::CONFIG_DIR_ENV;
use vcue_model::{ProjectHistoryV4, QualityTier, HISTORY_V4_FILENAME, PROJECT_V4_FILENAME};

static E2E_SERIAL: Mutex<()> = Mutex::new(());

fn serial_guard() -> MutexGuard<'static, ()> {
    E2E_SERIAL.lock().unwrap_or_else(|e| e.into_inner())
}

fn temp_dir(tag: &str) -> PathBuf {
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    let base = std::env::var("TMPDIR")
        .map(PathBuf::from)
        .unwrap_or_else(|_| std::env::temp_dir());
    let dir = base.join(format!("vcue_gen9_e2e_{tag}_{}_{}", std::process::id(), nanos));
    fs::create_dir_all(&dir).expect("create temp dir");
    dir
}

const GEN09_V31_PLAN: &str = r#"# EP. Genesis Chapter 9 — Rainbow Covenant in the Clouds (v3.1)

- **Target Runtime**: 3m 40s (220s) / `ACT 1 ~ ACT 5`

## 2. Characters

| 캐릭터 | 드라이브 정본 ID / Ref # | 로컬 SSOT / 얼굴 마스터 | 창 9장 구간별 화면 연령 아크 | Era 1 복식 | 고정 음성 |
|---|---|---|---|---|---|
| **노아 (주연)** | `chr_era1_noah` / `Ref #01` | `noah` | 33세 → 950세 | 오트밀 갈색 생삼베 겉옷 | 저음 남성 |
| **셈 (주연)** | `chr_era1_shem` / `Ref #02` | `shem` | 20대 후반 → 60대 | 크림 생삼베 겉옷 | 중저음 남성 |
| **야벳 (조연)** | `chr_era1_japheth` / `Ref #01-J` | `japheth` | 20대 후반 → 30대 | 황토색 생삼베 겉옷 | 차분한 남성 |
| **함 (조연)** | `chr_era1_ham` / `Ref #01-H` | `ham` | 20대 후반 → 30대 | 숯갈색 생삼베 겉옷 | 들뜬 남성 |
| **하나님 음성** | — / `Ref #DIV-01` | `god` (`aniconic`) | 비시각화 | — | 장엄 음성 |
| **내레이션** | — / `Ref #NAR-01` | `narrator` | — | — | 해설 |

## 3. Visual Prompts

### 핵심 4컷 영문 프롬프트

- **ACT 2 (★ CLIMAX / Rainbow Covenant)**:
  `Wide majestic shot over an ancient mountain valley after rain with a luminous full rainbow above a field-stone altar.`

- **ACT 4 (Covering Love)**:
  `Warm dusk medium shot outside a timber shelter beside hillside grapevines. Shem and Japheth walk backward carrying a coarse hemp cloak.`

## 4. ACT 기반 타임라인

| ACT / 타임라인 | 원문 절 | 씬 구성 및 연출 | 외모 단계 | BGM |
|---|---|---|---|---|
| **ACT 1. New Earth Blessing** (`0:00~0:45`, 45초) | 창 9:1–7 | 제단 옆 푸른 대지와 경건히 서 있는 노아와 셈 | 노아 33세 | 잔잔한 현악 |
| **ACT 2. ★ CLIMAX — Rainbow Covenant** (`0:45~1:45`, 60초) | 창 9:8–17 | 먹구름 뒤 BGM 정적, 하나님 직접 음성과 거대한 무지개 | 노아 33세 | 정적 후 절정 |
| **ACT 3. Vineyard and Vulnerability** (`1:45~2:20`, 35초) | 창 9:18–22 | 포도덩굴을 가꾸는 노아, 토기 술잔과 그림자, 밖으로 나온 함 | 노아 33세 | 저음 현악 |
| **ACT 4. Walking Backward in Love** (`2:20~3:05`, 45초) | 창 9:23 | 마직 겉옷을 메고 얼굴을 돌린 채 뒷걸음질치는 셈과 야벳 | 셈/야벳 30대 | 따뜻한 화음 |
| **ACT 5. Blessing and Twilight at 950** (`3:05~3:40`, 35초) | 창 9:24–29 | 깨어난 노아의 선포와 축복, 350년 후 950세 임종과 황혼 | 백발 | 여운 |

## 5. 발화 구분 대본

### ACT 1 (`0:00~0:45`)
**[하나님 직접 음성 / Ref #DIV-01]**
- **KR**: "생육하고 번성하여 땅에 충만하라."
- **EN (WEB)**: "Be fruitful, and multiply, and replenish the earth."

### ACT 2 — ★ CLIMAX (`0:45~1:45`)
**[하나님 직접 음성 / Ref #DIV-01]**
- **KR**: "내가 내 무지개를 구름 속에 두었나니, 이것이 나의 세상과의 언약의 증거니라."
- **EN (WEB)**: "I have set my rainbow in the cloud, and it will be a sign of a covenant."

**[인물 대화]**
- **노아 (`Ref #01`, 33세)**: "셈아, 저 구름 사이의 무지개를 잊지 말아라."
  - **EN (WEB)**: "Shem, never forget that rainbow in the clouds."

### ACT 3 (`1:45~2:20`)
**[내레이션 / Ref #NAR-01]**
- **KR**: "노아가 농업을 시작하여 포도나무를 심었더니..."
- **EN (WEB)**: "Noah began to be a farmer, and planted a vineyard."

### ACT 4 (`2:20~3:05`)
**[인물 대화]**
- **셈 (`Ref #02`, 30대)**: "야벳, 이 옷을 함께 드세."
  - **EN (WEB)**: "Japheth, lift this garment with me."
- **야벳 (`Ref #01-J`, 30대)**: "얼굴을 돌리고 뒷걸음으로 들어갑시다."
  - **EN (WEB)**: "Let us turn our faces away and walk backward."

### ACT 5 (`3:05~3:40`)
**[노아 선포 (`Ref #01`)]**
- **KR**: "셈의 하나님 여호와를 찬송하리로다."
- **EN (WEB)**: "Blessed be Yahweh, the God of Shem."

**[내레이션 / Ref #NAR-01]**
- **KR**: "홍수 후에 노아가 삼백 오십년을 지내었고 향년이 구백 오십세에 죽었더라."
- **EN (WEB)**: "Noah lived three hundred fifty years after the flood."
"#;

#[test]
fn welcome_screen_english_default_and_language_pack_cycle() {
    let _g = serial_guard();
    let root = temp_dir("welcome_i18n");
    let cfg = temp_dir("welcome_cfg");
    std::env::set_var(CONFIG_DIR_ENV, &cfg);

    let mut s = S::load_workspace(Some(&root));
    assert_eq!(s.i18n.active_code(), "en");
    assert_eq!(s.i18n.active_label(), "EN");
    assert!(s.missing_project);
    assert!(!s.project_loaded);
    assert!(s.load_errors.is_empty(), "empty dir must open Start Screen with zero load_errors");

    // Offscreen render Start Screen in English at 1280x720 under 100 MiB RSS
    let png_en = root.join("welcome_en.png");
    let rep_en = render_frame_to_png(&mut s, 1280, 720, &png_en).expect("render welcome EN");
    assert!(png_en.is_file());
    assert!(rep_en.rss_mib <= 100.0);

    // Cycle language to Korean -> persists to UserPrefs
    assert_eq!(
        s.localize_impact_reason("대사 음성 누락: line_01"),
        "Missing dialogue audio: line_01"
    );
    s.prefs.recent_projects.push(
        root.join("nonexistent_vcue_deleted_dir_xyz")
            .display()
            .to_string(),
    );
    assert!(
        s.valid_recent_projects().is_empty(),
        "deleted recent project paths must be filtered out"
    );

    s.apply_action(A::CycleLanguage);
    assert_eq!(
        s.localize_impact_reason("대사 음성 누락: line_01"),
        "대사 음성 누락: line_01"
    );
    assert_eq!(s.i18n.active_code(), "ko");
    assert_eq!(s.i18n.active_label(), "한국어");
    assert_eq!(s.prefs.lang, "ko");
    let png_ko = root.join("welcome_ko.png");
    let rep_ko = render_frame_to_png(&mut s, 1366, 840, &png_ko).expect("render welcome KO");
    assert!(png_ko.is_file());
    assert!(rep_ko.rss_mib <= 100.0);

    // Reload picks up saved Korean preference, while explicit CLI override wins
    let reloaded_ko = S::load_workspace(Some(&root));
    assert_eq!(reloaded_ko.i18n.active_code(), "ko");
    let override_en = S::load_workspace_with_lang(Some(&root), Some("en"));
    assert_eq!(override_en.i18n.active_code(), "en");

    // Cycle back to EN
    s.apply_action(A::CycleLanguage);
    assert_eq!(s.i18n.active_code(), "en");

    // Open Demo Mode live from Start Screen
    s.apply_action(A::OpenDemoMode);
    assert!(s.is_demo);
    assert!(!s.missing_project);
    assert!(s.project_loaded);
    assert!(!s.project.shots.is_empty());

    std::env::remove_var(CONFIG_DIR_ENV);
    let _ = fs::remove_dir_all(&root);
    let _ = fs::remove_dir_all(&cfg);
}

#[test]
fn genesis9_one_click_markdown_import_and_full_5tab_render() {
    let _g = serial_guard();
    let root = temp_dir("gen9_import");
    let cfg = temp_dir("gen9_cfg");
    std::env::set_var(CONFIG_DIR_ENV, &cfg);

    let plan_path = root.join("gen_ch09_video_plan_v3_1.md");
    fs::write(&plan_path, GEN09_V31_PLAN).expect("write gen9 plan");

    let mut s = S::load_workspace(Some(&root));
    s.use_null_audio_backend();
    assert!(s.missing_project);

    // Click Import Plan (.md) -> pick gen_ch09_video_plan_v3_1.md from built-in browser
    s.apply_action(A::ImportMarkdownPlan);
    let fp = s.file_picker.as_ref().expect("plan picker opened");
    assert_eq!(fp.kind, K::PlanMarkdown);
    let idx = fp
        .entries
        .iter()
        .position(|p| p.ends_with("gen_ch09_video_plan_v3_1.md"))
        .expect("gen9 md file found in picker");
    s.apply_action(A::PickBrowserFile(idx));

    assert!(!s.missing_project);
    assert!(s.project_loaded);
    assert!(s.load_errors.is_empty());
    assert!(s.workspace_dir.join(PROJECT_V4_FILENAME).is_file());

    // Verify exact Genesis Chapter 9 structure
    let durs: Vec<u32> = s.ordered_shots().iter().map(|sh| sh.duration_frames).collect();
    assert_eq!(durs, vec![1080, 1440, 840, 1080, 840]);
    assert_eq!(s.ordered_shots()[1].quality_tier, QualityTier::Highlight);
    assert_eq!(s.project.sheets.len(), 4);
    assert!(s
        .project
        .sheets
        .iter()
        .all(|sh| sh.views.iter_named().count() == 0));
    assert_eq!(s.project.lines.len(), 8);
    assert!(s.project.unassigned_line_ids().is_empty());
    assert!(validate_chapter_line_timings(&s.workspace_dir, &s.project).is_empty());

    // Recorded in recent projects and re-openable via Action::OpenRecentProject(0)
    assert!(!s.prefs.recent_projects.is_empty());
    let imported_dir = s.workspace_dir.clone();

    // Step through all 5 tabs with NextWorkflowStep and render at 1280x720
    for expected_tab in WorkbenchTab::ALL {
        assert_eq!(s.active_tab, expected_tab);
        let out_png = root.join(format!("gen9_tab_{}.png", expected_tab as usize));
        let rep = render_frame_to_png(&mut s, 1280, 720, &out_png).expect("render tab");
        assert!(rep.rss_mib <= 100.0);
        if expected_tab != WorkbenchTab::Export {
            s.apply_action(A::NextWorkflowStep);
        }
    }

    // Open fresh empty dir -> click Recent Project 0 -> opens imported Genesis 9 project live!
    let empty2 = temp_dir("gen9_recent");
    let mut s2 = S::load_workspace(Some(&empty2));
    assert!(s2.missing_project);
    assert!(!s2.prefs.recent_projects.is_empty());
    s2.apply_action(A::OpenRecentProject(0));
    assert!(s2.project_loaded);
    assert_eq!(s2.workspace_dir, imported_dir);
    assert_eq!(s2.project.shots.len(), 5);
    assert_eq!(s2.project.lines.len(), 8);

    std::env::remove_var(CONFIG_DIR_ENV);
    let _ = fs::remove_dir_all(&root);
    let _ = fs::remove_dir_all(&empty2);
    let _ = fs::remove_dir_all(&cfg);
}

#[test]
fn full_shot_line_character_crud_inline_edit_and_undo_redo() {
    let _g = serial_guard();
    let root = temp_dir("crud_e2e");

    let mut s = S::load_workspace(Some(&root));
    s.use_null_audio_backend();
    assert!(s.missing_project);

    // 1. New Blank Project -> 1 starter shot + 1 starter line ready to edit
    s.apply_action(A::NewBlankProject);
    assert!(s.project_loaded);
    assert!(!s.missing_project);
    assert_eq!(s.project.shots.len(), 1);
    assert_eq!(s.project.lines.len(), 1);
    assert_eq!(s.project.shots[0].lines.len(), 1);

    // 2. Shot CRUD: Add, Edit Title & Prompt, Adjust Duration, Move Up/Down, Delete + Undo/Redo
    s.apply_action(A::AddShot);
    assert_eq!(s.project.shots.len(), 2);
    assert_eq!(s.selected_shot, 1);

    s.apply_action(A::FocusTextInput(T::ShotTitle));
    s.apply_action(A::CommitText(" - Climax".into()));
    s.apply_action(A::BlurTextInput);
    assert!(s.current_shot().unwrap().title.ends_with(" - Climax"));

    s.apply_action(A::FocusTextInput(T::ShotPrompt));
    s.apply_action(A::CommitText("Rainbow above altar".into()));
    s.apply_action(A::BlurTextInput);
    assert_eq!(s.current_shot().unwrap().direction, "Rainbow above altar");

    let dur_before = s.current_shot().unwrap().duration_frames;
    s.apply_action(A::AdjustShotDuration(120));
    assert_eq!(s.current_shot().unwrap().duration_frames, dur_before + 120);

    let shot2_id = s.current_shot().unwrap().id.clone();
    s.apply_action(A::MoveShotUp(1));
    assert_eq!(s.project.chapter.shot_ids[0], shot2_id);
    assert_eq!(s.selected_shot, 0);

    s.apply_action(A::MoveShotDown(0));
    assert_eq!(s.project.chapter.shot_ids[1], shot2_id);
    assert_eq!(s.selected_shot, 1);

    s.apply_action(A::DeleteShot(1));
    assert_eq!(s.project.shots.len(), 1);

    // Undo restores deleted shot cleanly!
    s.apply_action(A::Undo);
    assert_eq!(s.project.shots.len(), 2);
    assert_eq!(s.project.chapter.shot_ids[1], shot2_id);

    // 3. Line CRUD + Speaker & Dialogue inline edit + Undo
    s.apply_action(A::AddLine);
    assert_eq!(s.project.lines.len(), 2);
    assert_eq!(s.selected_line, 1);
    s.apply_action(A::FocusTextInput(T::LineSpeaker));
    s.apply_action(A::CommitText(" Noah".into()));
    s.apply_action(A::BlurTextInput);
    assert!(s.project.lines[1].speaker.ends_with(" Noah"));

    s.apply_action(A::FocusTextInput(T::ActiveLineText));
    s.apply_action(A::CommitText("Never forget the rainbow.".into()));
    s.apply_action(A::BlurTextInput);
    assert_eq!(s.project.lines[1].text, "Never forget the rainbow.");

    s.apply_action(A::DeleteLine(1));
    assert_eq!(s.project.lines.len(), 1);
    s.apply_action(A::Undo);
    assert_eq!(s.project.lines.len(), 2);

    // 4. Character CRUD + CharacterName edit + Undo
    s.apply_action(A::AddCharacter);
    assert_eq!(s.project.sheets.len(), 1);
    s.apply_action(A::FocusTextInput(T::CharacterName));
    s.apply_action(A::CommitText(" Elder".into()));
    s.apply_action(A::BlurTextInput);
    assert!(s.project.sheets[0].character_id.ends_with(" Elder"));

    s.apply_action(A::Undo);
    assert!(!s.project.sheets[0].character_id.ends_with(" Elder"));
    s.apply_action(A::Redo);
    assert!(s.project.sheets[0].character_id.ends_with(" Elder"));

    // Scroll actions clamp safely
    s.apply_action(A::ScrollShotList(10));
    s.apply_action(A::ScrollShotList(-10));
    assert_eq!(s.shot_scroll, 0);
    s.apply_action(A::ScrollLineList(10));
    s.apply_action(A::ScrollLineList(-10));
    assert_eq!(s.line_scroll, 0);

    let _ = fs::remove_dir_all(&root);
}

#[test]
fn folder_navigable_file_and_project_browser() {
    let _g = serial_guard();
    let root = temp_dir("picker_nav");
    let cfg = temp_dir("picker_nav_cfg");
    std::env::set_var(CONFIG_DIR_ENV, &cfg);
    let sub_plans = root.join("my_plans");
    let sub_proj = root.join("existing_proj");
    fs::create_dir_all(&sub_plans).expect("create sub_plans");
    fs::write(sub_plans.join("gen9_nested.md"), GEN09_V31_PLAN).expect("write nested md");
    vcue_core::create_blank_v4_project(&sub_proj, "Existing Project").expect("seed existing proj");

    let mut s = S::load_workspace(Some(&root));
    s.use_null_audio_backend();
    assert!(s.missing_project);

    // 1. Open ProjectFolder picker -> navigate into existing_proj -> ConfirmPickerFolder
    s.apply_action(A::OpenProjectFolder);
    let fp = s.file_picker.as_ref().expect("project folder picker");
    assert_eq!(fp.kind, K::ProjectFolder);
    let dir_idx = fp
        .dirs
        .iter()
        .position(|d| d.ends_with("existing_proj"))
        .expect("existing_proj listed in dirs");
    s.apply_action(A::BrowsePickerDir(dir_idx));
    assert_eq!(s.file_picker.as_ref().unwrap().current_dir, sub_proj);
    s.apply_action(A::ConfirmPickerFolder);
    assert!(s.project_loaded);
    assert_eq!(s.project.chapter.title, "Existing Project");

    // 2. Open PlanMarkdown picker -> go Up (..) -> navigate into my_plans -> pick nested .md
    s.apply_action(A::ImportMarkdownPlan);
    s.apply_action(A::BrowsePickerParent);
    assert_eq!(s.file_picker.as_ref().unwrap().current_dir, root);
    let plans_idx = s
        .file_picker
        .as_ref()
        .unwrap()
        .dirs
        .iter()
        .position(|d| d.ends_with("my_plans"))
        .expect("my_plans dir listed");
    s.apply_action(A::BrowsePickerDir(plans_idx));
    assert_eq!(s.file_picker.as_ref().unwrap().current_dir, sub_plans);
    let md_idx = s
        .file_picker
        .as_ref()
        .unwrap()
        .entries
        .iter()
        .position(|p| p.ends_with("gen9_nested.md"))
        .expect("nested md found");
    s.apply_action(A::ScrollPicker(2));
    s.apply_action(A::ScrollPicker(-2));
    s.apply_action(A::PickBrowserFile(md_idx));

    // Imported into existing project (with Undo snapshot!)
    assert_eq!(s.project.shots.len(), 5);
    assert_eq!(s.project.lines.len(), 8);
    assert_eq!(s.project.sheets.len(), 4);
    assert!(s.undo_depth() >= 1);

    // Undo restores "Existing Project" blank state!
    s.apply_action(A::Undo);
    assert_eq!(s.project.shots.len(), 1);
    assert_eq!(s.project.chapter.title, "Existing Project");

    std::env::remove_var(CONFIG_DIR_ENV);
    let _ = fs::remove_dir_all(&root);
    let _ = fs::remove_dir_all(&cfg);
}

#[test]
fn persistent_plan_folder_memory_and_source_plan_path_survive_reload() {
    let _g = serial_guard();
    let root = temp_dir("plan_memory_ws");
    let cfg = temp_dir("plan_memory_cfg");
    let real_plans = temp_dir("plan_memory_real");
    let nested_real = real_plans.join("season1").join("chapter9");
    fs::create_dir_all(&nested_real).expect("create nested real plan dir");
    fs::write(nested_real.join("gen_ch09_v3_1.md"), GEN09_V31_PLAN).expect("write nested md");

    // Simulate a FUSE/symlink cloud mount path and verify it is preserved verbatim.
    #[cfg(unix)]
    let mount_link = root.join("cloud_mount");
    #[cfg(unix)]
    std::os::unix::fs::symlink(&real_plans, &mount_link).expect("create symlink mount");
    #[cfg(unix)]
    let plan_dir = mount_link.join("season1").join("chapter9");
    #[cfg(not(unix))]
    let plan_dir = nested_real.clone();

    let expected_plan_path = plan_dir.join("gen_ch09_v3_1.md");
    let expected_plan_str = expected_plan_path.to_string_lossy().into_owned();
    let expected_dir_str = plan_dir.to_string_lossy().into_owned();

    std::env::set_var(CONFIG_DIR_ENV, &cfg);

    let mut s = S::load_workspace(Some(&root));
    s.use_null_audio_backend();
    assert!(s.missing_project);

    // Navigate from root -> cloud_mount -> season1 -> chapter9 -> pick gen_ch09_v3_1.md
    s.apply_action(A::ImportMarkdownPlan);
    for seg in ["cloud_mount", "season1", "chapter9"] {
        #[cfg(unix)]
        {
            let dir_idx = s
                .file_picker
                .as_ref()
                .expect("picker open")
                .dirs
                .iter()
                .position(|d| d.file_name().and_then(|n| n.to_str()) == Some(seg))
                .unwrap_or_else(|| panic!("dir segment '{seg}' not found"));
            s.apply_action(A::BrowsePickerDir(dir_idx));
        }
        #[cfg(not(unix))]
        let _ = seg;
    }
    let md_idx = s
        .file_picker
        .as_ref()
        .expect("picker open in nested folder")
        .entries
        .iter()
        .position(|p| p.ends_with("gen_ch09_v3_1.md"))
        .expect("nested md found");
    s.apply_action(A::PickBrowserFile(md_idx));

    assert!(s.project_loaded);
    assert_eq!(s.prefs.last_plan_path.as_deref(), Some(expected_plan_str.as_str()));
    assert_eq!(s.prefs.last_plan_dir.as_deref(), Some(expected_dir_str.as_str()));
    assert_eq!(
        s.prefs.recent_plans.first().map(String::as_str),
        Some(expected_plan_str.as_str())
    );
    assert_eq!(
        s.history.source_plan_path.as_deref(),
        Some(expected_plan_str.as_str())
    );

    // Reopening ImportMarkdownPlan inside the loaded project opens directly in the nested folder!
    s.apply_action(A::ImportMarkdownPlan);
    let fp_same = s.file_picker.as_ref().expect("reopened plan picker");
    assert_eq!(fp_same.current_dir, plan_dir);
    assert!(fp_same.entries.iter().any(|p| p == &expected_plan_path));
    s.apply_action(A::CloseFilePicker);

    // Reloading the created project preserves exact source_plan_path in vcue_history.json!
    let imported_dir = s.workspace_dir.clone();
    let disk_hist =
        ProjectHistoryV4::load(imported_dir.join(HISTORY_V4_FILENAME)).expect("load disk history");
    assert_eq!(
        disk_hist.source_plan_path.as_deref(),
        Some(expected_plan_str.as_str())
    );
    let mut reloaded = S::load_workspace(Some(&imported_dir));
    reloaded.use_null_audio_backend();
    assert_eq!(
        reloaded.history.source_plan_path.as_deref(),
        Some(expected_plan_str.as_str())
    );

    // Launching fresh Start Screen on an unrelated empty folder remembers the nested plan dir
    // and renders the Start Screen with the remembered plan hint cleanly!
    let fresh_empty = temp_dir("plan_memory_fresh");
    let mut s_fresh = S::load_workspace(Some(&fresh_empty));
    s_fresh.use_null_audio_backend();
    assert!(s_fresh.missing_project);
    let welcome_png = fresh_empty.join("welcome_with_last_plan.png");
    let rep = render_frame_to_png(&mut s_fresh, 1280, 720, &welcome_png)
        .expect("render welcome with last plan hint");
    assert!(welcome_png.is_file());
    assert!(rep.rss_mib <= 100.0);

    s_fresh.apply_action(A::ImportMarkdownPlan);
    let fp_fresh = s_fresh.file_picker.as_ref().expect("fresh plan picker");
    assert_eq!(fp_fresh.current_dir, plan_dir);
    assert!(fp_fresh.entries.iter().any(|p| p == &expected_plan_path));

    std::env::remove_var(CONFIG_DIR_ENV);
    let _ = fs::remove_dir_all(&root);
    let _ = fs::remove_dir_all(&fresh_empty);
    let _ = fs::remove_dir_all(&real_plans);
    let _ = fs::remove_dir_all(&cfg);
}
