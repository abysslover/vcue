//! V8/V10 Always-Visible Remarks Dock Bar (36px directly above footer on every tab) with
//! compact `Lico:` target session input, plus scrollable Remarks History & Agent Reply Drawer
//! Overlay showing frame range, Lico delivery status badge, inline replies, and clickable
//! "Fixed - Watch again" button (`Action::WatchRemarkRange`).

use crate::state::WorkbenchState;
use crate::v4_bgm_actions::format_mm_ss;
use cosmic_text::{FontSystem, SwashCache};
use vcue_gui_primitives::{
    controls::{Action, Controls, Rect, TextInputTarget},
    pixels::{color_from_argb, rect, rect_border},
    ACCENT_AMBER, ACCENT_BLUE, BORDER, STATUS_PASS, SURFACE, SURFACE_ALT, TEXT_MUTED, TEXT_PRIMARY,
};
use vcue_model::{RemarkContext, RemarkEntry, RemarkStatus};

pub(crate) const REMARKS_BAR_HEIGHT: f32 = 36.0;

fn format_context_summary(ctx: &RemarkContext) -> String {
    let mut parts = vec![ctx.tab.clone()];
    if let Some(ref sid) = ctx.shot_id {
        match (ctx.range_start_frame, ctx.range_end_frame) {
            (Some(sf), Some(ef)) if sf < ef => {
                if let (Some(gs), Some(ge)) = (ctx.range_start_global, ctx.range_end_global) {
                    parts.push(format!("{sid} f{sf}~f{ef} (g{gs}~g{ge})"));
                } else {
                    parts.push(format!("{sid} f{sf}~f{ef}"));
                }
            }
            _ => match (ctx.local_frame, ctx.global_frame) {
                (Some(lf), Some(gf)) => parts.push(format!("{sid} f{lf} (g{gf})")),
                (Some(lf), None) => parts.push(format!("{sid} f{lf}")),
                _ => parts.push(sid.clone()),
            },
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

fn lico_status_badge(
    entry: &RemarkEntry,
    state: &WorkbenchState,
) -> Option<(String, u32, u32)> {
    let i18n = &state.i18n;
    let sess = entry.lico_session.as_deref().unwrap_or("Lico");
    match entry.lico_status.as_deref() {
        Some("sending") => Some((
            i18n.tf("remarks.lico_sending", &[("session", sess)]),
            ACCENT_BLUE,
            TEXT_PRIMARY,
        )),
        Some("replied") => Some((
            i18n.tf("remarks.lico_replied", &[("session", sess)]),
            0xFF17_4834,
            STATUS_PASS,
        )),
        Some("offline_saved") => Some((
            i18n.t("remarks.lico_offline").to_string(),
            0xFF33_4155,
            TEXT_MUTED,
        )),
        _ => None,
    }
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

    // Right controls: [Lico: <session>] [Send] [Remarks (N)]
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

    // Compact Lico target session input immediately left of Send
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

    // Center clickable remark text input box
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

    // Newest first (preserve original index into `state.remarks.items` for `WatchRemarkRange`)
    let total = state.remarks.items.len();
    let start = state.remarks.scroll.min(total.saturating_sub(1));
    let inner_w = (w - 20.0).max(160.0);

    for (orig_idx, entry) in state.remarks.items.iter().enumerate().rev().skip(start) {
        let (_, text_h) = controls.measure_wrapped(fs, &entry.text, false, 84, inner_w);
        let reply_str = entry
            .reply
            .as_deref()
            .map(|r| i18n.tf("remarks.reply_prefix", &[("text", r)]));
        let reply_h = reply_str
            .as_deref()
            .map(|rs| controls.measure_wrapped(fs, rs, true, 82, inner_w - 12.0).1 + 12.0)
            .unwrap_or(0.0);
        let show_watch_btn =
            entry.fixed_watch_again == Some(true) || entry.status == RemarkStatus::Done;
        let watch_btn_h = if show_watch_btn { 30.0 } else { 0.0 };
        let card_h = (48.0 + text_h + reply_h + watch_btn_h + 10.0).max(72.0);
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
            if show_watch_btn || entry.reply.is_some() {
                STATUS_PASS
            } else {
                BORDER
            },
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
        ) + 6.0;

        if let Some((badge_txt, badge_bg, badge_ink)) = lico_status_badge(entry, state) {
            if hx + 48.0 < card[2] - 8.0 {
                hx += controls.pill(
                    fs,
                    swash,
                    buf,
                    width,
                    height,
                    hx,
                    hy,
                    &badge_txt,
                    badge_bg,
                    color_from_argb(badge_ink),
                ) + 6.0;
            }
        }

        if hx + 40.0 < card[2] - 8.0 {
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
        }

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

        let content_limit_y = if show_watch_btn {
            (card[3] - 32.0).max(card[1] + 48.0)
        } else {
            card[3] - 4.0
        };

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
            content_limit_y,
            &entry.text,
            false,
            84,
            color_from_argb(TEXT_PRIMARY),
        ) + 4.0;

        if let Some(ref rs) = reply_str {
            if cy + 16.0 < content_limit_y {
                let rb_bottom = (cy + reply_h).min(content_limit_y - 2.0).max(cy + 18.0);
                let rb: Rect = [card[0] + 10.0, cy, card[2] - 10.0, rb_bottom];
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

        if show_watch_btn {
            let btn_lbl = i18n.t("remarks.fixed_watch_again");
            let btn_w = (controls.width(fs, btn_lbl) + 22.0).clamp(140.0, inner_w);
            let btn_y1 = card[3] - 5.0;
            let btn_y0 = (btn_y1 - 24.0).max(card[1] + 48.0);
            controls.button(
                fs,
                swash,
                buf,
                width,
                height,
                [card[0] + 10.0, btn_y0, card[0] + 10.0 + btn_w, btn_y1],
                btn_lbl,
                STATUS_PASS,
                color_from_argb(0xFF0A_0D12),
                Action::WatchRemarkRange(orig_idx),
            );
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
