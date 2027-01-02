//! R52 GUI unified text cursor, selection, clipboard, multiline navigation, Korean IME,
//! mouse-click positioning, focus switching, external-save clamping, and Tab-save tests (`0.0.35`).

use cosmic_text::SwashCache;
use std::fs;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use vcue_core::create_gen09_sample_project;
use vcue_gui::{render_to_buffer, WorkbenchState, WorkbenchTab};
use vcue_gui_primitives::controls::{Action, Controls, TextInputTarget, TextMoveKind};
use vcue_model::{ProjectV4, PROJECT_V4_FILENAME};

static SEQ: AtomicU64 = AtomicU64::new(1);

fn temp_ws(tag: &str) -> PathBuf {
    let n = SEQ.fetch_add(1, Ordering::Relaxed);
    let dir = std::env::temp_dir().join(format!(
        "vcue_r52_text_cursor_{tag}_{}_{}",
        std::process::id(),
        n
    ));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).expect("mkdir ws");
    dir
}

fn target_text(s: &WorkbenchState, target: TextInputTarget) -> String {
    match target {
        TextInputTarget::ActiveLineText => s.project.lines[s.selected_line].text.clone(),
        TextInputTarget::LineSpeaker => s.project.lines[s.selected_line].speaker.clone(),
        TextInputTarget::ShotTitle => s.current_shot().unwrap().title.clone(),
        TextInputTarget::ShotPrompt => s.current_shot().unwrap().direction.clone(),
        TextInputTarget::CharacterName => s.project.sheets[s.selected_sheet].character_id.clone(),
        TextInputTarget::RepairInstruction => s.repair_instruction.clone(),
        TextInputTarget::BlenderBinPath => s.blocking_ui.blender_bin_input.clone(),
        TextInputTarget::ReviewJumpInput => s.review.review_jump_input.clone(),
        TextInputTarget::RemarkInput => s.remarks.input_text.clone(),
        TextInputTarget::LicoSessionInput => s.remarks.lico_session_input.clone(),
        TextInputTarget::ObjectName => s.project.objects[s.objects_ui.selected_idx].name.clone(),
        TextInputTarget::ObjectNotes => s.project.objects[s.objects_ui.selected_idx].description.clone(),
        TextInputTarget::ObjectPrompt => s.project.objects[s.objects_ui.selected_idx].prompt.clone(),
    }
}

#[test]
fn all_10_targets_support_utf8_cursor_navigation_word_jump_and_mid_edits() {
    let _env_read = crate::common::env_read_guard();
    let ws = temp_ws("all_10_targets");
    create_gen09_sample_project(&ws).expect("create sample");
    let mut s = WorkbenchState::load_workspace_with_lang(Some(&ws), Some("ko"));
    s.apply_action(Action::SelectShot(0));
    s.apply_action(Action::SelectLine(0));
    s.apply_action(Action::SelectSheet(0));

    let all_targets = [
        TextInputTarget::ActiveLineText,
        TextInputTarget::LineSpeaker,
        TextInputTarget::ShotTitle,
        TextInputTarget::ShotPrompt,
        TextInputTarget::CharacterName,
        TextInputTarget::RepairInstruction,
        TextInputTarget::BlenderBinPath,
        TextInputTarget::ReviewJumpInput,
        TextInputTarget::RemarkInput,
        TextInputTarget::LicoSessionInput,
    ];

    for target in all_targets {
        s.apply_action(Action::FocusTextInput(target));
        s.apply_action(Action::SelectAllText);
        s.apply_action(Action::CommitText("하나 둘😀 end".to_string()));
        assert_eq!(target_text(&s, target), "하나 둘😀 end", "target={target:?}");

        // Ctrl+Left jumps over "end" -> before "end"
        s.apply_action(Action::MoveTextCursor {
            kind: TextMoveKind::WordLeft,
            extend: false,
        });
        // Insert "중간 " before "end"
        s.apply_action(Action::CommitText("중간 ".to_string()));
        assert_eq!(
            target_text(&s, target),
            "하나 둘😀 중간 end",
            "mid-insert after WordLeft failed for {target:?}"
        );

        // Move Home, then Right twice (past '하', '나'), Delete space forward
        s.apply_action(Action::MoveTextCursor {
            kind: TextMoveKind::Home,
            extend: false,
        });
        assert_eq!(s.text_cursor.byte_pos, 0);
        s.apply_action(Action::MoveTextCursor {
            kind: TextMoveKind::Right,
            extend: false,
        });
        s.apply_action(Action::MoveTextCursor {
            kind: TextMoveKind::Right,
            extend: false,
        });
        assert_eq!(s.text_cursor.byte_pos, "하나".len());
        s.apply_action(Action::DeleteTextForward);
        assert_eq!(
            target_text(&s, target),
            "하나둘😀 중간 end",
            "forward delete failed for {target:?}"
        );

        // Ctrl+Right skips "둘😀" (Word + Punct? '둘' is Word, '😀' is Punct) -> move past "둘"
        s.apply_action(Action::MoveTextCursor {
            kind: TextMoveKind::WordRight,
            extend: false,
        });
        s.apply_action(Action::MoveTextCursor {
            kind: TextMoveKind::Right,
            extend: false,
        });
        // Now right after '😀'; Backspace removes 4-byte emoji cleanly on UTF-8 boundary
        s.apply_action(Action::BackspaceText);
        assert_eq!(
            target_text(&s, target),
            "하나둘 중간 end",
            "4-byte emoji backspace failed for {target:?}"
        );

        // End moves to exact byte len
        s.apply_action(Action::MoveTextCursor {
            kind: TextMoveKind::End,
            extend: false,
        });
        assert_eq!(s.text_cursor.byte_pos, target_text(&s, target).len());
    }

    let _ = fs::remove_dir_all(&ws);
}

#[test]
fn shift_selection_clipboard_copy_cut_paste_and_multiline_up_down() {
    let _env_read = crate::common::env_read_guard();
    let ws = temp_ws("selection_multiline");
    create_gen09_sample_project(&ws).expect("create sample");
    let mut s = WorkbenchState::load_workspace_with_lang(Some(&ws), Some("ko"));

    // 1. Shift selection + Copy / Cut / Paste in ShotTitle (single-line)
    s.apply_action(Action::FocusTextInput(TextInputTarget::ShotTitle));
    s.apply_action(Action::SelectAllText);
    s.apply_action(Action::CommitText("노아 방주 장면".to_string()));

    // Move Home -> WordRight -> select "노아" with Shift+Home -> Copy -> End -> Paste
    s.apply_action(Action::MoveTextCursor {
        kind: TextMoveKind::Home,
        extend: false,
    });
    s.apply_action(Action::MoveTextCursor {
        kind: TextMoveKind::WordRight,
        extend: true,
    });
    s.apply_action(Action::CopyText);
    assert_eq!(s.text_cursor.internal_clipboard, "노아");

    // Cut "노아" -> leaves " 방주 장면", paste at end -> " 방주 장면노아"
    s.apply_action(Action::CutText);
    assert_eq!(target_text(&s, TextInputTarget::ShotTitle), " 방주 장면");
    s.apply_action(Action::MoveTextCursor {
        kind: TextMoveKind::End,
        extend: false,
    });
    s.apply_action(Action::PasteText);
    assert_eq!(target_text(&s, TextInputTarget::ShotTitle), " 방주 장면노아");

    // Pasting multiline clipboard into single-line field flattens '\n' to ' '
    s.text_cursor.internal_clipboard = "A\nB".to_string();
    s.apply_action(Action::SelectAllText);
    s.apply_action(Action::PasteText);
    assert_eq!(target_text(&s, TextInputTarget::ShotTitle), "A B");

    // 2. Multiline RemarkInput: Up/Down preserving preferred_col + line-local Home/End + Shift+Enter mid-line
    s.apply_action(Action::FocusTextInput(TextInputTarget::RemarkInput));
    s.apply_action(Action::CommitText("가나다라마바\n짧\n1234567890".to_string()));

    // Cursor at end of line 3 ("1234567890", col 10). Move Left 5 -> col 5 ("12345|67890")
    for _ in 0..5 {
        s.apply_action(Action::MoveTextCursor {
            kind: TextMoveKind::Left,
            extend: false,
        });
    }
    // Up -> line 2 ("짧", len 1 char) -> clamped to end of "짧"
    s.apply_action(Action::MoveTextCursor {
        kind: TextMoveKind::Up,
        extend: false,
    });
    assert_eq!(s.text_cursor.byte_pos, "가나다라마바\n짧".len());
    // Up again -> line 1 ("가나다라마바") -> restores preferred_col = 5 ("가나다라마|바")!
    s.apply_action(Action::MoveTextCursor {
        kind: TextMoveKind::Up,
        extend: false,
    });
    assert_eq!(s.text_cursor.byte_pos, "가나다라마".len());
    s.apply_action(Action::CommitText("★".to_string()));
    assert_eq!(s.remarks.input_text, "가나다라마★바\n짧\n1234567890");

    // Down twice -> line 3; line-local Home goes to start of line 3 (not byte 0)
    s.apply_action(Action::MoveTextCursor {
        kind: TextMoveKind::Down,
        extend: false,
    });
    s.apply_action(Action::MoveTextCursor {
        kind: TextMoveKind::Down,
        extend: false,
    });
    s.apply_action(Action::MoveTextCursor {
        kind: TextMoveKind::Home,
        extend: false,
    });
    assert_eq!(s.text_cursor.byte_pos, "가나다라마★바\n짧\n".len());
    s.apply_action(Action::CommitText(">".to_string()));
    assert_eq!(s.remarks.input_text, "가나다라마★바\n짧\n>1234567890");

    // DocHome jumps to byte 0; Shift+End selects whole first line
    s.apply_action(Action::MoveTextCursor {
        kind: TextMoveKind::DocHome,
        extend: false,
    });
    assert_eq!(s.text_cursor.byte_pos, 0);
    s.apply_action(Action::MoveTextCursor {
        kind: TextMoveKind::End,
        extend: true,
    });
    s.apply_action(Action::CopyText);
    assert_eq!(s.text_cursor.internal_clipboard, "가나다라마★바");

    let _ = fs::remove_dir_all(&ws);
}

#[test]
fn korean_ime_preedit_mid_string_move_mouse_click_external_save_and_tab_save() {
    let _env_read = crate::common::env_read_guard();
    let ws = temp_ws("ime_mouse_ext_tab");
    create_gen09_sample_project(&ws).expect("create sample");
    let proj_path = ws.join(PROJECT_V4_FILENAME);
    let mut s = WorkbenchState::load_workspace_with_lang(Some(&ws), Some("ko"));
    let s0_id = s.current_shot().unwrap().id.clone();

    let mut fs_sys = crate::common::font_system();
    let mut swash = SwashCache::new();
    let mut controls = Controls::default();
    let (w, h) = (1366usize, 840usize);
    let mut buf = vec![0u32; w * h];

    // 1. Korean IME preedit mid-string + arrow move + render without panic
    s.apply_action(Action::SelectTab(WorkbenchTab::Main as usize));
    s.apply_action(Action::FocusTextInput(TextInputTarget::RemarkInput));
    s.apply_action(Action::CommitText("안녕하세요".to_string()));
    // Move left 2 chars -> "안녕하|세요" (byte 9)
    s.apply_action(Action::MoveTextCursor {
        kind: TextMoveKind::Left,
        extend: false,
    });
    s.apply_action(Action::MoveTextCursor {
        kind: TextMoveKind::Left,
        extend: false,
    });
    assert_eq!(s.text_cursor.byte_pos, "안녕하".len());
    s.apply_action(Action::SetImePreedit(Some("하".to_string())));
    render_to_buffer(&s, &mut controls, &mut fs_sys, &mut swash, &mut buf, w, h);

    // Moving left during Korean IME preedit clears preedit and lands cleanly on UTF-8 boundary
    s.apply_action(Action::MoveTextCursor {
        kind: TextMoveKind::Left,
        extend: false,
    });
    assert_eq!(s.ime_preedit, None);
    assert_eq!(s.text_cursor.byte_pos, "안녕".len());
    s.apply_action(Action::CommitText("!".to_string()));
    assert_eq!(s.remarks.input_text, "안녕!하세요");

    // 2. Mouse click positioning in single-line RemarkInput & multiline popover
    render_to_buffer(&s, &mut controls, &mut fs_sys, &mut swash, &mut buf, w, h);
    let rem_zone = controls
        .text_zones
        .iter()
        .rev()
        .find(|z| z.target == TextInputTarget::RemarkInput)
        .expect("RemarkInput TextZone registered")
        .clone();
    let mid_y = (rem_zone.rect[1] + rem_zone.rect[3]) * 0.5;
    // Click left edge -> byte 0
    let act_start = controls.resolve_text_click(
        &mut fs_sys,
        TextInputTarget::RemarkInput,
        rem_zone.rect[0] + 1.0,
        mid_y,
        false,
    );
    s.apply_action(act_start);
    assert_eq!(s.text_cursor.byte_pos, 0, "left-edge click must land at byte 0");

    // Click middle of rendered text -> strictly inside 0 < pos < len on UTF-8 boundary
    let text_w = controls.width(&mut fs_sys, "안녕!하세요");
    let act_mid = controls.resolve_text_click(
        &mut fs_sys,
        TextInputTarget::RemarkInput,
        rem_zone.text_x + text_w * 0.45,
        mid_y,
        false,
    );
    s.apply_action(act_mid);
    assert!(
        s.text_cursor.byte_pos > 0 && s.text_cursor.byte_pos < s.remarks.input_text.len(),
        "mid-text click must land strictly inside string, got {}",
        s.text_cursor.byte_pos
    );
    assert!(s.remarks.input_text.is_char_boundary(s.text_cursor.byte_pos));

    // Drag to far right extends selection to end
    let drag_end = controls
        .resolve_text_drag(
            &mut fs_sys,
            TextInputTarget::RemarkInput,
            rem_zone.rect[2] - 2.0,
            mid_y,
        )
        .expect("resolve_text_drag");
    s.apply_action(drag_end);
    assert!(s.text_cursor.anchor.is_some(), "drag must create selection");
    assert_eq!(s.text_cursor.byte_pos, s.remarks.input_text.len());

    // Multiline popover click: put 2 lines in RemarkInput, render, click line 1 vs line 2
    s.apply_action(Action::SelectAllText);
    s.apply_action(Action::CommitText("첫번째줄입니다\n두번째줄입니다".to_string()));
    render_to_buffer(&s, &mut controls, &mut fs_sys, &mut swash, &mut buf, w, h);
    let pop_zone = controls
        .text_zones
        .iter()
        .rev()
        .find(|z| z.target == TextInputTarget::RemarkInput && z.multiline)
        .expect("multiline popover TextZone registered")
        .clone();
    let act_line1 = controls.resolve_text_click(
        &mut fs_sys,
        TextInputTarget::RemarkInput,
        pop_zone.text_x + 24.0,
        pop_zone.text_y + 4.0,
        false,
    );
    s.apply_action(act_line1);
    let line1_end = "첫번째줄입니다".len();
    assert!(
        s.text_cursor.byte_pos <= line1_end,
        "line 1 click must land on line 1 (<= {line1_end}), got {}",
        s.text_cursor.byte_pos
    );
    let act_line2 = controls.resolve_text_click(
        &mut fs_sys,
        TextInputTarget::RemarkInput,
        pop_zone.text_x + 24.0,
        pop_zone.text_y + 24.0,
        false,
    );
    s.apply_action(act_line2);
    assert!(
        s.text_cursor.byte_pos > line1_end,
        "line 2 click must land on line 2 (> {line1_end}), got {}",
        s.text_cursor.byte_pos
    );

    // 3. Mid-string edit in ShotTitle + Tab to RemarkInput still persists to disk (0.0.22 invariant!)
    s.apply_action(Action::SelectTab(WorkbenchTab::Chapter as usize));
    s.dispatch_click_with_blur_remap(Action::FocusTextInput(TextInputTarget::ShotTitle));
    s.apply_action(Action::SelectAllText);
    s.apply_action(Action::CommitText("앞뒤".to_string()));
    s.apply_action(Action::MoveTextCursor {
        kind: TextMoveKind::Left,
        extend: false,
    });
    s.apply_action(Action::CommitText("중간".to_string()));
    assert_eq!(s.current_shot().unwrap().title, "앞중간뒤");
    assert!(s.dirty);
    // Simulate Tab -> RemarkInput
    s.dispatch_click_with_blur_remap(Action::FocusTextInput(TextInputTarget::RemarkInput));
    assert!(!s.dirty, "Tab from ShotTitle to RemarkInput must persist edit");
    let on_disk = ProjectV4::load(&proj_path).expect("load project");
    assert_eq!(on_disk.shot(&s0_id).unwrap().title, "앞중간뒤");

    // 4. External save shortening ShotTitle clamps cursor safely on UTF-8 boundary
    s.apply_action(Action::BlurTextInput);
    s.text_cursor.target = Some(TextInputTarget::ShotTitle);
    s.text_cursor.byte_pos = 999;
    s.text_cursor.anchor = Some(500);
    let mut ext = ProjectV4::load(&proj_path).expect("load ext");
    ext.shot_mut(&s0_id).unwrap().title = "짧음".to_string();
    ext.save_atomic(&proj_path).expect("save ext");
    assert!(s.poll_external_disk_changes(), "external reload must run");
    assert_eq!(s.current_shot().unwrap().title, "짧음");
    // Re-focus ShotTitle, test manual out-of-range byte clamp + edit
    s.apply_action(Action::FocusTextInput(TextInputTarget::ShotTitle));
    assert_eq!(s.text_cursor.byte_pos, "짧음".len());
    s.text_cursor.byte_pos = 4; // intentionally mid-UTF-8 byte of '음' (bytes 3..6)
    s.clamp_active_text_cursor();
    assert_eq!(s.text_cursor.byte_pos, 3, "must floor mid-UTF-8 byte to char boundary");
    s.apply_action(Action::CommitText("!".to_string()));
    assert_eq!(s.current_shot().unwrap().title, "짧!음");

    let _ = fs::remove_dir_all(&ws);
}

#[test]
fn ime_preedit_commit_and_dedup_on_send_other_field_same_field_tab_and_blur() {
    let _env_read = crate::common::env_read_guard();
    let ws = temp_ws("ime_commit_dedup");
    create_gen09_sample_project(&ws).expect("create sample");
    let proj_path = ws.join(PROJECT_V4_FILENAME);
    let mut s = WorkbenchState::load_workspace_with_lang(Some(&ws), Some("ko"));
    let s0_id = s.current_shot().unwrap().id.clone();

    let mut fs_sys = crate::common::font_system();
    let mut swash = SwashCache::new();
    let mut controls = Controls::default();
    let (w, h) = (1366usize, 840usize);
    let mut buf = vec![0u32; w * h];

    // 1a. RemarkInput "한" + SetImePreedit("글") -> click Send -> late CommitText("글") => "한글" once
    s.apply_action(Action::SelectTab(WorkbenchTab::Main as usize));
    s.apply_action(Action::FocusTextInput(TextInputTarget::RemarkInput));
    s.apply_action(Action::CommitText("한".to_string()));
    s.apply_action(Action::SetImePreedit(Some("글".to_string())));
    s.dispatch_click_with_blur_remap(Action::SubmitRemark);
    s.apply_action(Action::SetImePreedit(None));
    s.apply_action(Action::CommitText("글".to_string()));
    let last_rem = s.remarks.items.last().expect("submitted remark");
    assert_eq!(last_rem.text, "한글", "Send during IME preedit must keep '한글' once");
    assert!(s.remarks.input_text.is_empty());

    // 1b. ShotTitle "제목" + SetImePreedit("한") -> click ShotPrompt -> late CommitText("한")
    //     => ShotTitle on disk has "제목한" and ShotPrompt does NOT receive "한"
    s.apply_action(Action::SelectTab(WorkbenchTab::Chapter as usize));
    s.dispatch_click_with_blur_remap(Action::FocusTextInput(TextInputTarget::ShotTitle));
    s.apply_action(Action::SelectAllText);
    s.apply_action(Action::CommitText("제목".to_string()));
    let orig_prompt = s.current_shot().unwrap().direction.clone();
    s.apply_action(Action::SetImePreedit(Some("한".to_string())));
    s.dispatch_click_with_blur_remap(Action::FocusTextInput(TextInputTarget::ShotPrompt));
    s.apply_action(Action::SetImePreedit(None));
    s.apply_action(Action::CommitText("한".to_string()));
    assert_eq!(s.current_shot().unwrap().title, "제목한");
    assert_eq!(s.current_shot().unwrap().direction, orig_prompt, "late IME commit must not leak into ShotPrompt");
    let on_disk = ProjectV4::load(&proj_path).expect("load disk");
    assert_eq!(on_disk.shot(&s0_id).unwrap().title, "제목한");

    // 1c. ShotTitle "abc", cursor at 0, SetImePreedit("가") -> click end of same ShotTitle -> late CommitText("가") -> CommitText("나")
    //     => "가" stays at byte 0 once, "나" goes at clicked position ("가abc나")
    s.dispatch_click_with_blur_remap(Action::FocusTextInput(TextInputTarget::ShotTitle));
    s.apply_action(Action::SelectAllText);
    s.apply_action(Action::CommitText("abc".to_string()));
    s.apply_action(Action::MoveTextCursor { kind: TextMoveKind::Home, extend: false });
    s.apply_action(Action::SetImePreedit(Some("가".to_string())));
    render_to_buffer(&s, &mut controls, &mut fs_sys, &mut swash, &mut buf, w, h);
    let title_zone = controls
        .text_zones
        .iter()
        .rev()
        .find(|z| z.target == TextInputTarget::ShotTitle)
        .expect("ShotTitle TextZone")
        .clone();
    let click_end = controls.resolve_text_click(
        &mut fs_sys,
        TextInputTarget::ShotTitle,
        title_zone.rect[2] - 4.0,
        (title_zone.rect[1] + title_zone.rect[3]) * 0.5,
        false,
    );
    s.dispatch_click_with_blur_remap(click_end);
    s.apply_action(Action::SetImePreedit(None));
    s.apply_action(Action::CommitText("가".to_string()));
    s.apply_action(Action::CommitText("나".to_string()));
    assert_eq!(
        s.current_shot().unwrap().title,
        "가abc나",
        "preedit '가' must commit at byte 0 once and '나' at clicked end"
    );

    // 1d. Tab from ShotTitle during IME preedit commits and persists to disk without leaking into RemarkInput
    s.apply_action(Action::SetImePreedit(Some("끝".to_string())));
    s.dispatch_click_with_blur_remap(Action::FocusTextInput(TextInputTarget::RemarkInput));
    s.apply_action(Action::SetImePreedit(None));
    s.apply_action(Action::CommitText("끝".to_string()));
    let on_disk2 = ProjectV4::load(&proj_path).expect("load disk2");
    assert_eq!(on_disk2.shot(&s0_id).unwrap().title, "가abc나끝");
    assert!(s.remarks.input_text.is_empty());

    let _ = fs::remove_dir_all(&ws);
}

#[test]
fn scroll_stability_wrapped_visual_navigation_word_delete_and_text_undo() {
    let _env_read = crate::common::env_read_guard();
    let ws = temp_ws("scroll_wrap_undo");
    create_gen09_sample_project(&ws).expect("create sample");
    let mut s = WorkbenchState::load_workspace_with_lang(Some(&ws), Some("ko"));

    let mut fs_sys = crate::common::font_system();
    let mut swash = SwashCache::new();
    let mut controls = Controls::default();
    let (w, h) = (1366usize, 840usize);
    let mut buf = vec![0u32; w * h];

    // 2. Horizontal scroll stability on LicoSessionInput click: scroll_x MUST NOT jump on click!
    s.apply_action(Action::SelectTab(WorkbenchTab::Main as usize));
    s.apply_action(Action::FocusTextInput(TextInputTarget::LicoSessionInput));
    s.apply_action(Action::SelectAllText);
    s.apply_action(Action::CommitText("abcdefghijklmnopqrstuvwxyz0123456789".to_string()));
    render_to_buffer(&s, &mut controls, &mut fs_sys, &mut swash, &mut buf, w, h);
    let (sx1, _) = controls.text_scroll.get(&TextInputTarget::LicoSessionInput).copied().unwrap_or((0.0, 0.0));
    assert!(sx1 > 10.0, "long LicoSessionInput must scroll horizontally, got sx1={sx1}");

    let lico_zone = controls
        .text_zones
        .iter()
        .rev()
        .find(|z| z.target == TextInputTarget::LicoSessionInput)
        .expect("LicoSessionInput zone")
        .clone();
    let mid_x = (lico_zone.rect[0] + lico_zone.rect[2]) * 0.5;
    let mid_y = (lico_zone.rect[1] + lico_zone.rect[3]) * 0.5;
    let click_mid = controls.resolve_text_click(&mut fs_sys, TextInputTarget::LicoSessionInput, mid_x, mid_y, false);
    s.dispatch_click_with_blur_remap(click_mid);
    assert_eq!(s.text_cursor.anchor, None, "single click must not select text");
    render_to_buffer(&s, &mut controls, &mut fs_sys, &mut swash, &mut buf, w, h);
    let (sx2, _) = controls.text_scroll.get(&TextInputTarget::LicoSessionInput).copied().unwrap_or((0.0, 0.0));
    assert!(
        (sx2 - sx1).abs() < 0.01,
        "clicking visible text in scrolled input must NOT jump scroll_x (before={sx1}, after={sx2})"
    );

    // 3. Soft-wrapped ShotPrompt (ZERO '\n' chars): Home/End/Up/Down follow visual layout runs!
    s.apply_action(Action::SelectTab(WorkbenchTab::Chapter as usize));
    s.dispatch_click_with_blur_remap(Action::FocusTextInput(TextInputTarget::ShotPrompt));
    s.apply_action(Action::SelectAllText);
    let long_prompt = "Clear warm morning sunlight streams across the wide mountain ridge while gentle breeze moves tall grass and soft clouds drift past ancient dark stones in peaceful silence without any newline breaks anywhere in this paragraph.";
    assert!(!long_prompt.contains('\n'));
    s.apply_action(Action::CommitText(long_prompt.to_string()));
    render_to_buffer(&s, &mut controls, &mut fs_sys, &mut swash, &mut buf, w, h);

    // Go to byte 0, press End -> stops at end of visual line 1 (strictly < full length!)
    s.apply_action(Action::MoveTextCursor { kind: TextMoveKind::DocHome, extend: false });
    assert_eq!(s.text_cursor.byte_pos, 0);
    s.apply_action(Action::MoveTextCursor { kind: TextMoveKind::End, extend: false });
    let line1_end = s.text_cursor.byte_pos;
    assert!(
        line1_end > 10 && line1_end < long_prompt.len(),
        "End on visual line 1 must stop at line 1 end, not doc end (got {line1_end} / {})",
        long_prompt.len()
    );

    // Move to middle of line 1, press Down -> lands on visual line 2 (strictly between line1_end and doc end)
    s.apply_action(Action::MoveTextCursor { kind: TextMoveKind::Home, extend: false });
    assert_eq!(s.text_cursor.byte_pos, 0);
    for _ in 0..12 {
        s.apply_action(Action::MoveTextCursor { kind: TextMoveKind::Right, extend: false });
    }
    let line1_mid = s.text_cursor.byte_pos;
    s.apply_action(Action::MoveTextCursor { kind: TextMoveKind::Down, extend: false });
    let line2_pos = s.text_cursor.byte_pos;
    assert!(
        line2_pos > line1_end && line2_pos < long_prompt.len(),
        "Down from visual line 1 must land on visual line 2 (got {line2_pos}, line1_end={line1_end})"
    );
    // Home on visual line 2 goes to start of visual line 2 (NOT byte 0!)
    s.apply_action(Action::MoveTextCursor { kind: TextMoveKind::Home, extend: false });
    assert!(
        s.text_cursor.byte_pos >= line1_end && s.text_cursor.byte_pos > 0,
        "Home on visual line 2 must go to visual line 2 start, not byte 0 (got {})",
        s.text_cursor.byte_pos
    );
    // Up from visual line 2 returns to visual line 1 (<= line1_end)
    s.apply_action(Action::MoveTextCursor { kind: TextMoveKind::Up, extend: false });
    assert!(
        s.text_cursor.byte_pos <= line1_end,
        "Up from visual line 2 must land on visual line 1 (got {}, line1_end={line1_end}, line1_mid={line1_mid})",
        s.text_cursor.byte_pos
    );

    // 4. P3: Ctrl+Backspace / Ctrl+Delete (word delete) & Ctrl+Z / Ctrl+Y (text undo/redo)
    s.dispatch_click_with_blur_remap(Action::FocusTextInput(TextInputTarget::RemarkInput));
    s.apply_action(Action::CommitText("하나 둘 셋".to_string()));
    s.apply_action(Action::DeleteTextWord { forward: false });
    assert_eq!(s.remarks.input_text, "하나 둘 ");
    s.apply_action(Action::MoveTextCursor { kind: TextMoveKind::Home, extend: false });
    s.apply_action(Action::DeleteTextWord { forward: true });
    assert_eq!(s.remarks.input_text, " 둘 ");

    // Select all -> Backspace -> Ctrl+Z restores -> Ctrl+Y redoes
    s.apply_action(Action::SelectAllText);
    s.apply_action(Action::BackspaceText);
    assert_eq!(s.remarks.input_text, "");
    s.apply_action(Action::TextUndo);
    assert_eq!(s.remarks.input_text, " 둘 ");
    s.apply_action(Action::TextUndo);
    assert_eq!(s.remarks.input_text, "하나 둘 ");
    s.apply_action(Action::TextUndo);
    assert_eq!(s.remarks.input_text, "하나 둘 셋");
    s.apply_action(Action::TextRedo);
    assert_eq!(s.remarks.input_text, "하나 둘 ");

    let _ = fs::remove_dir_all(&ws);
}
