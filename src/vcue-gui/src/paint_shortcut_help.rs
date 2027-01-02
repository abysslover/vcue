//! Interactive Shortcut Cheat-Sheet Overlay (`?` / `F1` / `[?]` header button).
//!
//! Displays 4 crisp sections over a translucent dark backdrop:
//! 1. Leave Remark (`[tab]` highlighted prominently in amber)
//! 2. Click Anything (`[/]` Click-Hint Mode)
//! 3. Global Shortcuts
//! 4. Current Tab Shortcuts (dynamically tailored to `state.active_tab` / Remarks drawer)

use crate::state::{WorkbenchState, WorkbenchTab};
use cosmic_text::{FontSystem, SwashCache};
use vcue_gui_primitives::{
    controls::{Action, Controls, Rect},
    pixels::{color_from_argb, rect, rect_border},
    ACCENT_AMBER, ACCENT_BLUE, BORDER, SURFACE, SURFACE_ALT, TEXT_PRIMARY,
};

fn tab_shortcut_rows(tab: WorkbenchTab, ko: bool, drawer_open: bool) -> Vec<(&'static str, &'static str)> {
    if drawer_open {
        return if ko {
            vec![
                ("[1-6]", "의견함 필터 전환 (전체 / 대기 / 진행 / 수정 / 답변 / 이전)"),
                ("[r]", "의견 목록 새로고침"),
                ("[w]", "선택 의견의 그 자리 다시 보기"),
                ("[v]", "선택 의견 다음 버전으로 가져오기"),
                ("[x]", "선택 의견 완료 처리"),
                ("[e]", "선택 의견 Lico 재전송"),
                ("[b / esc]", "의견함 닫기"),
            ]
        } else {
            vec![
                ("[1-6]", "Filter remarks (All / Waiting / In Progress / Fixed / Answered / Prior)"),
                ("[r]", "Refresh remarks from disk"),
                ("[w]", "Watch expanded remark spot"),
                ("[v]", "Carry forward expanded remark"),
                ("[x]", "Resolve expanded remark"),
                ("[e]", "Retry Lico dispatch for expanded remark"),
                ("[b / esc]", "Close remarks drawer"),
            ]
        };
    }

    match tab {
        WorkbenchTab::Main => {
            if ko {
                vec![
                    ("[r]", "반복 모드 순환 (전체 / 샷 / 구간)"),
                    ("[v]", "재생 속도 순환 (1x / 1/2x / 1/4x / 1/8x)"),
                    ("[, / .]", "재생 속도 한 단계 느리게 / 빠르게"),
                    ("[[] / []]", "구간 시작 / 끝 지정"),
                    ("[x]", "구간 해제"),
                    ("[h]", "영화 자막 토글"),
                    ("[e]", "이 샷의 인물 패널 토글"),
                    ("[p / n]", "이전 / 다음 샷 이동"),
                    ("[g / c]", "이동 입력 포커스 / 참조 복사"),
                ]
            } else {
                vec![
                    ("[r]", "Cycle loop mode (Chapter / Shot / Range)"),
                    ("[v]", "Cycle speed (1x / 1/2x / 1/4x / 1/8x)"),
                    ("[, / .]", "Step playback speed slower / faster"),
                    ("[[] / []]", "Set range In / Out"),
                    ("[x]", "Clear review range"),
                    ("[h]", "Toggle cinema subtitles"),
                    ("[e]", "Toggle Shot Characters strip"),
                    ("[p / n]", "Previous / Next shot"),
                    ("[g / c]", "Focus jump input / Copy review ref"),
                ]
            }
        }
        WorkbenchTab::Chapter => {
            if ko {
                vec![
                    ("[n]", "샷 추가"),
                    ("[e]", "대사 추가"),
                    ("[w]", "스크립트 불러오기"),
                    ("[j]", "다음 단계 (2. 인물)"),
                    ("[↑ / ↓]", "이전 / 다음 샷 선택"),
                ]
            } else {
                vec![
                    ("[n]", "Add shot"),
                    ("[e]", "Add line"),
                    ("[w]", "Import script"),
                    ("[j]", "Next step (2. Characters)"),
                    ("[↑ / ↓]", "Select previous / next shot"),
                ]
            }
        }
        WorkbenchTab::Characters => {
            if ko {
                vec![
                    ("[n]", "인물 추가"),
                    ("[e]", "시트 생성 (Mock)"),
                    ("[w]", "시트 변형 복제 (데모)"),
                    ("[x]", "시트 잠금 / 해제"),
                    ("[j]", "다음 단계 (3. 객체)"),
                    ("[↑ / ↓]", "이전 / 다음 인물 선택"),
                    ("[PgUp / PgDn]", "인물 목록 페이지 이동"),
                ]
            } else {
                vec![
                    ("[n]", "Add character"),
                    ("[e]", "Generate sheet (Mock)"),
                    ("[w]", "Fork variant (demo)"),
                    ("[x]", "Toggle sheet lock"),
                    ("[j]", "Next step (3. Objects)"),
                    ("[↑ / ↓]", "Select previous / next character"),
                    ("[PgUp / PgDn]", "Page character list"),
                ]
            }
        }
        WorkbenchTab::Objects => {
            if ko {
                vec![
                    ("[n / w / e]", "+ 건물 / + 의복/천 / + 소품 추가"),
                    ("[v]", "분류 순환"),
                    ("[x]", "정본 잠금 / 해제"),
                    ("[r]", "현재 샷 연결 / 해제"),
                    ("[p]", "참조 이미지 불러오기"),
                    ("[k]", "프로바이더 순환"),
                    ("[g]", "생성 요청"),
                    ("[j]", "다음 단계 (4. 블로킹)"),
                    ("[↑ / ↓]", "이전 / 다음 객체 선택"),
                ]
            } else {
                vec![
                    ("[n / w / e]", "Add Building / Cloth / Prop"),
                    ("[v]", "Cycle object category"),
                    ("[x]", "Toggle canonical lock"),
                    ("[r]", "Link / unlink current shot"),
                    ("[p]", "Import reference image"),
                    ("[k]", "Cycle generation provider"),
                    ("[g]", "Request generation"),
                    ("[j]", "Next step (4. Blocking)"),
                    ("[↑ / ↓]", "Select previous / next object"),
                ]
            }
        }
        WorkbenchTab::Blocking => {
            if ko {
                vec![
                    ("[n]", "키프레임 추가"),
                    ("[p]", "팬/줌 토글"),
                    ("[r]", "2D 애니메틱 렌더"),
                    ("[e]", "클립 MP4 가져오기"),
                    ("[w]", "인물 추가"),
                    ("[h]", "레인보우 경로 토글"),
                    ("[j]", "다음 단계 (5. 소리)"),
                    ("[↑ / ↓]", "이전 / 다음 샷 선택"),
                ]
            } else {
                vec![
                    ("[n]", "Add keyframe"),
                    ("[p]", "Toggle pan / zoom"),
                    ("[r]", "Render 2D animatic"),
                    ("[e]", "Import clip MP4"),
                    ("[w]", "Add blocking character"),
                    ("[h]", "Toggle rainbow path"),
                    ("[j]", "Next step (5. Audio)"),
                    ("[↑ / ↓]", "Select previous / next shot"),
                ]
            }
        }
        WorkbenchTab::Sound => {
            if ko {
                vec![
                    ("[n / x]", "대사 추가 / 선택 대사 삭제"),
                    ("[p]", "음성 WAV 불러오기"),
                    ("[e]", "음성 생성 (Mock)"),
                    ("[r]", "오디오 사전검사 실행"),
                    ("[v]", "오디오 출력 켜기 / 끄기"),
                    ("[w]", "BGM 생성 (Mock)"),
                    ("[j]", "다음 단계 (6. 영상)"),
                    ("[↑ / ↓]", "이전 / 다음 대사 선택"),
                ]
            } else {
                vec![
                    ("[n / x]", "Add line / Delete selected line"),
                    ("[p]", "Import voice WAV"),
                    ("[e]", "Generate voice (Mock)"),
                    ("[r]", "Run audio prefilter"),
                    ("[v]", "Toggle audio output"),
                    ("[w]", "Generate BGM (Mock)"),
                    ("[j]", "Next step (6. Video)"),
                    ("[↑ / ↓]", "Select previous / next line"),
                ]
            }
        }
        WorkbenchTab::Video => {
            if ko {
                vec![
                    ("[r]", "반복 모드 순환 (전체 / 샷 / 구간)"),
                    ("[v]", "재생 속도 순환 (1x / 1/2x / 1/4x / 1/8x)"),
                    ("[, / .]", "재생 속도 한 단계 느리게 / 빠르게"),
                    ("[[] / []]", "구간 시작 / 끝 지정"),
                    ("[x]", "구간 해제"),
                    ("[h]", "영화 자막 토글"),
                    ("[p / n]", "이전 / 다음 샷 이동"),
                    ("[g / c]", "이동 입력 포커스 / 참조 복사"),
                ]
            } else {
                vec![
                    ("[r]", "Cycle loop mode (Chapter / Shot / Range)"),
                    ("[v]", "Cycle speed (1x / 1/2x / 1/4x / 1/8x)"),
                    ("[, / .]", "Step playback speed slower / faster"),
                    ("[[] / []]", "Set range In / Out"),
                    ("[x]", "Clear review range"),
                    ("[h]", "Toggle cinema subtitles"),
                    ("[p / n]", "Previous / Next shot"),
                    ("[g / c]", "Focus jump input / Copy review ref"),
                ]
            }
        }
        WorkbenchTab::Export => {
            if ko {
                vec![
                    ("[w]", "초안 미리보기 내보내기"),
                    ("[e]", "최종 마스터 내보내기"),
                    ("[r]", "ComfyUI 드라이 런 대기열"),
                    ("[↑ / ↓]", "이전 / 다음 샷 선택"),
                ]
            } else {
                vec![
                    ("[w]", "Export draft preview"),
                    ("[e]", "Export final master"),
                    ("[r]", "Queue ComfyUI dry run"),
                    ("[↑ / ↓]", "Select previous / next shot"),
                ]
            }
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn draw_key_row(
    controls: &mut Controls,
    fs: &mut FontSystem,
    swash: &mut SwashCache,
    buf: &mut [u32],
    width: usize,
    height: usize,
    x: f32,
    y: f32,
    max_x: f32,
    key_lbl: &str,
    desc: &str,
    highlight_amber: bool,
) {
    let badge_w = (controls.width(fs, key_lbl) * 0.80 + 12.0).ceil().clamp(40.0, 128.0);
    let fill = if highlight_amber { ACCENT_AMBER } else { SURFACE_ALT };
    let border_col = if highlight_amber { ACCENT_AMBER } else { BORDER };
    let key_ink = if highlight_amber { 0xFF0A_0D12 } else { ACCENT_AMBER };
    rect(buf, width, height, x as i32, y as i32, badge_w as i32, 18, fill);
    rect_border(buf, width, height, x as i32, y as i32, badge_w as i32, 18, 1, border_col);
    controls.text_styled(
        fs,
        swash,
        buf,
        width,
        height,
        x + 6.0,
        y + 2.0,
        (x + badge_w - 2.0) as i32,
        key_lbl,
        true,
        74,
        color_from_argb(key_ink),
    );
    controls.text_styled(
        fs,
        swash,
        buf,
        width,
        height,
        x + badge_w + 8.0,
        y + 2.0,
        max_x as i32,
        desc,
        highlight_amber,
        78,
        color_from_argb(TEXT_PRIMARY),
    );
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn paint_shortcut_help_overlay(
    state: &WorkbenchState,
    controls: &mut Controls,
    fs: &mut FontSystem,
    swash: &mut SwashCache,
    buf: &mut [u32],
    width: usize,
    height: usize,
) {
    let i18n = &state.i18n;
    let ko = i18n.active_code() == "ko";

    // Dim backdrop; clicking outside modal closes help overlay.
    for px in buf.iter_mut() {
        let r = ((*px >> 16) & 0xFF) / 4;
        let g = ((*px >> 8) & 0xFF) / 4;
        let b = (*px & 0xFF) / 4;
        *px = 0xFF00_0000 | (r << 16) | (g << 8) | b;
    }
    controls.target(
        [0.0, 0.0, width as f32, height as f32],
        Action::ToggleShortcutHelp,
    );

    let wf = width as f32;
    let hf = height as f32;
    let mw = (wf - 80.0).clamp(640.0, 960.0);
    let mh = (hf - 80.0).clamp(460.0, 660.0);
    let mx0 = ((wf - mw) * 0.5).max(16.0);
    let my0 = ((hf - mh) * 0.5).max(16.0);
    let modal: Rect = [mx0, my0, mx0 + mw, my0 + mh];

    rect(buf, width, height, mx0 as i32, my0 as i32, mw as i32, mh as i32, SURFACE);
    rect_border(buf, width, height, mx0 as i32, my0 as i32, mw as i32, mh as i32, 2, ACCENT_BLUE);

    let close_lbl = i18n.t("shortcut_help.close_btn");
    let close_w = (controls.width(fs, close_lbl) + 18.0).ceil().max(84.0);
    controls.text_styled(
        fs,
        swash,
        buf,
        width,
        height,
        mx0 + 18.0,
        my0 + 14.0,
        (modal[2] - close_w - 24.0) as i32,
        i18n.t("shortcut_help.title"),
        true,
        106,
        color_from_argb(TEXT_PRIMARY),
    );
    controls.button(
        fs,
        swash,
        buf,
        width,
        height,
        [modal[2] - close_w - 14.0, my0 + 10.0, modal[2] - 14.0, my0 + 36.0],
        close_lbl,
        SURFACE_ALT,
        color_from_argb(TEXT_PRIMARY),
        Action::ToggleShortcutHelp,
    );

    let x0 = mx0 + 18.0;
    let x1 = modal[2] - 18.0;
    let inner_w = x1 - x0;
    let mid_x = x0 + inner_w * 0.52;
    let mut y = my0 + 48.0;

    // Section 1: Leave Remark (highlighted [tab] box)
    let rem_h = 98.0;
    rect(buf, width, height, x0 as i32, y as i32, inner_w as i32, rem_h as i32, 0xFF23_1B10);
    rect_border(buf, width, height, x0 as i32, y as i32, inner_w as i32, rem_h as i32, 1, ACCENT_AMBER);
    controls.text_styled(
        fs,
        swash,
        buf,
        width,
        height,
        x0 + 12.0,
        y + 8.0,
        (x1 - 12.0) as i32,
        i18n.t("shortcut_help.sec_remark"),
        true,
        88,
        color_from_argb(ACCENT_AMBER),
    );
    let remark_left: [(&str, &str, bool); 3] = if ko {
        [
            ("[tab]", "어디서든 의견 입력창으로 즉시 이동", true),
            ("[enter]", "의견 바로 남기기", false),
            ("[shift+enter]", "의견 입력창 줄바꿈", false),
        ]
    } else {
        [
            ("[tab]", "Jump to Remark input from anywhere", true),
            ("[enter]", "Send remark immediately", false),
            ("[shift+enter]", "Insert newline in remark input", false),
        ]
    };
    let remark_right: [(&str, &str); 3] = if ko {
        [
            ("[a]", "대상 전환 (영상 / 음성 / 음악)"),
            ("[u]", "Lico 세션 선택 열기 / 닫기"),
            ("[b]", "의견함 서랍 열기 / 닫기"),
        ]
    } else {
        [
            ("[a]", "Cycle about (Video / Voice / Music)"),
            ("[u]", "Toggle Lico session picker"),
            ("[b]", "Toggle Remarks board drawer"),
        ]
    };
    for (idx, (k, d, hi)) in remark_left.into_iter().enumerate() {
        draw_key_row(
            controls, fs, swash, buf, width, height, x0 + 12.0,
            y + 30.0 + idx as f32 * 22.0, mid_x - 8.0, k, d, hi,
        );
    }
    for (idx, (k, d)) in remark_right.into_iter().enumerate() {
        draw_key_row(
            controls, fs, swash, buf, width, height, mid_x + 8.0,
            y + 30.0 + idx as f32 * 22.0, x1 - 12.0, k, d, false,
        );
    }
    y += rem_h + 10.0;

    // Section 2: Click Anything ([/])
    let hint_h = 62.0;
    rect(buf, width, height, x0 as i32, y as i32, inner_w as i32, hint_h as i32, 0xFF13_1C29);
    rect_border(buf, width, height, x0 as i32, y as i32, inner_w as i32, hint_h as i32, 1, ACCENT_BLUE);
    controls.text_styled(
        fs,
        swash,
        buf,
        width,
        height,
        x0 + 12.0,
        y + 7.0,
        (x1 - 12.0) as i32,
        i18n.t("shortcut_help.sec_hints"),
        true,
        88,
        color_from_argb(ACCENT_BLUE),
    );
    controls.text_wrapped(
        fs,
        swash,
        buf,
        width,
        height,
        x0 + 12.0,
        y + 26.0,
        inner_w - 24.0,
        y + hint_h - 4.0,
        i18n.t("shortcut_help.hint_desc"),
        false,
        80,
        color_from_argb(TEXT_PRIMARY),
    );
    y += hint_h + 12.0;

    // Sections 3 & 4 side by side: Global Shortcuts (left) | Current Tab Shortcuts (right)
    let col_gap = 16.0;
    let col_w = (inner_w - col_gap) * 0.5;
    let left_x = x0;
    let right_x = x0 + col_w + col_gap;

    controls.text_styled(
        fs,
        swash,
        buf,
        width,
        height,
        left_x,
        y,
        (left_x + col_w) as i32,
        i18n.t("shortcut_help.sec_global"),
        true,
        88,
        color_from_argb(TEXT_PRIMARY),
    );
    let tab_sec_title = format!(
        "{} ({})",
        i18n.t("shortcut_help.sec_tab"),
        if state.remarks.show_drawer {
            i18n.t("remarks.board.title")
        } else {
            i18n.t(state.active_tab.label_key())
        }
    );
    controls.text_styled(
        fs,
        swash,
        buf,
        width,
        height,
        right_x,
        y,
        x1 as i32,
        &tab_sec_title,
        true,
        88,
        color_from_argb(TEXT_PRIMARY),
    );
    let rows_y = y + 24.0;

    let globals: [(&str, &str); 14] = if ko {
        [
            ("[0 / 1-8]", "탭 전환 (보기 / 기획 .. 내보내기)"),
            ("[space]", "재생 / 일시정지"),
            ("[← / →]", "1프레임 이동 (Ctrl: 1초)"),
            ("[f]", "영상 전체 화면 확대 / 복귀"),
            ("[i]", "기획안 (.md) 불러오기"),
            ("[o]", "프로젝트 폴더 열기"),
            ("[l]", "언어 전환 (한국어 / EN)"),
            ("[d]", "진단 창 열기 / 닫기"),
            ("[t]", "테마 전환"),
            ("[m]", "결함 구간 표시"),
            ("[z / y]", "실행 취소 / 다시 실행"),
            ("[s]", "저장"),
            ("[/]", "클릭 힌트 모드 켜기 / 끄기"),
            ("[? / F1 / esc]", "단축키 안내 / 취소 및 닫기"),
        ]
    } else {
        [
            ("[0 / 1-8]", "Switch tabs (Watch / Plan .. Export)"),
            ("[space]", "Play / Pause"),
            ("[← / →]", "Step 1 frame (Ctrl: 1 sec)"),
            ("[f]", "Toggle expanded video pane"),
            ("[i]", "Import plan (.md)"),
            ("[o]", "Open project folder"),
            ("[l]", "Cycle language (EN / KO)"),
            ("[d]", "Toggle diagnostics overlay"),
            ("[t]", "Cycle theme"),
            ("[m]", "Mark defect range"),
            ("[z / y]", "Undo / Redo"),
            ("[s]", "Save timeline"),
            ("[/]", "Toggle Click-Hint Mode"),
            ("[? / F1 / esc]", "Toggle help / Cancel or close"),
        ]
    };

    for (idx, (k, d)) in globals.into_iter().enumerate() {
        let ry = rows_y + idx as f32 * 22.0;
        if ry + 18.0 > modal[3] - 12.0 {
            break;
        }
        draw_key_row(
            controls, fs, swash, buf, width, height, left_x, ry, left_x + col_w, k, d,
            matches!(k, "[/]" | "[? / F1 / esc]"),
        );
    }

    let tab_rows = tab_shortcut_rows(state.active_tab, ko, state.remarks.show_drawer);
    for (idx, (k, d)) in tab_rows.into_iter().enumerate() {
        let ry = rows_y + idx as f32 * 22.0;
        if ry + 18.0 > modal[3] - 12.0 {
            break;
        }
        draw_key_row(
            controls, fs, swash, buf, width, height, right_x, ry, x1, k, d, false,
        );
    }
}
