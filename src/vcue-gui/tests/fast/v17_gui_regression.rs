//! V17 Native GUI regression tests:
//! - #2 Paused voice/music mute/gain toggle invalidates `chapter_audio_loaded` so next play rebuilds mix
//! - #3 Dragged range on shot B does not stick to remark written after jumping to shot A
//! - #6 Multi-line `\n` input preserves newlines in submitted remarks
//! - #9 Localized status bar & sheet selection (no raw `chr_era1_*` / English strings)
//! - #11 Character list scroll clamps strictly to `sheet_list_max_scroll` (no overscroll past bottom)

use cosmic_text::SwashCache;
use std::fs;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use vcue_core::{load_remarks, save_v4_workspace_pair};
use vcue_gui::{render_to_buffer, WorkbenchState, WorkbenchTab};
use vcue_gui_primitives::controls::{Action, Controls, TextInputTarget};
use vcue_model::{
    Chapter, FourViews, ProjectHistoryV4, ProjectV4, QualityTier, Sheet, Shot, SCHEMA_PROJECT_V4,
};

static SEQ: AtomicU64 = AtomicU64::new(1);

fn temp_ws(tag: &str) -> PathBuf {
    let n = SEQ.fetch_add(1, Ordering::Relaxed);
    let dir = std::env::temp_dir().join(format!(
        "vcue_v17_gui_{tag}_{}_{}",
        std::process::id(),
        n
    ));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).expect("mkdir ws");
    dir
}

fn seed_v17_ws(ws: &PathBuf) {
    let sheets: Vec<Sheet> = (0..11)
        .map(|i| Sheet {
            id: format!("sheet_{i:02}"),
            character_id: format!("chr_era1_cast_{i}"),
            age: "young33".to_string(),
            display_name: Some(format!("인물{i}")),
            age_label: Some("청년".to_string()),
            outfit: "겉옷".to_string(),
            views: FourViews::default(),
            locked: false,
            forbid: Vec::new(),
        })
        .collect();
    let shots: Vec<Shot> = ["sh_01", "sh_02"]
        .into_iter()
        .map(|id| Shot {
            id: id.to_string(),
            title: id.to_string(),
            direction: "Test direction".to_string(),
            duration_frames: 60,
            lines: Vec::new(),
            sheet_ids: Vec::new(),
            selected_take_id: None,
            approved_take_id: None,
            quality_tier: QualityTier::Draft,
            blocking: None,
            first_frames: Vec::new(),
            selected_first_frame_id: None,
            approved_first_frame_id: None,
            no_first_frame: true,
            part_label: None,
            act_label: None,
        })
        .collect();
    let project = ProjectV4 {
        schema: SCHEMA_PROJECT_V4.to_string(),
        chapter: Chapter {
            schema: "vcue.chapter/v4".to_string(),
            id: "ch_v17".to_string(),
            title: "V17 GUI Regression".to_string(),
            fps: 24,
            width: 320,
            height: 180,
            shot_ids: vec!["sh_01".to_string(), "sh_02".to_string()],
            bgm_regions: Vec::new(),
            bgm_candidates: Vec::new(),
            selected_bgm_candidate_id: None,
            script: Vec::new(),
            bgm_mix: None,
            bgm_dips: Vec::new(),
        },
        shots,
        sheets,
        lines: Vec::new(),
        takes: Vec::new(),
        repairs: Vec::new(),
        sets: Vec::new(),
        objects: Vec::new(),
    };
    save_v4_workspace_pair(ws, &project, &ProjectHistoryV4::new()).expect("save ws");
}

#[test]
fn v17_native_paused_audio_stale_range_multiline_and_sheet_scroll_clamp() {
    let _env_read = crate::common::env_read_guard();
    let ws = temp_ws("all");
    seed_v17_ws(&ws);

    let mut state = WorkbenchState::load_workspace_with_lang(Some(&ws), Some("ko"));
    state.use_null_audio_backend();
    assert_eq!(state.active_tab, WorkbenchTab::Main);

    // V17 #2: Mutating voice/music mute while paused MUST clear chapter_audio_loaded
    state.v0.chapter_audio_loaded = true;
    state.bgm_ui.chapter_mix_track_key = Some((false, 0, false, 0));
    assert!(!state.playing);
    state.apply_action(Action::ToggleVoiceTrackMute);
    assert!(state.v0.voice_muted);
    assert!(
        !state.v0.chapter_audio_loaded,
        "V17 #2: paused mute toggle must invalidate chapter_audio_loaded"
    );
    assert!(state.bgm_ui.chapter_mix_track_key.is_none());

    // V17b A & C: Waveform click outside dragged range clears range + localized status & context tag
    state.apply_action(Action::SetReviewGlobalRange(70, 100));
    assert_eq!(state.active_review_range(), Some((70, 100)));
    state.apply_action(Action::ScrubGlobalFrame(10));
    assert_eq!(
        state.active_review_range(),
        None,
        "V17b A: waveform click outside [70, 100] must clear range"
    );
    assert!(
        !state.status_line.contains("Scrub chapter global frame"),
        "V17b C: scrub status must be localized, got {}",
        state.status_line
    );
    let ctx_tag = state.format_current_remark_context_tag();
    assert!(ctx_tag.starts_with("보기"), "V17b C: expected Korean tab tag, got {ctx_tag}");

    // V17 #3: Drag range on sh_02 (global 70..100), then jump to sh_01 -> range clears!
    state.apply_action(Action::SetReviewGlobalRange(70, 100));
    assert_eq!(state.active_review_range(), Some((70, 100)));
    state.apply_action(Action::JumpToScriptShot(0));
    assert_eq!(state.selected_shot, 0);
    assert_eq!(
        state.active_review_range(),
        None,
        "V17 #3: jumping to another shot must clear stale range from sh_02"
    );
    assert!(
        !state.status_line.contains("Jumped to"),
        "V17 #9: status line must be localized, got {}",
        state.status_line
    );

    // V17 #6 & V17b C: Multi-line Shift+Enter newline survives remark submit + Korean hint
    state.apply_action(Action::ScrubFrame(15));
    state.apply_action(Action::FocusTextInput(TextInputTarget::RemarkInput));
    assert!(
        !state.status_line.contains("Type a remark for the agent"),
        "V17b C: remark input hint must be localized, got {}",
        state.status_line
    );
    state.apply_action(Action::CommitText("첫 번째 줄".to_string()));
    state.apply_action(Action::CommitText("\n".to_string()));
    state.apply_action(Action::CommitText("두 번째 줄".to_string()));
    state.apply_action(Action::SubmitRemark);

    let store = load_remarks(&ws).expect("load remarks");
    assert_eq!(store.remarks.len(), 1);
    assert_eq!(store.remarks[0].text, "첫 번째 줄\n두 번째 줄");
    assert_eq!(store.remarks[0].context.shot_id.as_deref(), Some("sh_01"));
    assert_eq!(store.remarks[0].context.local_frame, Some(15));
    assert_eq!(store.remarks[0].context.range_start_global, Some(15));
    assert_eq!(store.remarks[0].context.range_end_global, Some(15));

    // V17 #9: Selecting a sheet uses friendly localized name, not chr_era1_* / young33
    state.apply_action(Action::SelectTab(WorkbenchTab::Characters as usize));
    state.apply_action(Action::SelectSheet(0));
    assert!(state.status_line.contains("인물0"), "got: {}", state.status_line);
    assert!(!state.status_line.contains("chr_era1_"), "got: {}", state.status_line);
    assert!(!state.status_line.contains("young33"), "got: {}", state.status_line);

    // V17 #11: Sheet list scroll clamps strictly to visible max_scroll so one Up moves immediately
    let mut controls = Controls::default();
    let mut fs_ctx = crate::common::font_system();
    let mut swash = SwashCache::new();
    let mut buf = vec![0u32; 1366 * 840];
    render_to_buffer(&state, &mut controls, &mut fs_ctx, &mut swash, &mut buf, 1366, 840);
    let max_sc = state.v0.sheet_list_max_scroll.get();
    assert!(max_sc > 0 && max_sc < 10, "expected clamped max_scroll, got {max_sc}");
    for _ in 0..10 {
        state.apply_action(Action::ScrollSheetList(3));
    }
    assert_eq!(state.v0.sheet_list_scroll, max_sc);
    state.apply_action(Action::ScrollSheetList(-3));
    assert!(
        state.v0.sheet_list_scroll < max_sc,
        "one scroll up from bottom must immediately decrease sheet_list_scroll"
    );
}
