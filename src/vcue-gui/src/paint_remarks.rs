//! V8/V10 Always-Visible Remarks Dock Bar (36px directly above footer on every tab) with
//! compact `Lico:` target session input; re-exports the V14 Bulletin Board Drawer Overlay
//! from `paint_remarks_board.rs`.

pub(crate) use crate::paint_remarks_board::paint_remarks_drawer_overlay;
use crate::state::WorkbenchState;
use cosmic_text::{FontSystem, SwashCache};
use vcue_gui_primitives::{
    controls::{Action, Controls, Rect, TextInputTarget},
    pixels::{color_from_argb, rect, rect_border},
    ACCENT_AMBER, ACCENT_BLUE, BORDER, STATUS_PASS, SURFACE, SURFACE_ALT, TEXT_MUTED, TEXT_PRIMARY,
};

pub(crate) const REMARKS_BAR_HEIGHT: f32 = 36.0;

/// Paint the compact 36px always-visible Remarks dock bar directly above the bottom footer.
#[allow(clippy::too_many_arguments)]
pub(crate) fn paint_remarks_bar(
    state: &WorkbenchState,
    controls: &mut Controls,
    fs: &mut FontSystem,
    swash: &mut SwashCache,
    buf: &mut [u32],
    width: usize,
    height: usize,
    bounds: Rect,
) {
    let i18n = &state.i18n;
    let (x0, y0, w, h) = (
        bounds[0] as i32,
        bounds[1] as i32,
        (bounds[2] - bounds[0]) as i32,
        (bounds[3] - bounds[1]) as i32,
    );
    rect(buf, width, height, x0, y0, w, h, SURFACE);
    rect_border(buf, width, height, x0, y0, w, h, 1, BORDER);

    let ctx_tag = state.format_current_remark_context_tag();
    let tag_w = (controls.width(fs, &ctx_tag) + 18.0).clamp(110.0, 220.0);
    let tag_rect: Rect = [
        bounds[0] + 6.0,
        bounds[1] + 6.0,
        bounds[0] + 6.0 + tag_w,
        bounds[3] - 6.0,
    ];
    rect(
        buf,
        width,
        height,
        tag_rect[0] as i32,
        tag_rect[1] as i32,
        (tag_rect[2] - tag_rect[0]) as i32,
        (tag_rect[3] - tag_rect[1]) as i32,
        0xFF1A_2638,
    );
    rect_border(
        buf,
        width,
        height,
        tag_rect[0] as i32,
        tag_rect[1] as i32,
        (tag_rect[2] - tag_rect[0]) as i32,
        (tag_rect[3] - tag_rect[1]) as i32,
        1,
        ACCENT_BLUE,
    );
    controls.text_styled(
        fs,
        swash,
        buf,
        width,
        height,
        tag_rect[0] + 7.0,
        tag_rect[1] + 4.0,
        (tag_rect[2] - 4.0) as i32,
        &ctx_tag,
        true,
        78,
        color_from_argb(ACCENT_BLUE),
    );

    let total_count = state.remarks.items.len();
    let replied_count = state.remarks.items.iter().filter(|r| r.reply.is_some()).count();
    let cnt_s = total_count.to_string();
    let rep_s = replied_count.to_string();
    let drawer_lbl = if replied_count > 0 {
        i18n.tf(
            "remarks.drawer_btn_replied",
            &[("count", &cnt_s), ("replied", &rep_s)],
        )
    } else {
        i18n.tf("remarks.drawer_btn", &[("count", &cnt_s)])
    };
    let drawer_w = (controls.width(fs, &drawer_lbl) + 20.0).clamp(108.0, 200.0);
    let send_w = 96.0;
    let drawer_x = bounds[2] - drawer_w - 6.0;
    let send_x = drawer_x - send_w - 6.0;

    let lico_lbl = i18n.t("remarks.lico_session_label");
    let lico_lbl_w = (controls.width(fs, lico_lbl) * 0.80 + 6.0).clamp(32.0, 56.0);
    let lico_box_w = if bounds[2] - bounds[0] >= 1000.0 {
        128.0
    } else {
        92.0
    };
    let lico_box_x1 = send_x - 6.0;
    let lico_box_x0 = (lico_box_x1 - lico_box_w).max(tag_rect[2] + 90.0);
    let lico_lbl_x = (lico_box_x0 - lico_lbl_w).max(tag_rect[2] + 40.0);

    controls.text_styled(
        fs,
        swash,
        buf,
        width,
        height,
        lico_lbl_x,
        bounds[1] + 10.0,
        lico_box_x0 as i32,
        lico_lbl,
        true,
        76,
        color_from_argb(if state.remarks.lico_session.is_some() {
            STATUS_PASS
        } else {
            TEXT_MUTED
        }),
    );

    let lico_rect: Rect = [lico_box_x0, bounds[1] + 5.0, lico_box_x1, bounds[3] - 5.0];
    let lico_focused = state.focused_text_input == Some(TextInputTarget::LicoSessionInput);
    rect(
        buf,
        width,
        height,
        lico_rect[0] as i32,
        lico_rect[1] as i32,
        (lico_rect[2] - lico_rect[0]) as i32,
        (lico_rect[3] - lico_rect[1]) as i32,
        if lico_focused { 0xFF13_2034 } else { 0xFF10_151E },
    );
    rect_border(
        buf,
        width,
        height,
        lico_rect[0] as i32,
        lico_rect[1] as i32,
        (lico_rect[2] - lico_rect[0]) as i32,
        (lico_rect[3] - lico_rect[1]) as i32,
        1,
        if lico_focused {
            ACCENT_AMBER
        } else if state.remarks.lico_session.is_some() {
            STATUS_PASS
        } else {
            BORDER
        },
    );
    let lico_disp = if lico_focused {
        let pre = state.ime_preedit.as_deref().unwrap_or("");
        if pre.is_empty() {
            format!("{}|", state.remarks.lico_session_input)
        } else {
            format!("{}[{}]|", state.remarks.lico_session_input, pre)
        }
    } else if state.remarks.lico_session_input.is_empty() {
        i18n.t("remarks.lico_session_placeholder").to_string()
    } else {
        state.remarks.lico_session_input.clone()
    };
    controls.text_styled(
        fs,
        swash,
        buf,
        width,
        height,
        lico_rect[0] + 6.0,
        lico_rect[1] + 5.0,
        (lico_rect[2] - 4.0) as i32,
        &lico_disp,
        lico_focused,
        76,
        color_from_argb(if lico_focused {
            ACCENT_AMBER
        } else if state.remarks.lico_session_input.is_empty() {
            TEXT_MUTED
        } else {
            STATUS_PASS
        }),
    );
    controls.target(lico_rect, Action::FocusTextInput(TextInputTarget::LicoSessionInput));

    let input_x0 = tag_rect[2] + 8.0;
    let input_x1 = (lico_lbl_x - 8.0).max(input_x0 + 80.0);
    let input_rect: Rect = [input_x0, bounds[1] + 5.0, input_x1, bounds[3] - 5.0];
    let focused = state.focused_text_input == Some(TextInputTarget::RemarkInput);
    rect(
        buf,
        width,
        height,
        input_rect[0] as i32,
        input_rect[1] as i32,
        (input_rect[2] - input_rect[0]) as i32,
        (input_rect[3] - input_rect[1]) as i32,
        if focused { 0xFF13_2034 } else { 0xFF10_151E },
    );
    rect_border(
        buf,
        width,
        height,
        input_rect[0] as i32,
        input_rect[1] as i32,
        (input_rect[2] - input_rect[0]) as i32,
        (input_rect[3] - input_rect[1]) as i32,
        1,
        if focused { ACCENT_AMBER } else { BORDER },
    );
    let input_disp = if focused {
        let pre = state.ime_preedit.as_deref().unwrap_or("");
        if pre.is_empty() {
            format!("{}|", state.remarks.input_text)
        } else {
            format!("{}[{}]|", state.remarks.input_text, pre)
        }
    } else if state.remarks.input_text.is_empty() {
        i18n.t("remarks.placeholder").to_string()
    } else {
        state.remarks.input_text.clone()
    };
    controls.text_styled(
        fs,
        swash,
        buf,
        width,
        height,
        input_rect[0] + 8.0,
        input_rect[1] + 5.0,
        (input_rect[2] - 6.0) as i32,
        &input_disp,
        focused,
        82,
        color_from_argb(if focused {
            ACCENT_AMBER
        } else if state.remarks.input_text.is_empty() {
            TEXT_MUTED
        } else {
            TEXT_PRIMARY
        }),
    );
    controls.target(input_rect, Action::FocusTextInput(TextInputTarget::RemarkInput));

    controls.button(
        fs,
        swash,
        buf,
        width,
        height,
        [send_x, bounds[1] + 5.0, send_x + send_w, bounds[3] - 5.0],
        i18n.t("remarks.send"),
        ACCENT_BLUE,
        color_from_argb(TEXT_PRIMARY),
        Action::SubmitRemark,
    );
    controls.button(
        fs,
        swash,
        buf,
        width,
        height,
        [drawer_x, bounds[1] + 5.0, drawer_x + drawer_w, bounds[3] - 5.0],
        &drawer_lbl,
        if state.remarks.show_drawer {
            ACCENT_BLUE
        } else if replied_count > 0 {
            0xFF17_382A
        } else {
            SURFACE_ALT
        },
        color_from_argb(if replied_count > 0 && !state.remarks.show_drawer {
            STATUS_PASS
        } else {
            TEXT_PRIMARY
        }),
        Action::ToggleRemarksDrawer,
    );
}
