//! R61 regression tests for "의견란에 넣기" ("Add to Remark") in Tab 5 (`5. Video`) version list:
//! 1. Clicking "의견란에 넣기" on a non-selected take inserts a readable ref (shot id, take id,
//!    frame/range when previewed, origin, timestamp), focuses `RemarkInput`, places cursor right
//!    after the inserted ref, and does NOT mutate `selected_take_id`, `approved_take_id`, `dirty`,
//!    or `vcue_project.json`.
//! 2. Multi-version workflow (`a5.14`: `a5.14_imp_0142` + `a5.14_imp_0299`): inserting both into
//!    one remark preserves typed Korean text between them (including cursor-preserved click via
//!    `dispatch_click_with_blur_remap` and spacing normalization), submits remark where
//!    `vcue_remarks.json` `context.take_id` + `video_path` match the referenced take (NOT
//!    `selected_take_id`), and `format_lico_remark_message` includes BOTH take IDs and video paths.
//! 3. Offscreen render check at 1280x720 and 700x460 (ko & en) verifying the "의견란에 넣기" hit
//!    target exists, takes precedence over card preview, fits strictly inside its card, and does
//!    not overlap "이 버전 선택".
//! 4. Legacy `vcue_remarks.json` backward compatibility + clearing referenced takes after submit
//!    or clearing the remark input.

use cosmic_text::{FontSystem, SwashCache};
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::{Mutex, OnceLock};
use std::time::{SystemTime, UNIX_EPOCH};
use vcue_core::{format_lico_remark_message, load_remarks};
use vcue_gui::{render_to_buffer, WorkbenchState, WorkbenchTab};
use vcue_gui_primitives::controls::{Action, Controls, TextInputTarget};
use vcue_gui_primitives::i18n::{I18n, BUILTIN_EN_JSON, BUILTIN_KO_JSON};
use vcue_gui_primitives::prefs::CONFIG_DIR_ENV;
use vcue_model::{
    sha256_file, Chapter, FileRef, ProjectV4, QualityTier, RemarksStore, Shot, Take, TakeOrigin,
    PROJECT_V4_FILENAME, REMARKS_V1_FILENAME, SCHEMA_PROJECT_V4,
};

static SERIAL: OnceLock<Mutex<()>> = OnceLock::new();

fn serial_guard() -> std::sync::MutexGuard<'static, ()> {
    SERIAL
        .get_or_init(|| Mutex::new(()))
        .lock()
        .unwrap_or_else(|e| e.into_inner())
}

fn temp_dir(tag: &str) -> PathBuf {
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    let p = std::env::temp_dir().join(format!(
        "vcue_r61_ins_rem_{}_{}_{}",
        tag,
        std::process::id(),
        nanos
    ));
    fs::create_dir_all(&p).expect("create temp dir");
    p
}

fn generate_solid_mp4(path: &Path, color: &str, secs: f64) {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).expect("create media parent");
    }
    let dur = format!("{secs:.1}");
    let st = Command::new("ffmpeg")
        .args([
            "-y",
            "-v",
            "error",
            "-f",
            "lavfi",
            "-i",
            &format!("color=c={color}:s=160x90:r=24:d={dur}"),
            "-c:v",
            "libx264",
            "-pix_fmt",
            "yuv420p",
            "-g",
            "12",
        ])
        .arg(path)
        .status()
        .expect("run ffmpeg");
    assert!(st.success(), "ffmpeg failed for {}", path.display());
}

fn make_take(ws: &Path, id: &str, shot_id: &str, rel_path: &str, origin: TakeOrigin) -> Take {
    let abs = ws.join(rel_path);
    let sha = if abs.is_file() {
        sha256_file(&abs).expect("hash mp4")
    } else {
        "0".repeat(64)
    };
    Take {
        id: id.to_string(),
        shot_id: shot_id.to_string(),
        origin,
        video: FileRef {
            path: rel_path.to_string(),
            sha256: sha,
        },
        in_frame: 0,
        frame_count: 96,
        parent_take_id: None,
        repair_id: None,
        recipe: None,
        quality_tier: Some(QualityTier::Standard),
        first_frame_sha256: None,
    }
}

fn seed_a5_14_workspace(ws: &Path) {
    let p_sel = "media/takes/a5.14_imp_0001.mp4";
    let p_142 = "media/takes/a5.14_imp_0142.mp4";
    let p_299 = "media/takes/a5.14_imp_0299.mp4";
    generate_solid_mp4(&ws.join(p_sel), "navy", 4.0);
    generate_solid_mp4(&ws.join(p_142), "crimson", 4.0);
    generate_solid_mp4(&ws.join(p_299), "forestgreen", 4.0);

    let t_sel = make_take(ws, "a5.14_imp_0001", "a5.14", p_sel, TakeOrigin::Imported);
    let t_142 = make_take(ws, "a5.14_imp_0142", "a5.14", p_142, TakeOrigin::Imported);
    let t_299 = make_take(ws, "a5.14_imp_0299", "a5.14", p_299, TakeOrigin::Generated);

    let proj = ProjectV4 {
        schema: SCHEMA_PROJECT_V4.to_string(),
        chapter: Chapter {
            schema: SCHEMA_PROJECT_V4.to_string(),
            id: "r61_ch".to_string(),
            title: "R61 Add Version To Remark".to_string(),
            fps: 24,
            width: 160,
            height: 90,
            shot_ids: vec!["a5.14".to_string()],
            bgm_regions: Vec::new(),
            bgm_candidates: Vec::new(),
            selected_bgm_candidate_id: None,
            script: Vec::new(),
            bgm_mix: None,
            bgm_dips: Vec::new(),
        },
        sheets: Vec::new(),
        lines: Vec::new(),
        shots: vec![Shot {
            id: "a5.14".to_string(),
            title: "Shot a5.14".to_string(),
            direction: "Two-take composite test".to_string(),
            duration_frames: 96,
            lines: Vec::new(),
            sheet_ids: Vec::new(),
            selected_take_id: Some("a5.14_imp_0001".to_string()),
            approved_take_id: Some("a5.14_imp_0001".to_string()),
            quality_tier: QualityTier::Standard,
            blocking: None,
            first_frames: Vec::new(),
            selected_first_frame_id: None,
            approved_first_frame_id: None,
            no_first_frame: true,
            part_label: None,
            act_label: None,
        }],
        takes: vec![t_sel, t_142, t_299],
        repairs: Vec::new(),
        sets: Vec::new(),
    };
    proj.save_atomic(&ws.join(PROJECT_V4_FILENAME))
        .expect("save project");
}

#[test]
fn locale_strings_for_add_to_remark_are_present_and_clean() {
    assert!(!BUILTIN_KO_JSON.contains('\u{00B7}'));
    assert!(!BUILTIN_EN_JSON.contains('\u{00B7}'));

    let ko = I18n::new("ko", &[]);
    assert_eq!(ko.t("video.versions.add_to_remark_btn"), "의견란에 넣기");
    assert!(ko
        .tf("video.versions.status_inserted_remark", &[("id", "a5.14_imp_0142")])
        .contains("a5.14_imp_0142"));

    let en = I18n::new("en", &[]);
    assert_eq!(en.t("video.versions.add_to_remark_btn"), "Add to Remark");
    assert!(en
        .tf("video.versions.status_inserted_remark", &[("id", "a5.14_imp_0142")])
        .contains("a5.14_imp_0142"));
}

#[test]
fn single_insert_focuses_remark_without_mutating_selection_and_handles_range() {
    let _g = serial_guard();
    let cfg = temp_dir("single_cfg");
    let ws = temp_dir("single_ws");
    std::env::set_var(CONFIG_DIR_ENV, &cfg);
    seed_a5_14_workspace(&ws);

    let mut state = WorkbenchState::load_workspace_with_lang(Some(&ws), Some("ko"));
    state.use_null_audio_backend();
    assert!(state.project_loaded);
    state.apply_action(Action::SelectTab(WorkbenchTab::Video as usize));
    state.wait_for_background_jobs();

    let proj_before = fs::read(ws.join(PROJECT_V4_FILENAME)).expect("read proj before");

    // Preview non-selected version a5.14_imp_0142 at frame 48
    state.apply_action(Action::PreviewShotTake("a5.14_imp_0142".to_string()));
    state.playing = false;
    state.apply_action(Action::ScrubFrame(48));

    // Click "의견란에 넣기" on a5.14_imp_0142
    state.dispatch_click_with_blur_remap(Action::InsertVersionToRemark(
        "a5.14_imp_0142".to_string(),
    ));

    // Selection, approval, dirty, and on-disk project MUST remain completely untouched!
    let shot = state.current_shot().unwrap();
    assert_eq!(shot.selected_take_id.as_deref(), Some("a5.14_imp_0001"));
    assert_eq!(shot.approved_take_id.as_deref(), Some("a5.14_imp_0001"));
    assert!(!state.dirty, "InsertVersionToRemark must not mark workspace dirty");
    assert_eq!(
        fs::read(ws.join(PROJECT_V4_FILENAME)).expect("read proj after"),
        proj_before,
        "InsertVersionToRemark must not rewrite vcue_project.json"
    );

    // RemarkInput focused with cursor right after the inserted reference + trailing space
    assert_eq!(state.focused_text_input, Some(TextInputTarget::RemarkInput));
    assert_eq!(state.text_cursor.byte_pos, state.remarks.input_text.len());
    let txt = &state.remarks.input_text;
    assert!(txt.starts_with("[a5.14 / a5.14_imp_0142 ("), "got: {txt}");
    assert!(txt.contains("f48"), "expected previewed frame f48 in: {txt}");
    assert!(txt.contains("가져옴"), "expected origin label in: {txt}");
    assert!(txt.ends_with("] "), "expected trailing space after ref: {txt}");
    assert!(!txt.contains('\u{00B7}'), "forbidden middle dot in: {txt}");

    // Clearing the remark input via SelectAll + Backspace MUST clear tracked referenced_takes
    state.apply_action(Action::SelectAllText);
    state.apply_action(Action::BackspaceText);
    assert!(state.remarks.input_text.is_empty());
    assert!(
        state.remarks.referenced_takes.is_empty(),
        "clearing input must clear tracked referenced_takes"
    );

    // Mark a review range f24..f72 while previewing a5.14_imp_0142 and click "의견란에 넣기"
    state.apply_action(Action::ScrubFrame(24));
    state.apply_action(Action::SetReviewRangeIn);
    state.apply_action(Action::ScrubFrame(72));
    state.apply_action(Action::SetReviewRangeOut);
    state.dispatch_click_with_blur_remap(Action::InsertVersionToRemark(
        "a5.14_imp_0142".to_string(),
    ));
    assert!(
        state.remarks.input_text.contains("f24-72"),
        "expected marked range f24-72 in inserted ref, got: {}",
        state.remarks.input_text
    );

    // Also verify submitting while previewing non-selected take WITHOUT referenced_takes
    // still stamps previewed take_id & video_path (NOT selected_take_id)!
    state.apply_action(Action::SelectAllText);
    state.apply_action(Action::BackspaceText);
    assert!(state.remarks.referenced_takes.is_empty());
    state.apply_action(Action::CommitText("이 프리뷰 버전 색감 조정".to_string()));
    state.apply_action(Action::SubmitRemark);

    let store = load_remarks(&ws).expect("load remarks");
    assert_eq!(store.remarks.len(), 1);
    assert_eq!(
        store.remarks[0].context.take_id.as_deref(),
        Some("a5.14_imp_0142"),
        "previewed take remark must carry previewed take_id, not selected_take_id"
    );
    assert_eq!(
        store.remarks[0].context.video_path.as_deref(),
        Some("media/takes/a5.14_imp_0142.mp4")
    );

    std::env::remove_var(CONFIG_DIR_ENV);
    let _ = fs::remove_dir_all(&ws);
    let _ = fs::remove_dir_all(&cfg);
}

#[test]
fn multi_version_remark_workflow_and_lico_message_and_cleanup() {
    let _g = serial_guard();
    let cfg = temp_dir("multi_cfg");
    let ws = temp_dir("multi_ws");
    std::env::set_var(CONFIG_DIR_ENV, &cfg);
    seed_a5_14_workspace(&ws);

    let mut state = WorkbenchState::load_workspace_with_lang(Some(&ws), Some("ko"));
    state.use_null_audio_backend();
    state.apply_action(Action::SelectTab(WorkbenchTab::Video as usize));
    state.wait_for_background_jobs();

    // Preview version A at frame 48, click "의견란에 넣기"
    state.apply_action(Action::PreviewShotTake("a5.14_imp_0142".to_string()));
    state.playing = false;
    state.apply_action(Action::ScrubFrame(48));
    state.dispatch_click_with_blur_remap(Action::InsertVersionToRemark(
        "a5.14_imp_0142".to_string(),
    ));

    // Type Korean text (no trailing space to also verify automatic leading space before 2nd ref!)
    state.apply_action(Action::CommitText("인물 +".to_string()));

    // Click "의견란에 넣기" on version B (a5.14_imp_0299, not previewed and not selected)
    state.dispatch_click_with_blur_remap(Action::InsertVersionToRemark(
        "a5.14_imp_0299".to_string(),
    ));
    assert_eq!(state.focused_text_input, Some(TextInputTarget::RemarkInput));
    assert_eq!(state.text_cursor.byte_pos, state.remarks.input_text.len());

    // Continue typing immediately after 2nd ref
    state.apply_action(Action::CommitText("배경으로 합쳐줘".to_string()));

    let full_text = state.remarks.input_text.clone();
    assert!(full_text.contains("[a5.14 / a5.14_imp_0142 (f48, 가져옴"), "got: {full_text}");
    assert!(full_text.contains("] 인물 + [a5.14 / a5.14_imp_0299 (VCUE 생성"), "got: {full_text}");
    assert!(full_text.ends_with("] 배경으로 합쳐줘"), "got: {full_text}");

    // Verify mid-cursor insertion does not clobber existing text (insert & undo back)
    let before_mid_len = state.remarks.input_text.len();
    state.apply_action(Action::MoveTextCursor {
        kind: vcue_gui_primitives::controls::TextMoveKind::Home,
        extend: false,
    });
    state.dispatch_click_with_blur_remap(Action::InsertVersionToRemark(
        "a5.14_imp_0001".to_string(),
    ));
    assert!(state.remarks.input_text.starts_with("[a5.14 / a5.14_imp_0001 ("));
    assert!(state.remarks.input_text.ends_with("] 배경으로 합쳐줘"));
    assert!(state.remarks.input_text.len() > before_mid_len);
    state.apply_action(Action::TextUndo);
    assert_eq!(state.remarks.input_text, full_text);

    // Submit remark!
    state.apply_action(Action::SubmitRemark);
    assert!(state.remarks.input_text.is_empty());
    assert!(
        state.remarks.referenced_takes.is_empty(),
        "referenced_takes must be cleared after submit"
    );

    // Verify vcue_remarks.json contents
    let store = load_remarks(&ws).expect("load remarks");
    assert_eq!(store.remarks.len(), 1);
    let rem = &store.remarks[0];
    assert_eq!(rem.text, full_text);
    assert_eq!(
        rem.context.take_id.as_deref(),
        Some("a5.14_imp_0142"),
        "context.take_id must match referenced take, NOT selected_take_id"
    );
    assert_eq!(
        rem.context.video_path.as_deref(),
        Some("media/takes/a5.14_imp_0142.mp4"),
        "context.video_path must match referenced take, NOT selected_take_id"
    );
    let refs = rem
        .context
        .referenced_takes
        .as_ref()
        .expect("referenced_takes persisted");
    assert_eq!(refs.len(), 2);
    assert_eq!(refs[0].take_id, "a5.14_imp_0142");
    assert_eq!(
        refs[0].video_path.as_deref(),
        Some("media/takes/a5.14_imp_0142.mp4")
    );
    assert_eq!(refs[0].local_frame, Some(48));
    assert_eq!(refs[1].take_id, "a5.14_imp_0299");
    assert_eq!(
        refs[1].video_path.as_deref(),
        Some("media/takes/a5.14_imp_0299.mp4")
    );
    assert_eq!(refs[1].local_frame, None);

    // Verify format_lico_remark_message includes BOTH referenced takes and exact video paths
    let lico_msg = format_lico_remark_message(&ws, rem);
    assert!(lico_msg.contains("Take: a5.14_imp_0142"), "msg:\n{lico_msg}");
    assert!(
        lico_msg.contains("Video: media/takes/a5.14_imp_0142.mp4"),
        "msg:\n{lico_msg}"
    );
    assert!(lico_msg.contains("Referenced Versions:"), "msg:\n{lico_msg}");
    assert!(
        lico_msg.contains("a5.14 / a5.14_imp_0142 (f48) -> media/takes/a5.14_imp_0142.mp4"),
        "msg:\n{lico_msg}"
    );
    assert!(
        lico_msg.contains("a5.14 / a5.14_imp_0299 -> media/takes/a5.14_imp_0299.mp4"),
        "msg:\n{lico_msg}"
    );
    assert!(lico_msg.contains("배경으로 합쳐줘"), "msg:\n{lico_msg}");
    assert!(!lico_msg.contains('\u{00B7}'));

    // Next unrelated remark (previewing selected take a5.14_imp_0001) MUST NOT inherit stale refs!
    state.apply_action(Action::PreviewShotTake("a5.14_imp_0001".to_string()));
    state.playing = false;
    state.apply_action(Action::FocusTextInput(TextInputTarget::RemarkInput));
    state.apply_action(Action::CommitText("다음 일반 의견".to_string()));
    state.apply_action(Action::SubmitRemark);

    let store2 = load_remarks(&ws).expect("reload remarks");
    assert_eq!(store2.remarks.len(), 2);
    let rem2 = &store2.remarks[1];
    assert_eq!(rem2.context.take_id.as_deref(), Some("a5.14_imp_0001"));
    assert_eq!(
        rem2.context.video_path.as_deref(),
        Some("media/takes/a5.14_imp_0001.mp4")
    );
    assert_eq!(
        rem2.context.referenced_takes, None,
        "subsequent remark must not inherit stale referenced_takes"
    );

    std::env::remove_var(CONFIG_DIR_ENV);
    let _ = fs::remove_dir_all(&ws);
    let _ = fs::remove_dir_all(&cfg);
}

#[test]
fn offscreen_layout_fits_both_buttons_cleanly_at_1280x720_and_700x460() {
    let _g = serial_guard();
    let cfg = temp_dir("layout_cfg");
    let ws = temp_dir("layout_ws");
    std::env::set_var(CONFIG_DIR_ENV, &cfg);
    seed_a5_14_workspace(&ws);

    let mut fs_ctx = FontSystem::new();
    let mut swash = SwashCache::new();

    for lang in ["ko", "en"] {
        let mut state = WorkbenchState::load_workspace_with_lang(Some(&ws), Some(lang));
        state.use_null_audio_backend();
        state.apply_action(Action::SelectTab(WorkbenchTab::Video as usize));
        state.wait_for_background_jobs();

        for (w, h) in [(1280usize, 720usize), (700, 460)] {
            let mut controls = Controls::default();
            let mut buf = vec![0u32; w * h];
            render_to_buffer(&state, &mut controls, &mut fs_ctx, &mut swash, &mut buf, w, h);

            let insert_hits: Vec<_> = controls
                .hits
                .iter()
                .filter(|hit| matches!(hit.action, Action::InsertVersionToRemark(_)))
                .cloned()
                .collect();
            assert!(
                !insert_hits.is_empty(),
                "expected InsertVersionToRemark hit target at {w}x{h} ({lang})"
            );

            for ins in &insert_hits {
                let Action::InsertVersionToRemark(ref tid) = ins.action else {
                    unreachable!();
                };
                // Find the enclosing version card hit (PreviewShotTake for same take_id)
                let card = controls
                    .hits
                    .iter()
                    .find(|hit| hit.action == Action::PreviewShotTake(tid.clone()))
                    .expect("card preview hit for take");
                let ins_w = ins.rect[2] - ins.rect[0];
                let ins_h = ins.rect[3] - ins.rect[1];
                assert!(
                    ins_w >= 48.0 && ins_h >= 18.0,
                    "Add-to-Remark button too small ({ins_w}x{ins_h}) at {w}x{h} ({lang})"
                );
                assert!(
                    ins.rect[0] >= card.rect[0]
                        && ins.rect[2] <= card.rect[2]
                        && ins.rect[1] >= card.rect[1]
                        && ins.rect[3] <= card.rect[3],
                    "Add-to-Remark rect {:?} overflows card {:?} at {w}x{h} ({lang})",
                    ins.rect,
                    card.rect
                );

                // Clicking center of Add-to-Remark MUST hit InsertVersionToRemark (not card preview!)
                let cx = (ins.rect[0] + ins.rect[2]) * 0.5;
                let cy = (ins.rect[1] + ins.rect[3]) * 0.5;
                assert_eq!(
                    controls.hit_at(cx, cy),
                    Some(Action::InsertVersionToRemark(tid.clone())),
                    "hit_at center of Add-to-Remark button must resolve to InsertVersionToRemark at {w}x{h} ({lang})"
                );

                // Must NOT overlap SelectTake button on the same card (when non-selected)
                if let Some(sel_btn) = controls
                    .hits
                    .iter()
                    .find(|hit| hit.action == Action::SelectTake(tid.clone()))
                {
                    assert!(
                        ins.rect[2] <= sel_btn.rect[0] - 1.0,
                        "Add-to-Remark {:?} overlaps SelectTake {:?} at {w}x{h} ({lang})",
                        ins.rect,
                        sel_btn.rect
                    );
                }
            }
        }
    }

    std::env::remove_var(CONFIG_DIR_ENV);
    let _ = fs::remove_dir_all(&ws);
    let _ = fs::remove_dir_all(&cfg);
}

#[test]
fn legacy_vcue_remarks_json_without_referenced_takes_deserializes_cleanly() {
    let ws = temp_dir("legacy_json");
    let legacy_json = r#"{
  "schema": "vcue.remarks/v1",
  "next_seq": 2,
  "remarks": [
    {
      "id": "rem_0001",
      "seq": 1,
      "created_at": "2026-12-28T09:00:00Z",
      "text": "Legacy remark without referenced_takes",
      "context": {
        "tab": "video",
        "shot_id": "a5.14",
        "local_frame": 12,
        "global_frame": 12,
        "take_id": "a5.14_imp_0001",
        "video_path": "media/takes/a5.14_imp_0001.mp4"
      },
      "status": "open"
    }
  ]
}"#;
    let path = ws.join(REMARKS_V1_FILENAME);
    fs::write(&path, legacy_json).expect("write legacy remarks");
    let store = RemarksStore::load(&path).expect("load legacy vcue_remarks.json");
    assert_eq!(store.remarks.len(), 1);
    assert_eq!(store.remarks[0].context.referenced_takes, None);
    assert_eq!(
        store.remarks[0].context.take_id.as_deref(),
        Some("a5.14_imp_0001")
    );
    // Re-serializing without referenced_takes omits the key cleanly
    let re_json = serde_json::to_string(&store).expect("re-serialize");
    assert!(
        !re_json.contains("\"referenced_takes\""),
        "None referenced_takes must be omitted on serialize: {re_json}"
    );
    let _ = fs::remove_dir_all(&ws);
}
