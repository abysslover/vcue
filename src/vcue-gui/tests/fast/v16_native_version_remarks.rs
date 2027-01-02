//! V16 Native GUI E2E tests for Version-Scoped Remarks:
//! - Submitting video & voice remarks via `Action::CycleRemarkAbout` + `Action::SubmitRemark`
//! - External `import_take_for_shot` moves old video remark to Prior Version (0 current video
//!   remarks, red waveform pin removed for prior remark, voice remark survives)
//! - Collapsed one-line shot prior pill (`Action::OpenShotPriorRemarks`) renders on `0. Watch`
//! - Expanding prior remark decodes old video frame (`prior_frame_cache`), exposes
//!   `Action::ResolveRemark`, `Action::CarryForwardRemark`, and `Action::WatchRemarkRange`
//! - Clicking `Action::CarryForwardRemark` creates a current-version remark in 1 click
//! - Restoring old take returns original remark to current

use cosmic_text::SwashCache;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use vcue_core::{import_take_for_shot, save_v4_workspace_pair};
use vcue_gui::{render_to_buffer, WorkbenchState, WorkbenchTab};
use vcue_gui_primitives::controls::{Action, Controls, TextInputTarget};
use vcue_model::{
    count_remark_board_statuses_for_project, remark_version_state, Chapter, FileRef, Line,
    ProjectHistoryV4, ProjectV4, QualityTier, RemarkAbout, RemarkVersionState, Shot, ShotLineRef,
    Take, TakeOrigin, SCHEMA_PROJECT_V4,
};
use vcue_splice::{synthesize_shot_mp4, SynthTierStyle, SynthVisualSpec};

static SEQ: AtomicU64 = AtomicU64::new(1);

fn temp_ws(tag: &str) -> PathBuf {
    let n = SEQ.fetch_add(1, Ordering::Relaxed);
    let dir = std::env::temp_dir().join(format!(
        "vcue_v16_gui_{tag}_{}_{}",
        std::process::id(),
        n
    ));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).expect("mkdir ws");
    dir
}

fn seed_ws(ws: &Path) {
    fs::create_dir_all(ws.join("media/takes")).expect("mkdir takes");
    fs::create_dir_all(ws.join("media/voice")).expect("mkdir voice");
    let v1 = "media/takes/sh_01_v1.mp4";
    synthesize_shot_mp4(
        &ws.join(v1),
        &SynthVisualSpec::new(160, 90, 24, 48, 31, SynthTierStyle::Draft, "sh_01_v1"),
    )
    .expect("synth v1");
    let voice_rel = "media/voice/ln_01.wav";
    fs::write(ws.join(voice_rel), b"RIFF0000WAVEfmt ").expect("write voice");

    let ch = Chapter {
        schema: "vcue.chapter/v4".to_string(),
        id: "ch_v16_gui".to_string(),
        title: "V16 GUI Chapter".to_string(),
        fps: 24,
        width: 160,
        height: 90,
        shot_ids: vec!["sh_01".to_string()],
        bgm_regions: Vec::new(),
        bgm_candidates: Vec::new(),
        selected_bgm_candidate_id: None,
        script: Vec::new(),
        bgm_mix: None,
        bgm_dips: Vec::new(),
    };

    let s1 = Shot {
        id: "sh_01".to_string(),
        title: "Shot 1".to_string(),
        direction: "Opening".to_string(),
        duration_frames: 48,
        lines: vec![ShotLineRef {
            line_id: "ln_01".to_string(),
            offset_frames: 0,
        }],
        sheet_ids: Vec::new(),
        selected_take_id: Some("tk_v1".to_string()),
        approved_take_id: None,
        quality_tier: QualityTier::Draft,
        blocking: None,
        first_frames: Vec::new(),
        selected_first_frame_id: None,
        approved_first_frame_id: None,
        no_first_frame: true,
        part_label: None,
        act_label: None,
    };

    let tk = Take {
        id: "tk_v1".to_string(),
        shot_id: "sh_01".to_string(),
        origin: TakeOrigin::Imported,
        video: FileRef::from_file(ws.join(v1), v1).expect("v1 ref"),
        in_frame: 0,
        frame_count: 48,
        parent_take_id: None,
        repair_id: None,
        recipe: None,
        quality_tier: Some(QualityTier::Draft),
        first_frame_sha256: None,
    };
    let ln = Line {
        id: "ln_01".to_string(),
        speaker: "Narrator".to_string(),
        text: "Voice line".to_string(),
        tts_text: None,
        voice_id: "v_narr".to_string(),
        audio: Some(FileRef::from_file(ws.join(voice_rel), voice_rel).expect("voice ref")),
        audio_text_sha256: None,
        subtitle_only: false,
    };

    let project = ProjectV4 {
        schema: SCHEMA_PROJECT_V4.to_string(),
        chapter: ch,
        shots: vec![s1],
        sheets: Vec::new(),
        lines: vec![ln],
        takes: vec![tk],
        repairs: Vec::new(),
        sets: Vec::new(),
        objects: Vec::new(),
    };
    save_v4_workspace_pair(ws, &project, &ProjectHistoryV4::new()).expect("save ws");
}

fn render_once(state: &WorkbenchState) -> Controls {
    let mut controls = Controls::default();
    let mut fs_ctx = crate::common::font_system();
    let mut swash = SwashCache::new();
    let mut buf = vec![0u32; 1366 * 840];
    render_to_buffer(state, &mut controls, &mut fs_ctx, &mut swash, &mut buf, 1366, 840);
    controls
}

#[test]
fn v16_native_gui_prior_remarks_old_frame_and_carry_forward() {
    let _env_read = crate::common::env_read_guard();
    let ws = temp_ws("gui_e2e");
    seed_ws(&ws);

    let mut state = WorkbenchState::load_workspace_with_lang(Some(&ws), Some("ko"));
    state.use_null_audio_backend();
    assert_eq!(state.active_tab, WorkbenchTab::Main);

    // 1. Submit a Video remark at frame 18 on v1
    state.apply_action(Action::ScrubFrame(18));
    assert_eq!(state.remarks.selected_about, RemarkAbout::Video);
    state.apply_action(Action::FocusTextInput(TextInputTarget::RemarkInput));
    state.apply_action(Action::CommitText("Hands look slightly stiff on v1".to_string()));
    state.apply_action(Action::SubmitRemark);

    // 2. Cycle about -> Voice and submit a Voice remark at frame 6
    state.apply_action(Action::CycleRemarkAbout);
    assert_eq!(state.remarks.selected_about, RemarkAbout::Voice);
    state.apply_action(Action::ScrubFrame(6));
    state.apply_action(Action::FocusTextInput(TextInputTarget::RemarkInput));
    state.apply_action(Action::CommitText("Narration slightly quiet".to_string()));
    state.apply_action(Action::SubmitRemark);

    let c0 = count_remark_board_statuses_for_project(&state.project, &state.remarks.items);
    assert_eq!(c0.all, 2);
    assert_eq!(c0.prior, 0);

    // 3. External CLI imports v2 take -> hot reload -> old video remark becomes Prior, voice stays Current
    let v2_src = ws.join("sh_01_v2_src.mp4");
    synthesize_shot_mp4(
        &v2_src,
        &SynthVisualSpec::new(160, 90, 24, 48, 42, SynthTierStyle::Standard, "sh_01_v2"),
    )
    .expect("synth v2");
    let imp = import_take_for_shot(&ws, "sh_01", &v2_src, false).expect("import v2");
    assert_eq!(imp.remarks_marked_fixed, 0);
    assert!(state.poll_external_disk_changes());

    let c1 = count_remark_board_statuses_for_project(&state.project, &state.remarks.items);
    assert_eq!(c1.all, 1, "only voice remark stays current");
    assert_eq!(c1.prior, 1, "v1 video remark moves to prior");
    assert_eq!(
        remark_version_state(&state.project, &state.remarks.items[0]),
        RemarkVersionState::PriorVersion
    );
    assert_eq!(
        remark_version_state(&state.project, &state.remarks.items[1]),
        RemarkVersionState::Current
    );

    // 4. Render 0. Watch: collapsed "이전 버전 의견 1개" pill MUST be present, and frame 18 red pin GONE!
    let ctrl_watch = render_once(&state);
    assert!(
        ctrl_watch
            .hits
            .iter()
            .any(|h| h.action == Action::OpenShotPriorRemarks),
        "expected collapsed OpenShotPriorRemarks pill on 0. Watch"
    );
    assert!(
        !ctrl_watch
            .hits
            .iter()
            .any(|h| h.action == Action::ScrubGlobalFrame(18)),
        "prior video remark at frame 18 must NOT render a red waveform pin"
    );
    assert!(
        ctrl_watch
            .hits
            .iter()
            .any(|h| h.action == Action::ScrubGlobalFrame(6)),
        "current voice remark at frame 6 MUST still render a red waveform pin"
    );

    // 5. Click collapsed shot prior pill -> opens drawer on filter 5 & decodes v1 frame!
    state.apply_action(Action::OpenShotPriorRemarks);
    assert!(state.remarks.show_drawer);
    assert_eq!(state.remarks.board_filter, 5);
    assert_eq!(state.remarks.expanded_remark, Some(0));
    assert!(
        state.remarks.prior_frame_cache.is_some(),
        "expanding prior remark must decode old version video frame"
    );

    let ctrl_drawer = render_once(&state);
    assert!(ctrl_drawer.hits.iter().any(|h| h.action == Action::ResolveRemark(0)));
    assert!(ctrl_drawer.hits.iter().any(|h| h.action == Action::CarryForwardRemark(0)));
    assert!(ctrl_drawer.hits.iter().any(|h| h.action == Action::WatchRemarkRange(0)));

    // 6. Click "아직 그대로" (CarryForwardRemark) -> creates current-version remark in 1 click
    state.apply_action(Action::CarryForwardRemark(0));
    assert_eq!(state.remarks.board_filter, 0);
    let c2 = count_remark_board_statuses_for_project(&state.project, &state.remarks.items);
    assert_eq!(c2.all, 2, "carried-forward video remark + voice remark are current");
    assert_eq!(c2.prior, 1);
    assert_eq!(
        state.remarks.items.last().and_then(|r| r.parent_remark_id.as_deref()),
        Some("rem_0001")
    );

    // 7. Re-select tk_v1 -> original rem_0001 returns to Current!
    state.project.shot_mut("sh_01").unwrap().selected_take_id = Some("tk_v1".to_string());
    assert_eq!(
        remark_version_state(&state.project, &state.remarks.items[0]),
        RemarkVersionState::Current
    );
    assert_eq!(
        remark_version_state(&state.project, &state.remarks.items[2]),
        RemarkVersionState::PriorVersion
    );
}
