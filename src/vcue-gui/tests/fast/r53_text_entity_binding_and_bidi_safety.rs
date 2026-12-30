//! R53 regression tests (v0.0.37):
//! 1. [P1] Entity-ID binding for focused text edits & `TextUndo`/`TextRedo` across playback
//!    shot switches and selection changes (`ShotTitle`, `ShotPrompt`, `ActiveLineText`,
//!    `LineSpeaker`, `CharacterName`).
//! 2. [P2] Bidirectional paragraph/line separator & control-char sanitization (`U+2028`, `U+2029`,
//!    `U+0085`, `U+001C..=U+001E`, `U+000C`, etc.) on paste AND direct shaping/rendering of
//!    file-loaded titles, prompts, dialogue lines, remarks, and agent replies.

use cosmic_text::SwashCache;
use std::fs;
use std::path::PathBuf;
use vcue_core::{
    create_gen09_sample_project, load_v4_workspace,
    v4_remarks_ops::{add_remark_with_about, load_remarks, reply_remark},
};
use vcue_gui::{render_to_buffer, WorkbenchState, WorkbenchTab};
use vcue_gui_primitives::controls::{Action, Controls, TextInputTarget};
use vcue_gui_primitives::text_edit_paint::sanitize_text_for_shaping;
use vcue_model::{RemarkAbout, RemarkContext, RemarkStatus};

fn fresh_sample_ws(tag: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!(
        "vcue_r53_gui_{tag}_{}_{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).expect("mkdir ws");
    create_gen09_sample_project(&dir).expect("create gen09 sample");
    dir
}

fn paint_once(st: &mut WorkbenchState) {
    let mut fs = crate::common::font_system();
    let mut swash = SwashCache::new();
    let mut controls = Controls::default();
    let mut buf = vec![0u32; 1280 * 760];
    render_to_buffer(st, &mut controls, &mut fs, &mut swash, &mut buf, 1280, 760);
}

#[test]
fn shot_prompt_and_title_edit_and_undo_stay_bound_across_playback_shot_switch() {
    let _env_read = crate::common::env_read_guard();
    let ws = fresh_sample_ws("shot_binding");
    let mut st = WorkbenchState::load_workspace_with_lang(Some(&ws), Some("ko"));
    assert!(st.project.chapter.shot_ids.len() >= 2, "need >= 2 shots");
    let shot0_id = st.project.chapter.shot_ids[0].clone();
    let shot1_id = st.project.chapter.shot_ids[1].clone();
    let orig_prompt0 = st.project.shot(&shot0_id).unwrap().direction.clone();
    let orig_prompt1 = st.project.shot(&shot1_id).unwrap().direction.clone();
    let orig_title0 = st.project.shot(&shot0_id).unwrap().title.clone();
    let orig_title1 = st.project.shot(&shot1_id).unwrap().title.clone();
    assert_ne!(orig_prompt0, orig_prompt1);
    assert_ne!(orig_title0, orig_title1);

    // 1. ShotPrompt: switch to Plan tab -> start real playback on shot 0 -> edit shot 0 ->
    //    playback advances into shot 1 -> type + Ctrl+Z x3 + Ctrl+Y + Esc
    st.apply_action(Action::SelectTab(WorkbenchTab::Chapter as usize));
    st.apply_action(Action::SelectShot(0));
    let dur0 = st.project.shot(&shot0_id).unwrap().duration_frames;
    st.apply_action(Action::ScrubFrame(dur0.saturating_sub(2)));
    st.apply_action(Action::TogglePlay);
    assert!(st.playing);
    st.apply_action(Action::FocusTextInput(TextInputTarget::ShotPrompt));
    assert_eq!(st.text_cursor.entity_id.as_deref(), Some(shot0_id.as_str()));

    st.apply_action(Action::SelectAllText);
    st.apply_action(Action::CommitText("P1".to_string()));
    assert_eq!(st.project.shot(&shot0_id).unwrap().direction, "P1");

    // Advance playback by 300ms (delta_ms) across shot 0 -> shot 1 while ShotPrompt stays focused!
    for _ in 0..8 {
        st.tick_playback(60.0);
        if st.selected_shot == 1 {
            break;
        }
    }
    assert_eq!(st.selected_shot, 1, "playback must advance into shot 1");
    assert_eq!(st.focused_text_input, Some(TextInputTarget::ShotPrompt));
    assert_eq!(st.text_cursor.entity_id.as_deref(), Some(shot0_id.as_str()));

    // Render while selected_shot == 1 and ShotPrompt is bound to shot 0 (must not panic)
    paint_once(&mut st);

    // Typing while playback is on shot 1 MUST still go into shot 0, leaving shot 1 untouched
    st.apply_action(Action::CommitText("X".to_string()));
    assert_eq!(st.project.shot(&shot0_id).unwrap().direction, "P1X");
    assert_eq!(st.project.shot(&shot1_id).unwrap().direction, orig_prompt1);

    // TextUndo x3 MUST undo shot 0 back to original prompt, NEVER overwriting shot 1!
    st.apply_action(Action::TextUndo);
    st.apply_action(Action::TextUndo);
    st.apply_action(Action::TextUndo);
    assert_eq!(st.project.shot(&shot0_id).unwrap().direction, orig_prompt0);
    assert_eq!(st.project.shot(&shot1_id).unwrap().direction, orig_prompt1);

    // TextRedo x1 restores "P1" on shot 0 only
    st.apply_action(Action::TextRedo);
    assert_eq!(st.project.shot(&shot0_id).unwrap().direction, "P1");
    assert_eq!(st.project.shot(&shot1_id).unwrap().direction, orig_prompt1);

    // Blur (Escape) persists to disk; verify disk matches strictly
    st.playing = false;
    st.apply_action(Action::BlurTextInput);
    let (disk_proj, _) = load_v4_workspace(&ws).expect("reload disk project");
    assert_eq!(disk_proj.shot(&shot0_id).unwrap().direction, "P1");
    assert_eq!(disk_proj.shot(&shot1_id).unwrap().direction, orig_prompt1);

    // 2. ShotTitle: start real playback on shot 0 -> edit shot 0 -> advance into shot 1 -> type + Ctrl+Z x3 + Esc
    st.apply_action(Action::SelectShot(0));
    st.apply_action(Action::ScrubFrame(dur0.saturating_sub(2)));
    st.apply_action(Action::TogglePlay);
    assert!(st.playing);
    st.apply_action(Action::FocusTextInput(TextInputTarget::ShotTitle));
    st.apply_action(Action::SelectAllText);
    st.apply_action(Action::CommitText("T1".to_string()));
    for _ in 0..8 {
        st.tick_playback(60.0);
        if st.selected_shot == 1 {
            break;
        }
    }
    assert_eq!(st.selected_shot, 1, "playback must advance into shot 1 for ShotTitle");

    paint_once(&mut st);
    st.apply_action(Action::CommitText("Z".to_string()));
    assert_eq!(st.project.shot(&shot0_id).unwrap().title, "T1Z");
    assert_eq!(st.project.shot(&shot1_id).unwrap().title, orig_title1);

    st.apply_action(Action::TextUndo);
    st.apply_action(Action::TextUndo);
    st.apply_action(Action::TextUndo);
    assert_eq!(st.project.shot(&shot0_id).unwrap().title, orig_title0);
    assert_eq!(st.project.shot(&shot1_id).unwrap().title, orig_title1);

    st.apply_action(Action::TextRedo);
    assert_eq!(st.project.shot(&shot0_id).unwrap().title, "T1");
    assert_eq!(st.project.shot(&shot1_id).unwrap().title, orig_title1);

    st.playing = false;
    st.apply_action(Action::BlurTextInput);
    let (disk_proj2, _) = load_v4_workspace(&ws).expect("reload disk project 2");
    assert_eq!(disk_proj2.shot(&shot0_id).unwrap().title, "T1");
    assert_eq!(disk_proj2.shot(&shot1_id).unwrap().title, orig_title1);

    let _ = fs::remove_dir_all(&ws);
}

#[test]
fn line_speaker_dialogue_and_sheet_name_stay_bound_across_selection_change() {
    let _env_read = crate::common::env_read_guard();
    let ws = fresh_sample_ws("line_sheet_binding");
    let mut st = WorkbenchState::load_workspace_with_lang(Some(&ws), Some("ko"));
    while st.project.lines.len() < 2 {
        st.apply_action(Action::AddLine);
    }
    assert!(st.project.lines.len() >= 2, "need >= 2 lines");
    let orig_line0 = st.project.lines[0].text.clone();
    let orig_line1 = st.project.lines[1].text.clone();
    let orig_spk0 = st.project.lines[0].speaker.clone();
    let orig_spk1 = st.project.lines[1].speaker.clone();

    // ActiveLineText bound to line 0 even if selected_line changes to 1
    st.apply_action(Action::SelectTab(WorkbenchTab::Sound as usize));
    st.selected_line = 0;
    st.apply_action(Action::FocusTextInput(TextInputTarget::ActiveLineText));
    st.apply_action(Action::SelectAllText);
    st.apply_action(Action::CommitText("LineZeroEdited".to_string()));
    st.selected_line = 1;
    paint_once(&mut st);
    st.apply_action(Action::CommitText("!".to_string()));
    assert_eq!(st.project.lines[0].text, "LineZeroEdited!");
    assert_eq!(st.project.lines[1].text, orig_line1);
    st.apply_action(Action::TextUndo);
    st.apply_action(Action::TextUndo);
    assert_eq!(st.project.lines[0].text, orig_line0);
    assert_eq!(st.project.lines[1].text, orig_line1);
    st.apply_action(Action::BlurTextInput);

    // LineSpeaker bound to line 0 even if selected_line changes to 1
    st.selected_line = 0;
    st.apply_action(Action::FocusTextInput(TextInputTarget::LineSpeaker));
    st.apply_action(Action::SelectAllText);
    st.apply_action(Action::CommitText("Spk0".to_string()));
    st.selected_line = 1;
    st.apply_action(Action::CommitText("X".to_string()));
    assert_eq!(st.project.lines[0].speaker, "Spk0X");
    assert_eq!(st.project.lines[1].speaker, orig_spk1);
    st.apply_action(Action::TextUndo);
    st.apply_action(Action::TextUndo);
    assert_eq!(st.project.lines[0].speaker, orig_spk0);
    assert_eq!(st.project.lines[1].speaker, orig_spk1);
    st.apply_action(Action::BlurTextInput);

    // CharacterName bound to sheet 0 even if selected_sheet changes to 1
    if st.project.sheets.len() >= 2 {
        let orig_sh0 = st.project.sheets[0].character_id.clone();
        let orig_sh1 = st.project.sheets[1].character_id.clone();
        st.apply_action(Action::SelectTab(WorkbenchTab::Characters as usize));
        st.selected_sheet = 0;
        st.apply_action(Action::FocusTextInput(TextInputTarget::CharacterName));
        st.apply_action(Action::SelectAllText);
        st.apply_action(Action::CommitText("Char0".to_string()));
        st.selected_sheet = 1;
        paint_once(&mut st);
        st.apply_action(Action::CommitText("Z".to_string()));
        assert_eq!(st.project.sheets[0].character_id, "Char0Z");
        assert_eq!(st.project.sheets[1].character_id, orig_sh1);
        st.apply_action(Action::TextUndo);
        st.apply_action(Action::TextUndo);
        assert_eq!(st.project.sheets[0].character_id, orig_sh0);
        assert_eq!(st.project.sheets[1].character_id, orig_sh1);
        st.apply_action(Action::BlurTextInput);
    }

    let _ = fs::remove_dir_all(&ws);
}

#[test]
fn bidi_paragraph_separators_and_control_chars_paste_and_render_without_panic() {
    let _env_read = crate::common::env_read_guard();
    // 1. Direct sanitizer contract checks
    assert_eq!(
        sanitize_text_for_shaping("a\u{2029}שלום\u{0007}\tX", false).as_ref(),
        "a שלום\tX"
    );
    assert_eq!(
        sanitize_text_for_shaping("a\u{2029}שלום\u{0085}한글\u{001C}B\u{0000}\tX", true).as_ref(),
        "a\nשלום\n한글\nB\tX"
    );

    let ws = fresh_sample_ws("bidi_safety");
    let mut st = WorkbenchState::load_workspace_with_lang(Some(&ws), Some("ko"));
    let shot0_id = st.project.chapter.shot_ids[0].clone();

    let bad_seps = [
        '\u{2029}', '\u{2028}', '\u{0085}', '\u{001C}', '\u{001D}', '\u{001E}', '\u{000C}',
        '\u{000B}', '\u{0000}',
    ];

    // 2. Paste every separator + LTR/RTL Hebrew into ShotTitle (single-line) & ShotPrompt (multiline)
    //    and actually render each frame with cosmic-text (must NEVER panic!)
    st.apply_action(Action::SelectTab(WorkbenchTab::Chapter as usize));
    for sep in bad_seps {
        let payload = format!("a{sep}שלום{sep}한글");

        st.apply_action(Action::FocusTextInput(TextInputTarget::ShotTitle));
        st.apply_action(Action::SelectAllText);
        st.text_cursor.internal_clipboard = payload.clone();
        st.apply_action(Action::PasteText);
        let title_now = &st.project.shot(&shot0_id).unwrap().title;
        assert!(
            !title_now.contains(sep),
            "single-line title must sanitize U+{:04X}: {:?}",
            sep as u32,
            title_now
        );
        paint_once(&mut st);

        st.apply_action(Action::FocusTextInput(TextInputTarget::ShotPrompt));
        st.apply_action(Action::SelectAllText);
        st.text_cursor.internal_clipboard = payload.clone();
        st.apply_action(Action::PasteText);
        let prompt_now = &st.project.shot(&shot0_id).unwrap().direction;
        assert!(
            !prompt_now.contains(sep),
            "multiline prompt must sanitize U+{:04X}: {:?}",
            sep as u32,
            prompt_now
        );
        paint_once(&mut st);
    }
    st.apply_action(Action::BlurTextInput);

    // 3. Direct file-loaded / externally injected unsanitized strings in title, prompt, dialogue,
    //    remark text, and agent reply MUST also render without panicking!
    let raw_bidi = "a\u{2029}שלום\u{0085}abc\u{001C}עברית\u{2028}끝".to_string();
    st.project.shot_mut(&shot0_id).unwrap().title = raw_bidi.clone();
    st.project.shot_mut(&shot0_id).unwrap().direction = raw_bidi.clone();
    if let Some(line) = st.project.lines.first_mut() {
        line.text = raw_bidi.clone();
    }
    let added = add_remark_with_about(
        &ws,
        &raw_bidi,
        RemarkContext::default(),
        Some(RemarkAbout::Video),
        None,
    )
    .expect("add bidi remark");
    let _ = reply_remark(&ws, &added.id, &raw_bidi, RemarkStatus::Done).expect("reply bidi remark");
    st.remarks.items = load_remarks(&ws).expect("load remarks").remarks;
    st.remarks.show_drawer = true;
    st.remarks.expanded_remark = Some(0);

    for tab in [
        WorkbenchTab::Main,
        WorkbenchTab::Chapter,
        WorkbenchTab::Sound,
        WorkbenchTab::Video,
    ] {
        st.apply_action(Action::SelectTab(tab as usize));
        paint_once(&mut st);
    }

    let _ = fs::remove_dir_all(&ws);
}
