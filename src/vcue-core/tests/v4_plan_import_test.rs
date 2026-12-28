use serde_json::json;
use std::fs;
use std::path::{Path, PathBuf};
use vcue_core::{
    add_character_sheet_to_project, add_line_to_project, add_shot_to_project, adjust_shot_duration,
    create_blank_v4_project, create_project_from_markdown_plan, delete_line_from_project,
    delete_shot_from_project, dispatch, import_markdown_plan_into_project, load_v4_workspace,
    move_shot_in_project, parse_markdown_chapter_plan, validate_chapter_line_timings,
    DispatchOptions,
};
use vcue_model::{audit_project_tiers, QualityTier, PROJECT_V4_FILENAME};

const GEN09_V31_FIXTURE: &str = r#"# EP. 창세기 9장 — 구름 속의 무지개 언약과 덮어 주는 사랑 (v3.1 드라마 표준 기획서)

- **작성 기준일**: 2026-12-13 (`v3.1`)
- **프로젝트**: `bookfilm_official`
- **목표 러닝타임**: 약 3분 40초 (220초) / `ACT 1 ~ ACT 5`
- **검수 상태**: `[x] v3 초안 생성` → `[ ] Gate 1 최종 승인`

---

## 0. `v3` → `v3.1` 주요 개정 요약 (2026-12-13)

| 항목 | `v3` 초안 상태 | `v3.1` 개정 반영 | 근거 |
|---|---|---|---|
| **노아 노화 시작 시점** | 일괄 노년 표기 | 포도원 사건 분기 3단계 아크 확정 | `gen09_blueprint.py` |
| **Era 1 복식 통일** | 혼용 | 거친 생삼베 앞여밈 겉옷 통일 | `studio_wardrobe.py` |

---

## 1. 사전 확정 9대 항목 (v3 필수 설계)

| 항목 | 창세기 9장 확정 내용 |
|---|---|
| **1. 핵심 질문** | 홍수 이후 새로 시작된 세상에서 하나님은 어떤 영원한 약속을 맺으시는가? |
| **4. 극적 절정 (★ CLIMAX)** | `ACT 2 (창 9:8–17)` — BGM 정적 속 무지개 언약 선포 |

---

## 2. 등장인물 및 100% 한국인 정본 ID / 단계적 노화 아크 명단

| 캐릭터 | 드라이브 정본 ID / Ref # | 로컬 SSOT / 얼굴 마스터 | 창 9장 구간별 화면 연령 아크 (100% 한국인) | Era 1 한국사 복식 / 포인트 컬러 | 고정 음성 |
|---|---|---|---|---|---|
| **노아 (주연)** | `chr_era1_noah` / `Ref #01` | `noah` | 33세 → 첫 흰 가닥 → 950세 완전 백발 | **오트밀 갈색** 거친 생삼베 앞여밈 겉옷 + 암갈색 가죽 허리띠 | 저음 남성 (`M2`) |
| **셈 (주연)** | `chr_era1_shem` / `Ref #02` | `shem` | 20대 후반 → 30대 → 60대 원로 | **크림(미색)** 거친 생삼베 앞여밈 겉옷 + 자연 아마 허리띠 | 중저음 남성 (`M1`) |
| **야벳 (조연)** | `chr_era1_japheth` / `Ref #01-J` | `japheth` | 20대 후반 → 30대 | **황토색** 거친 생삼베 앞여밈 겉옷 + 황갈색 허리띠 | 차분한 남성 (`M4`) |
| **함 (조연)** | `chr_era1_ham` / `Ref #01-H` | `ham` | 20대 후반 → 30대 | **숯갈색** 거친 생삼베 앞여밈 겉옷 + 소박한 삼끈 | 가볍고 들뜬 남성 (`M3`) |
| **하나님 음성** | — / `Ref #DIV-01` | `god` (`aniconic`) | 비시각화 (음성 + 원문 자막 전용) | — | 장엄/경건 전용 음성 |
| **내레이션** | — / `Ref #NAR-01` | `narrator` | — | — | 차분한 서사 해설 |

---

## 3. 배경 / 사물 고증 (Era 1) 및 100% 한국인 영문 프롬프트

- `set_era1_E_stone_altar`: 비 갠 뒤 자연석 돌제단.
- `set_era1_F_noah_vineyard`: 한반도 산기슭 개간 포도밭과 목조 막사.

### 핵심 4컷 영문 프롬프트 (100% Korean / Era 1 고증)

- **ACT 2 (★ CLIMAX / 구름 속의 무지개 언약 — 노아 33세 유지)**:
  `Wide majestic shot over an ancient late Neolithic Korea mountain valley after rain. Breaking storm clouds reveal a luminous full rainbow above a field-stone altar.`

- **ACT 4 (비노출 은유 / 뒷걸음질쳐 덮어 주는 사랑 — 30대 셈/야벳)**:
  `Warm dusk medium shot outside a rustic timber shelter beside hillside grapevines. Shem and Japheth walk backward carrying a folded coarse hemp cloak.`

- **ACT 5A (포도원 직후 / 깨어남과 축복 및 선포 — 첫 흰 가닥 출현)**:
  `Solemn golden-hour close-up of sober Korean patriarch Noah showing the first thin strands of white hair (`_NOAH_LOOK_GRAYING`) as he speaks solemn words of blessing.`

- **ACT 5B (홍수 후 350년 / 950세 임종과 황혼 — 완전 백발)**:
  `Quiet evening twilight shot of aged Korean patriarch Noah at 950 years old (`_NOAH_LOOK_DEATH`) with completely white hair overlooking a sunlit mountain valley.`

---

## 4. ACT 기반 타임라인 / 감정 곡선 / 씬별 컷 리스트

| ACT / 타임라인 | 원문 절 | 씬 구성 및 연출 | 노아 / 아들 외모 단계 | BGM / 음향 설계 |
|---|---|---|---|---|
| **ACT 1. 새 땅의 복과 생명의 존엄** (`0:00~0:45`, 45초) | 창 9:1–7 | 제단 옆 푸른 대지와 경건히 서 있는 노아와 셈 | 노아 33세 / 셈 20대 후반 | 잔잔한 대금/현악 |
| **ACT 2. ★ CLIMAX — 구름 속의 무지개 언약** (`0:45~1:45`, 60초) | 창 9:8–17 | 먹구름 뒤 BGM 정적, 하나님 직접 음성과 거대한 무지개 | 노아 33세 / 셈 20대 후반 | 정적 후 웅장한 절정 |
| **ACT 3. 포도원과 드러난 연약함** (`1:45~2:20`, 35초) | 창 9:18–22 | 포도덩굴을 가꾸는 노아, 토기 술잔과 그림자, 밖으로 나온 함 | 노아 33세 / 아들 30대 | 무거운 저음 현악 |
| **ACT 4. 뒷걸음질쳐 덮어 주는 사랑** (`2:20~3:05`, 45초) | 창 9:23 | 마직 겉옷을 메고 얼굴을 돌린 채 뒷걸음질치는 셈과 야벳 | 셈/야벳 30대 | 조용한 발걸음과 따뜻한 화음 |
| **ACT 5. 포도원 이후의 노화, 축복과 950세의 마침** (`3:05~3:40`, 35초) | 창 9:24–29 | 깨어난 노아의 선포와 축복, 350년 후 950세 임종과 황혼 | 노아 첫 흰 가닥 → 완전 백발 | 서서히 잦아드는 여운 |

---

## 5. 발화 구분 대본 (하나님 음성 / 내레이션 / 인물 대화 분리 / KR + WEB EN)

### ACT 1 (`0:00~0:45`)
**[하나님 직접 음성 / Ref #DIV-01 + 원문 자막]**
- **KR**: "생육하고 번성하여 땅에 충만하라. 무릇 사람의 피를 흘리면 사람이 그 피를 흘릴 것이니, 이는 하나님이 자기 형상대로 사람을 지었음이니라." *(창 9:1, 6)*
- **EN (WEB)**: "Be fruitful, and multiply, and replenish the earth. Whoever sheds man's blood, his blood will be shed by man, for God made man in his own image."

### ACT 2 — ★ CLIMAX (`0:45~1:45`)
*(BGM 완전 정지 — 정적)*

**[하나님 직접 음성 / Ref #DIV-01 + 화면 원문 자막 표시]**
- **KR**: "내가 너희와 언약을 세우리니 다시는 모든 생물을 홍수로 멸하지 아니할 것이라. 내가 내 무지개를 구름 속에 두었나니, 이것이 나의 세상과의 언약의 증거니라." *(창 9:11, 13)*
- **EN (WEB)**: "I will establish my covenant with you: All flesh will not be cut off any more by the waters of the flood."

**[인물 대화 / 최소 반응]**
- **노아 (`Ref #01`, 33세)**: "셈아, 저 구름 사이의 무지개를 잊지 말아라. 하나님께서 모든 생명과 세우신 영원한 증거니라."
  - **EN (WEB)**: "Shem, never forget that rainbow in the clouds."

### ACT 3 (`1:45~2:20`)
**[내레이션 / Ref #NAR-01]**
- **KR**: "노아가 농업을 시작하여 포도나무를 심었더니, 포도주를 마시고 취하여 그 장막 안에서 벌거벗은지라. 가나안의 아비 함이 그 아비의 하체를 보고 밖으로 나가서 두 형제에게 고하매..."
- **EN (WEB)**: "Noah began to be a farmer, and planted a vineyard."

### ACT 4 (`2:20~3:05`)
**[인물 대화 / 최소 반응]**
- **셈 (`Ref #02`, 30대)**: "야벳, 이 옷을 함께 드세. 아버지의 허물을 드러내는 것은 자식 된 도리가 아니네."
  - **EN (WEB)**: "Japheth, lift this garment with me."
- **야벳 (`Ref #01-J`, 30대)**: "얼굴을 돌리고 뒷걸음으로 들어갑시다."
  - **EN (WEB)**: "Let us turn our faces away and walk backward."

### ACT 5 (`3:05~3:40`)
**[노아 선포 / 원문 9:25–27 (`Ref #01`, 포도원 직후 첫 흰 가닥 시작)]**
- **KR**: "가나안은 저주를 받아 그 형제의 종들의 종이 되기를 원하노라. 셈의 하나님 여호와를 찬송하리로다 가나안은 셈의 종이 되고, 하나님이 야벳을 창대케 하사 셈의 장막에 거하게 하시고 가나안은 그의 종이 되게 하시기를 원하노라." *(창 9:25–27)*
- **EN (WEB)**: "Canaan is cursed. Blessed be Yahweh, the God of Shem."

**[내레이션 / Ref #NAR-01 — `9:28–29` 350년 경과 / 950세 임종]**
- **KR**: "홍수 후에 노아가 삼백 오십년을 지내었고 향년이 구백 오십세에 죽었더라. 노아의 이 세 아들로 좇아 백성이 온 땅에 퍼지니라."
- **EN (WEB)**: "Noah lived three hundred fifty years after the flood."

---

## 6. 저작권 소멸 한/영 성경 원문 전문 (창세기 9장 1~29절)

### 6.1 한글 원문 — 1961년 개역한글판 (퍼블릭 도메인)
1. 하나님이 노아와 그 아들들에게 복을 주시며 그들에게 이르시되 생육하고 번성하여 땅에 충만하라
2. 땅의 모든 짐승과 공중의 모든 새와 땅에 기는 모든것과 바다의 모든 고기가 너희를 두려워하며
29. 향년이 구백 오십세에 죽었더라

### 6.2 영어 원문 — World English Bible (`WEB`)
- `00_scripture_db/web/gen_009.txt` 에서 1~29절 전문 자동 연동

---

## 7. Gate 1 최종 검수표 (`v3.1` 기준)

| 검증 항목 | `v3.1` 기준 | 반영 결과 | 제작자 확인 |
|---|---|---|---|
| **성경 원문 및 순서 보존** | 무지개 언약 → 포도원 → 950세 | 원문 순서 100% 보존 | `[ ] 확인` |
| **하나님 음성 vs 내레이션 구분** | 직접 말씀과 서술 분리 | 완벽 분리 | `[ ] 확인` |
"#;

fn scratch_dir(name: &str) -> PathBuf {
    let base = std::env::var_os("TMPDIR")
        .map(PathBuf::from)
        .unwrap_or_else(std::env::temp_dir);
    let dir = base.join("vcue_plan_import_tests").join(name);
    if dir.exists() {
        let _ = fs::remove_dir_all(&dir);
    }
    fs::create_dir_all(&dir).expect("create test scratch dir");
    dir
}

#[test]
fn parses_gen09_v31_fixture_accurately() {
    let parsed = parse_markdown_chapter_plan(GEN09_V31_FIXTURE, 24).expect("parse gen09 fixture");

    assert!(parsed.title.contains("창세기 9장"));
    assert!(!parsed.title.contains("**"));

    // 5 ACT shots with accurate durations and ACT 2 Highlight tier
    assert_eq!(parsed.shots.len(), 5);
    let expected_secs = [45u32, 60, 35, 45, 35];
    let expected_frames = [1080u32, 1440, 840, 1080, 840];
    for i in 0..5 {
        assert_eq!(parsed.shots[i].act_number, Some((i + 1) as u32));
        assert_eq!(parsed.shots[i].duration_secs, expected_secs[i]);
        assert_eq!(parsed.shots[i].duration_frames, expected_frames[i]);
    }
    assert_eq!(parsed.shots[0].quality_tier, QualityTier::Standard);
    assert_eq!(parsed.shots[1].quality_tier, QualityTier::Highlight);
    assert_eq!(parsed.shots[2].quality_tier, QualityTier::Standard);
    assert_eq!(parsed.shots[3].quality_tier, QualityTier::Standard);
    assert_eq!(parsed.shots[4].quality_tier, QualityTier::Standard);

    // Visual prompts matched to ACT 2, ACT 4, and merged ACT 5A+5B into ACT 5
    let act2_prompt = parsed.shots[1].visual_prompt.as_deref().expect("ACT 2 prompt");
    assert!(act2_prompt.contains("luminous full rainbow"));
    let act4_prompt = parsed.shots[3].visual_prompt.as_deref().expect("ACT 4 prompt");
    assert!(act4_prompt.contains("walk backward"));
    let act5_prompt = parsed.shots[4].visual_prompt.as_deref().expect("ACT 5 prompt");
    assert!(act5_prompt.contains("[ACT 5A]"));
    assert!(act5_prompt.contains("_NOAH_LOOK_GRAYING"));
    assert!(act5_prompt.contains("[ACT 5B]"));
    assert!(act5_prompt.contains("_NOAH_LOOK_DEATH"));

    // Exactly 4 visual characters; voice-only / aniconic rows excluded
    assert_eq!(parsed.characters.len(), 4);
    let slugs: Vec<&str> = parsed.characters.iter().map(|c| c.slug.as_str()).collect();
    assert_eq!(slugs, vec!["noah", "shem", "japheth", "ham"]);
    let names: Vec<&str> = parsed
        .characters
        .iter()
        .map(|c| c.display_name.as_str())
        .collect();
    assert_eq!(names, vec!["노아", "셈", "야벳", "함"]);

    // Exactly 8 spoken lines from Section 5 only (0 leakage from Sections 0/1/2/3/4/6/7)
    assert_eq!(parsed.lines.len(), 8);
    let acts: Vec<Option<u32>> = parsed.lines.iter().map(|l| l.act_number).collect();
    assert_eq!(
        acts,
        vec![
            Some(1),
            Some(2),
            Some(2),
            Some(3),
            Some(4),
            Some(4),
            Some(5),
            Some(5),
        ]
    );
    assert_eq!(parsed.lines[0].speaker, "하나님");
    assert_eq!(parsed.lines[1].speaker, "하나님");
    assert_eq!(parsed.lines[2].speaker, "노아");
    assert_eq!(parsed.lines[3].speaker, "내레이션");
    assert_eq!(parsed.lines[4].speaker, "셈");
    assert_eq!(parsed.lines[5].speaker, "야벳");
    assert_eq!(parsed.lines[6].speaker, "노아");
    assert_eq!(parsed.lines[7].speaker, "내레이션");

    for line in &parsed.lines {
        assert!(!line.text.starts_with('"'), "quote leaked: {}", line.text);
        assert!(!line.text.contains("*(창"), "citation leaked: {}", line.text);
        assert!(!line.text.contains("|---|"), "table divider leaked");
        assert!(line.en_text.is_some(), "expected EN translation attached");
    }
}

#[test]
fn create_project_from_markdown_plan_persists_validates_and_refuses_overwrite() {
    let dir = scratch_dir("create_from_plan");
    let plan_src = dir.join("gen_ch09_plan.md");
    fs::write(&plan_src, GEN09_V31_FIXTURE).expect("write fixture plan");
    let out_dir = dir.join("project_out");

    let (project, history, summary) =
        create_project_from_markdown_plan(&plan_src, &out_dir).expect("create project from plan");

    assert_eq!(summary.shots_imported, 5);
    assert_eq!(summary.lines_imported, 8);
    assert_eq!(summary.characters_imported, 4);
    assert_eq!(summary.highlight_shots, 1);
    assert_eq!(summary.total_frames, 1080 + 1440 + 840 + 1080 + 840);
    assert_eq!(history.selected_shot_id.as_deref(), Some("shot_01"));

    let copied = summary.copied_plan_path.expect("copied plan path");
    assert!(copied.is_file());
    assert!(out_dir.join(PROJECT_V4_FILENAME).is_file());

    // Reload from disk, validate, audit tiers, and verify line timings
    let (loaded, _loaded_hist) = load_v4_workspace(&out_dir).expect("reload workspace");
    assert_eq!(loaded.shots.len(), 5);
    assert_eq!(loaded.lines.len(), 8);
    assert_eq!(loaded.sheets.len(), 4);
    assert!(loaded.unassigned_line_ids().is_empty());

    let per_shot_counts: Vec<usize> = loaded.shots.iter().map(|s| s.lines.len()).collect();
    assert_eq!(per_shot_counts, vec![1, 2, 1, 2, 2]);
    for shot in &loaded.shots {
        let mut prev: Option<u32> = None;
        for lr in &shot.lines {
            assert!(lr.offset_frames < shot.duration_frames);
            if let Some(p) = prev {
                assert!(lr.offset_frames > p, "overlapping offsets in {}", shot.id);
            }
            prev = Some(lr.offset_frames);
        }
    }
    for sheet in &loaded.sheets {
        assert_eq!(sheet.views.iter_named().count(), 0);
    }

    let violations = validate_chapter_line_timings(&out_dir, &loaded);
    assert!(violations.is_empty(), "timing violations: {violations:?}");
    let tier_audit = audit_project_tiers(&loaded);
    assert_eq!(tier_audit.highlight_shots, 1);
    assert_eq!(tier_audit.standard_shots, 4);

    // Must refuse overwriting an existing vcue_project.json
    let overwrite_err = create_project_from_markdown_plan(&plan_src, &out_dir)
        .expect_err("must refuse overwriting existing project");
    assert!(overwrite_err.contains("refusing to overwrite"));

    // Verify real project matches in-memory returned project
    assert_eq!(project.total_frames(), loaded.total_frames());
}

#[test]
fn parses_real_gen09_v31_file_if_available() {
    let Ok(plan_path) = std::env::var("VCUE_GEN09_PLAN_PATH") else {
        return;
    };
    let real_path = Path::new(&plan_path);
    if !real_path.is_file() {
        return;
    }
    let md = fs::read_to_string(real_path).expect("read real gen09 plan");
    let parsed = parse_markdown_chapter_plan(&md, 24).expect("parse real gen09 plan");
    assert_eq!(parsed.shots.len(), 5);
    assert_eq!(
        parsed
            .shots
            .iter()
            .map(|s| s.duration_frames)
            .collect::<Vec<_>>(),
        vec![1080, 1440, 840, 1080, 840]
    );
    assert_eq!(parsed.shots[1].quality_tier, QualityTier::Highlight);
    assert_eq!(parsed.characters.len(), 4);
    assert_eq!(parsed.lines.len(), 8);
}

#[test]
fn parses_scene_markdown_plans_and_rejects_zero_character_docs() {
    let plain = "Noah: Look at the sky.\nShem: The rain has stopped.\nJapheth: Let us give thanks.";
    let err_plain = parse_markdown_chapter_plan(plain, 24)
        .expect_err("0-character plain script must be rejected by import-plan");
    assert!(err_plain.contains("found 0 characters"));

    let scenes_md = r#"# Short Story

## Characters

| Character | ID | Key | Age | Outfit | Voice |
|---|---|---|---|---|---|
| **Noah** | `chr_noah` | `noah` | 33 | Raw hemp tunic | M1 |
| **Shem** | `chr_shem` | `shem` | 28 | Cream hemp tunic | M2 |

## Scene 1: Dawn (20s)
Noah: "The clouds are parting."

## Scene 2: Climax Rainbow (30s)
Shem: "Behold the sign in the sky."
"#;
    let parsed_scenes = parse_markdown_chapter_plan(scenes_md, 24).expect("parse scene plan");
    assert_eq!(parsed_scenes.title, "Short Story");
    assert_eq!(parsed_scenes.characters.len(), 2);
    assert_eq!(parsed_scenes.shots.len(), 2);
    assert_eq!(parsed_scenes.shots[0].duration_frames, 480);
    assert_eq!(parsed_scenes.shots[1].duration_frames, 720);
    assert_eq!(parsed_scenes.shots[1].quality_tier, QualityTier::Highlight);
    assert_eq!(parsed_scenes.lines.len(), 2);
    assert_eq!(parsed_scenes.lines[0].act_number, Some(1));
    assert_eq!(parsed_scenes.lines[1].act_number, Some(2));
}

#[test]
fn crud_apis_and_import_into_project_maintain_invariants() {
    let dir = scratch_dir("crud_apis");
    let proj_dir = dir.join("blank_proj");

    let (mut project, mut history) =
        create_blank_v4_project(&proj_dir, "My Blank Chapter").expect("create blank project");
    assert_eq!(project.shots.len(), 1);
    assert_eq!(project.lines.len(), 1);
    assert_eq!(project.shots[0].lines.len(), 1);
    assert!(create_blank_v4_project(&proj_dir, "Overwrite Attempt").is_err());

    // Add shot
    let idx2 = add_shot_to_project(
        &mut project,
        &mut history,
        "Second Shot",
        240,
        QualityTier::Highlight,
        "Dramatic close-up",
    );
    assert_eq!(idx2, 1);
    assert_eq!(project.shots.len(), 2);
    assert_eq!(project.chapter.shot_ids.len(), 2);
    assert_eq!(project.shots[1].quality_tier, QualityTier::Highlight);
    assert_eq!(project.shots[1].direction, "Dramatic close-up");

    // Move shot
    let moved = move_shot_in_project(&mut project, 1, 0).expect("move shot up");
    assert_eq!(moved, 0);
    assert_eq!(project.chapter.shot_ids[0], "shot_02");
    assert_eq!(project.shots[0].id, "shot_02");

    // Add line assigned to shot 0 and adjust duration clamping
    let line_idx = add_line_to_project(&mut project, &mut history, "Noah", "Stand firm.", Some(0));
    assert_eq!(line_idx, 1);
    assert_eq!(project.shots[0].lines.len(), 1);

    // Shrink duration heavily -> clamped to 24 frames, line offsets clamped < 24
    let shrunk = adjust_shot_duration(&mut project, 0, -5000).expect("clamp min duration");
    assert_eq!(shrunk, 24);
    assert!(project.shots[0].lines[0].offset_frames < 24);

    // Grow duration heavily -> clamped to 24*600
    let grown = adjust_shot_duration(&mut project, 0, 999_999).expect("clamp max duration");
    assert_eq!(grown, 24 * 600);

    // Add character sheet
    let char_idx = add_character_sheet_to_project(
        &mut project,
        &mut history,
        "Noah",
        "Coarse raw hemp wrap tunic",
    );
    assert_eq!(char_idx, 0);
    assert_eq!(project.sheets[0].id, "sheet_noah");
    assert_eq!(project.sheets[0].character_id, "Noah");
    assert_eq!(project.sheets[0].views.iter_named().count(), 0);

    // Delete line -> also removed from shot
    let removed_line_id = delete_line_from_project(&mut project, 1).expect("delete line");
    assert_eq!(removed_line_id, "line_02");
    assert!(project.shots[0].lines.is_empty());

    // Delete shot
    let removed_shot_id = delete_shot_from_project(&mut project, 0).expect("delete shot");
    assert_eq!(removed_shot_id, "shot_02");
    assert_eq!(project.shots.len(), 1);
    assert!(project.validate().is_ok());

    // Import Markdown plan into existing project (with undo snapshot)
    let undo_before = history.undo_stack.len();
    let summary = import_markdown_plan_into_project(&mut project, &mut history, GEN09_V31_FIXTURE)
        .expect("import plan into project");
    assert_eq!(summary.shots_imported, 5);
    assert_eq!(summary.lines_imported, 8);
    assert_eq!(summary.characters_imported, 4);
    assert_eq!(history.undo_stack.len(), undo_before + 1);
    assert!(project.validate().is_ok());
}

#[test]
fn cli_import_plan_command_works_end_to_end() {
    let dir = scratch_dir("cli_import_plan");
    let plan_src = dir.join("ch09.md");
    fs::write(&plan_src, GEN09_V31_FIXTURE).expect("write plan");
    let out_dir = dir.join("cli_out");

    let opts = DispatchOptions {
        json: true,
        dry_run: false,
        root: None,
    };
    let res = dispatch(
        "import-plan",
        &json!({
            "plan": plan_src.display().to_string(),
            "out": out_dir.display().to_string(),
        }),
        &opts,
    );
    assert!(res.ok, "cli import-plan failed: {}", res.human_text);
    assert_eq!(res.exit_code, 0);
    assert_eq!(res.data["summary"]["shots_imported"], 5);
    assert_eq!(res.data["summary"]["lines_imported"], 8);
    assert_eq!(res.data["summary"]["characters_imported"], 4);
    assert!(out_dir.join(PROJECT_V4_FILENAME).is_file());
}
