//! V8 Always-Visible Remarks Dock Bar (36px directly above footer on every tab) and
//! scrollable Remarks History & Agent Reply Drawer Overlay (`vcue_remarks.json`).

use crate::state::WorkbenchState;
use crate::v4_bgm_actions::format_mm_ss;
use cosmic_text::{FontSystem, SwashCache};
use vcue_gui_primitives::{
    controls::{Action, Controls, Rect, TextInputTarget},
    pixels::{color_from_argb, rect, rect_border},
    ACCENT_AMBER, ACCENT_BLUE, BORDER, STATUS_PASS, SURFACE, SURFACE_ALT, TEXT_MUTED, TEXT_PRIMARY,
};
use vcue_model::{RemarkContext, RemarkStatus};

pub(crate) const REMARKS_BAR_HEIGHT: f32 = 36.0;

fn format_context_summary(ctx: &RemarkContext) -> String {
    let mut parts = vec![ctx.tab.clone()];
    if let Some(ref sid) = ctx.shot_id {
        match (ctx.local_frame, ctx.global_frame) {
            (Some(lf), Some(gf)) => parts.push(format!("{sid} {lf}f (g{gf})")),
            (Some(lf), None) => parts.push(format!("{sid} {lf}f")),
            _ => parts.push(sid.clone()),
        }
    }
    if let Some(ref cid) = ctx.bgm_candidate_id {
        let name = ctx.bgm_label.as_deref().unwrap_or(cid.as_str());
        if let Some(sec) = ctx.bgm_pos_sec {
            parts.push(format!("{name} {}", format_mm_ss(sec)));
        } else {
            parts.push(name.to_string());
        }
    }
    parts.join(" | ")
}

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
    let tag_w = (controls.width(fs, &ctx_tag) + 18.0).clamp(110.0, 240.0);
    let tag_rect: Rect = [bounds[0] + 6.0, bounds[1] + 6.0, bounds[0] + 6.0 + tag_w, bounds[3] - 6.0];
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

    // Right buttons: Send + Remarks (N)
    let total_count = state.remarks.items.len();
    let replied_count = state.remarks.items.iter().filter(|r| r.reply.is_some()).count();
    let cnt_s = total_count.to_string();
    let rep_s = replied_count.to_string();
    let drawer_lbl = if replied_count > 0 {
        i18n.tf("remarks.drawer_btn_replied", &[("count", &cnt_s), ("replied", &rep_s)])
    } else {
        i18n.tf("remarks.drawer_btn", &[("count", &cnt_s)])
    };
    let drawer_w = (controls.width(fs, &drawer_lbl) + 20.0).clamp(110.0, 210.0);
    let send_w = 104.0;
    let drawer_x = bounds[2] - drawer_w - 6.0;
    let send_x = drawer_x - send_w - 6.0;

    // Center clickable text input box
    let input_x0 = tag_rect[2] + 8.0;
    let input_x1 = (send_x - 8.0).max(input_x0 + 80.0);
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

/// Paint the Remarks History & Agent Reply Drawer Overlay (newest first).
#[allow(clippy::too_many_arguments)]
pub(crate) fn paint_remarks_drawer_overlay(
    state: &WorkbenchState,
    controls: &mut Controls,
    fs: &mut FontSystem,
    swash: &mut SwashCache,
    buf: &mut [u32],
    width: usize,
    height: usize,
    bar_top: f32,
) {
    let i18n = &state.i18n;
    // Dim backdrop above the remarks dock bar; clicking backdrop closes drawer
    let backdrop: Rect = [0.0, 52.0, width as f32, bar_top];
    rect(
        buf,
        width,
        height,
        backdrop[0] as i32,
        backdrop[1] as i32,
        (backdrop[2] - backdrop[0]) as i32,
        (backdrop[3] - backdrop[1]) as i32,
        0x8808_0B10,
    );
    controls.target(backdrop, Action::ToggleRemarksDrawer);

    let drawer_w = (width as f32 * 0.48).clamp(480.0, 660.0);
    let drawer: Rect = [
        (width as f32 - drawer_w - 14.0).max(14.0),
        62.0,
        width as f32 - 14.0,
        (bar_top - 6.0).max(200.0),
    ];
    rect(
        buf,
        width,
        height,
        drawer[0] as i32,
        drawer[1] as i32,
        (drawer[2] - drawer[0]) as i32,
        (drawer[3] - drawer[1]) as i32,
        SURFACE,
    );
    rect_border(
        buf,
        width,
        height,
        drawer[0] as i32,
        drawer[1] as i32,
        (drawer[2] - drawer[0]) as i32,
        (drawer[3] - drawer[1]) as i32,
        2,
        ACCENT_BLUE,
    );
    // Absorb clicks inside the drawer panel so they don't close the drawer or hit background
    controls.target(drawer, Action::RefreshRemarks);

    let x = drawer[0] + 14.0;
    let w = (drawer[2] - drawer[0] - 28.0).max(240.0);
    let mut y = drawer[1] + 10.0;

    let cnt_s = state.remarks.items.len().to_string();
    let title = i18n.tf("remarks.drawer_title", &[("count", &cnt_s)]);
    controls.text_styled(
        fs,
        swash,
        buf,
        width,
        height,
        x,
        y,
        (drawer[2] - 190.0) as i32,
        &title,
        true,
        96,
        color_from_argb(TEXT_PRIMARY),
    );
    controls.button(
        fs,
        swash,
        buf,
        width,
        height,
        [drawer[2] - 182.0, y - 2.0, drawer[2] - 96.0, y + 22.0],
        i18n.t("remarks.refresh"),
        SURFACE_ALT,
        color_from_argb(TEXT_PRIMARY),
        Action::RefreshRemarks,
    );
    controls.button(
        fs,
        swash,
        buf,
        width,
        height,
        [drawer[2] - 90.0, y - 2.0, drawer[2] - 14.0, y + 22.0],
        i18n.t("remarks.close"),
        SURFACE_ALT,
        color_from_argb(TEXT_PRIMARY),
        Action::ToggleRemarksDrawer,
    );
    y += 32.0;

    let list_bottom = drawer[3] - 32.0;
    if state.remarks.items.is_empty() {
        controls.text_wrapped(
            fs,
            swash,
            buf,
            width,
            height,
            x,
            y + 8.0,
            w,
            list_bottom,
            i18n.t("remarks.empty"),
            false,
            84,
            color_from_argb(TEXT_MUTED),
        );
        return;
    }

    // Newest first
    let total = state.remarks.items.len();
    let start = state.remarks.scroll.min(total.saturating_sub(1));
    let inner_w = (w - 20.0).max(160.0);

    for entry in state.remarks.items.iter().rev().skip(start) {
        let (_, text_h) = controls.measure_wrapped(fs, &entry.text, false, 84, inner_w);
        let reply_str = entry
            .reply
            .as_deref()
            .map(|r| i18n.tf("remarks.reply_prefix", &[("text", r)]));
        let reply_h = reply_str
            .as_deref()
            .map(|rs| controls.measure_wrapped(fs, rs, true, 82, inner_w - 12.0).1 + 12.0)
            .unwrap_or(0.0);
        let card_h = (44.0 + text_h + reply_h + 10.0).max(68.0);
        if y + card_h > list_bottom && y > drawer[1] + 50.0 {
            break;
        }
        let card_bottom = (y + card_h).min(list_bottom);
        let card: Rect = [x, y, x + w, card_bottom];
        rect(
            buf,
            width,
            height,
            card[0] as i32,
            card[1] as i32,
            w as i32,
            (card[3] - card[1]) as i32,
            SURFACE_ALT,
        );
        rect_border(
            buf,
            width,
            height,
            card[0] as i32,
            card[1] as i32,
            w as i32,
            (card[3] - card[1]) as i32,
            1,
            if entry.reply.is_some() { STATUS_PASS } else { BORDER },
        );

        let (st_key, st_col, st_ink) = match entry.status {
            RemarkStatus::Open => ("remarks.status.open", ACCENT_AMBER, 0xFF0A_0D12),
            RemarkStatus::Done => ("remarks.status.done", STATUS_PASS, 0xFF0A_0D12),
            RemarkStatus::WontFix => ("remarks.status.wont_fix", 0xFF47_5569, TEXT_PRIMARY),
        };
        let mut hx = card[0] + 10.0;
        let hy = card[1] + 6.0;
        let id_w = controls.text_styled(
            fs,
            swash,
            buf,
            width,
            height,
            hx,
            hy + 1.0,
            (card[2] - 10.0) as i32,
            &entry.id,
            true,
            82,
            color_from_argb(TEXT_PRIMARY),
        );
        hx += id_w + 8.0;
        hx += controls.pill(
            fs,
            swash,
            buf,
            width,
            height,
            hx,
            hy,
            i18n.t(st_key),
            st_col,
            color_from_argb(st_ink),
        ) + 8.0;
        controls.text_styled(
            fs,
            swash,
            buf,
            width,
            height,
            hx,
            hy + 2.0,
            (card[2] - 8.0) as i32,
            &entry.created_at,
            false,
            74,
            color_from_argb(TEXT_MUTED),
        );

        let ctx_line = format_context_summary(&entry.context);
        controls.text_styled(
            fs,
            swash,
            buf,
            width,
            height,
            card[0] + 10.0,
            card[1] + 28.0,
            (card[2] - 8.0) as i32,
            &ctx_line,
            false,
            76,
            color_from_argb(ACCENT_BLUE),
        );

        let mut cy = card[1] + 46.0;
        cy += controls.text_wrapped(
            fs,
            swash,
            buf,
            width,
            height,
            card[0] + 10.0,
            cy,
            inner_w,
            card[3] - 4.0,
            &entry.text,
            false,
            84,
            color_from_argb(TEXT_PRIMARY),
        ) + 4.0;

        if let Some(ref rs) = reply_str {
            if cy + 16.0 < card[3] {
                let rb: Rect = [card[0] + 10.0, cy, card[2] - 10.0, (card[3] - 6.0).max(cy + 18.0)];
                rect(
                    buf,
                    width,
                    height,
                    rb[0] as i32,
                    rb[1] as i32,
                    (rb[2] - rb[0]) as i32,
                    (rb[3] - rb[1]) as i32,
                    0xFF13_2E24,
                );
                rect_border(
                    buf,
                    width,
                    height,
                    rb[0] as i32,
                    rb[1] as i32,
                    (rb[2] - rb[0]) as i32,
                    (rb[3] - rb[1]) as i32,
                    1,
                    STATUS_PASS,
                );
                controls.text_wrapped(
                    fs,
                    swash,
                    buf,
                    width,
                    height,
                    rb[0] + 6.0,
                    rb[1] + 4.0,
                    inner_w - 12.0,
                    rb[3] - 2.0,
                    rs,
                    true,
                    82,
                    color_from_argb(STATUS_PASS),
                );
            }
        }

        y = card[3] + 8.0;
    }

    // Drawer scroll controls
    let sy = drawer[3] - 26.0;
    controls.button(
        fs,
        swash,
        buf,
        width,
        height,
        [x, sy, x + 84.0, sy + 20.0],
        i18n.t("remarks.prev"),
        SURFACE_ALT,
        color_from_argb(TEXT_PRIMARY),
        Action::ScrollRemarks(-1),
    );
    controls.button(
        fs,
        swash,
        buf,
        width,
        height,
        [x + 90.0, sy, x + 174.0, sy + 20.0],
        i18n.t("remarks.next"),
        SURFACE_ALT,
        color_from_argb(TEXT_PRIMARY),
        Action::ScrollRemarks(1),
    );
    let pos_txt = format!("{} / {}", (start + 1).min(total), total);
    controls.text_styled(
        fs,
        swash,
        buf,
        width,
        height,
        x + 184.0,
        sy + 2.0,
        (x + w) as i32,
        &pos_txt,
        false,
        76,
        color_from_argb(TEXT_MUTED),
    );
}
