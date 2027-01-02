//! V14 Remarks Bulletin Board Drawer Overlay (5-column table: `# / Location / Remark / Status /
//! Time`, newest first, 10 rows/page, status filter pills with counts, and clickable inline
//! detail pane with full text, reply, and jump).

use crate::paint_remarks::{format_short_time, paint_board_pagination};
use crate::state::WorkbenchState;
use crate::v4_bgm_actions::format_mm_ss;
use cosmic_text::{FontSystem, SwashCache};
use vcue_gui_primitives::{
    controls::{Action, Controls, Rect},
    pixels::{blit_rgb_scaled, color_from_argb, rect, rect_border},
    ACCENT_AMBER, ACCENT_BLUE, ACCENT_PURPLE, BORDER, STATUS_PASS, SURFACE, SURFACE_ALT,
    TEXT_MUTED, TEXT_PRIMARY,
};
use vcue_model::{
    count_remark_board_statuses_for_project, remark_board_status, remark_version_state,
    RemarkAbout, RemarkBoardFilter, RemarkBoardStatus, RemarkContext, RemarkEntry,
    RemarkVersionState,
};

const BOARD_PAGE_SIZE: usize = 10;

fn format_board_location(ctx: &RemarkContext) -> String {
    if let Some(ref sid) = ctx.shot_id {
        let time_s = ctx
            .chapter_time_sec
            .map(|s| format!(" ({})", format_mm_ss(s)))
            .unwrap_or_default();
        match (ctx.range_start_frame, ctx.range_end_frame) {
            (Some(sf), Some(ef)) if sf < ef => format!("{sid} f{sf}~f{ef}{time_s}"),
            _ => match ctx.local_frame {
                Some(lf) => format!("{sid} f{lf}{time_s}"),
                None => format!("{sid}{time_s}"),
            },
        }
    } else if let Some(ref cid) = ctx.bgm_candidate_id {
        let name = ctx.bgm_label.as_deref().unwrap_or(cid.as_str());
        match ctx.bgm_pos_sec {
            Some(sec) => format!("{name} {}", format_mm_ss(sec)),
            None => name.to_string(),
        }
    } else {
        ctx.tab.clone()
    }
}

fn first_line_preview(text: &str) -> String {
    let line = text.lines().next().unwrap_or(text).trim();
    let mut out: String = line.chars().take(46).collect();
    if line.chars().count() > 46 {
        out.push_str("...");
    }
    out
}

fn board_row_status_display(entry: &RemarkEntry, i18n: &vcue_gui_primitives::i18n::I18n) -> (String, u32, u32) {
    let bst = remark_board_status(entry);
    if bst == RemarkBoardStatus::Waiting {
        match entry.lico_status.as_deref() {
            Some("delivery_failed" | "offline_saved") => {
                return (i18n.t("remarks.lico_not_delivered").to_string(), 0xFF5A_2028, TEXT_PRIMARY);
            }
            Some("delivered_interrupted") => {
                return (i18n.t("remarks.lico_interrupted_short").to_string(), 0xFF4A_3112, ACCENT_AMBER);
            }
            None if entry.reply.is_none() => {
                return (i18n.t("remarks.lico_not_sent").to_string(), 0xFF33_4155, TEXT_MUTED);
            }
            _ => {}
        }
    }
    let (bg, ink) = board_status_style(bst);
    (i18n.t(bst.i18n_key()).to_string(), bg, ink)
}

fn board_status_style(st: RemarkBoardStatus) -> (u32, u32) {
    match st {
        RemarkBoardStatus::Waiting => (ACCENT_AMBER, 0xFF0A_0D12),
        RemarkBoardStatus::InProgress => (ACCENT_BLUE, TEXT_PRIMARY),
        RemarkBoardStatus::Fixed => (STATUS_PASS, 0xFF0A_0D12),
        RemarkBoardStatus::Answered => (0xFF33_4155, TEXT_PRIMARY),
    }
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
        Some("delivered_waiting") => Some((
            i18n.tf("remarks.lico_delivered_waiting", &[("session", sess)]),
            ACCENT_AMBER,
            0xFF0A_0D12,
        )),
        Some("delivered_interrupted") => Some((
            i18n.tf("remarks.lico_delivered_interrupted", &[("session", sess)]),
            ACCENT_AMBER,
            0xFF0A_0D12,
        )),
        Some("replied") => Some((
            i18n.tf("remarks.lico_replied", &[("session", sess)]),
            0xFF17_4834,
            STATUS_PASS,
        )),
        Some("delivery_failed") | Some("offline_saved") => Some((
            i18n.t("remarks.lico_not_delivered").to_string(),
            0xFF5A_2028,
            TEXT_PRIMARY,
        )),
        None if entry.reply.is_none() => Some((
            i18n.t("remarks.lico_not_sent").to_string(),
            0xFF33_4155,
            TEXT_MUTED,
        )),
        _ => None,
    }
}

fn can_retry_lico(entry: &RemarkEntry, state: &WorkbenchState) -> bool {
    matches!(
        entry.lico_status.as_deref(),
        Some("delivery_failed" | "offline_saved") | None
    ) && entry.reply.is_none()
        && (state.remarks.lico_session.is_some() || entry.lico_session.is_some())
}

/// Paint the V14 Bulletin Board Drawer Overlay (5-column table, 10 rows/page, status filters,
/// newest first, and clickable inline detail panel with full text, reply, and jump).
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
    let backdrop: Rect = [0.0, 52.0, width as f32, bar_top];
    rect(
        buf,
        width,
        height,
        backdrop[0] as i32,
        backdrop[1] as i32,
        (backdrop[2] - backdrop[0]) as i32,
        (backdrop[3] - backdrop[1]) as i32,
        0x9906_090F,
    );
    controls.target(backdrop, Action::ToggleRemarksDrawer);

    let drawer_w = (width as f32 * 0.86).clamp(640.0, 1180.0);
    let dx0 = ((width as f32 - drawer_w) * 0.5).max(12.0);
    let drawer: Rect = [dx0, 60.0, dx0 + drawer_w, (bar_top - 6.0).max(240.0)];
    rect(
        buf,
        width,
        height,
        drawer[0] as i32,
        drawer[1] as i32,
        drawer_w as i32,
        (drawer[3] - drawer[1]) as i32,
        SURFACE,
    );
    rect_border(
        buf,
        width,
        height,
        drawer[0] as i32,
        drawer[1] as i32,
        drawer_w as i32,
        (drawer[3] - drawer[1]) as i32,
        2,
        ACCENT_BLUE,
    );
    controls.target(drawer, Action::RefreshRemarks);

    let x = drawer[0] + 14.0;
    let w = (drawer[2] - drawer[0] - 28.0).max(320.0);
    let mut y = drawer[1] + 10.0;

    let counts = count_remark_board_statuses_for_project(&state.project, &state.remarks.items);
    let cnt_s = counts.all.to_string();
    let title = i18n.tf("remarks.board.title", &[("count", &cnt_s)]);
    let close_lbl = i18n.t("remarks.close");
    let refresh_lbl = i18n.t("remarks.refresh");
    let close_w = (controls.width(fs, close_lbl) + 16.0).ceil().max(76.0);
    let refresh_w = (controls.width(fs, refresh_lbl) + 16.0).ceil().max(86.0);
    let close_x = drawer[2] - 14.0 - close_w;
    let refresh_x = close_x - 6.0 - refresh_w;
    controls.text_styled(
        fs,
        swash,
        buf,
        width,
        height,
        x,
        y,
        (refresh_x - 10.0) as i32,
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
        [refresh_x, y - 2.0, refresh_x + refresh_w, y + 22.0],
        refresh_lbl,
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
        [close_x, y - 2.0, close_x + close_w, y + 22.0],
        close_lbl,
        SURFACE_ALT,
        color_from_argb(TEXT_PRIMARY),
        Action::ToggleRemarksDrawer,
    );
    y += 30.0;

    let active_filter = RemarkBoardFilter::from_code(state.remarks.board_filter);
    let filter_defs: [(u8, &str, usize); 6] = [
        (0, i18n.t("remarks.board.filter.all"), counts.all),
        (1, i18n.t("remarks.board.status.waiting"), counts.waiting),
        (2, i18n.t("remarks.board.status.in_progress"), counts.in_progress),
        (3, i18n.t("remarks.board.status.fixed"), counts.fixed),
        (4, i18n.t("remarks.board.status.answered"), counts.answered),
        (5, i18n.t("remarks.board.filter.prior"), counts.prior),
    ];
    let mut fx = x;
    for (code, lbl, cnt) in filter_defs {
        let txt = format!("{lbl} ({cnt})");
        let bw = (controls.width(fs, &txt) + 14.0).clamp(62.0, 148.0);
        let active = active_filter.code() == code;
        let bg = if active {
            if code == 5 { ACCENT_AMBER } else { ACCENT_BLUE }
        } else {
            SURFACE_ALT
        };
        let fg = if active && code == 5 { 0xFF0A_0D12 } else { TEXT_PRIMARY };
        controls.button(
            fs,
            swash,
            buf,
            width,
            height,
            [fx, y, fx + bw, y + 24.0],
            &txt,
            bg,
            color_from_argb(fg),
            Action::SetRemarksBoardFilter(code),
        );
        fx += bw + 5.0;
    }
    if fx + 120.0 < x + w {
        controls.text_styled(
            fs,
            swash,
            buf,
            width,
            height,
            fx + 8.0,
            y + 4.0,
            (x + w) as i32,
            i18n.t("remarks.board.click_row_hint"),
            false,
            76,
            color_from_argb(TEXT_MUTED),
        );
    }
    y += 30.0;

    let filtered: Vec<(usize, &RemarkEntry)> = state
        .remarks
        .items
        .iter()
        .enumerate()
        .rev()
        .filter(|(_, e)| active_filter.matches_entry(&state.project, e))
        .collect();
    let total_filtered = filtered.len();
    let total_pages = total_filtered.div_ceil(BOARD_PAGE_SIZE).max(1);
    let page = state.remarks.board_page.min(total_pages - 1);
    let page_slice = &filtered
        [(page * BOARD_PAGE_SIZE).min(total_filtered)..((page + 1) * BOARD_PAGE_SIZE).min(total_filtered)];

    let footer_y = drawer[3] - 30.0;
    let detail_entry = state
        .remarks
        .expanded_remark
        .and_then(|idx| state.remarks.items.get(idx).map(|e| (idx, e)));
    let detail_is_prior = detail_entry
        .map(|(_, e)| remark_version_state(&state.project, e).is_prior())
        .unwrap_or(false);
    let detail_h = if detail_is_prior {
        178.0
    } else if detail_entry.is_some() {
        154.0
    } else {
        0.0
    };
    let table_bottom = (footer_y - detail_h - if detail_entry.is_some() { 8.0 } else { 4.0 })
        .max(y + 100.0);

    let c_no_w = 64.0;
    let c_where_w = (w * 0.23).clamp(150.0, 230.0);
    let c_status_w = 96.0;
    let c_when_w = 104.0;
    let c_sum_w = (w - c_no_w - c_where_w - c_status_w - c_when_w).max(140.0);
    let x_no = x;
    let x_where = x_no + c_no_w;
    let x_sum = x_where + c_where_w;
    let x_status = x_sum + c_sum_w;
    let x_when = x_status + c_status_w;

    let hdr_h = 24.0;
    rect(buf, width, height, x as i32, y as i32, w as i32, hdr_h as i32, 0xFF14_1B27);
    rect_border(buf, width, height, x as i32, y as i32, w as i32, hdr_h as i32, 1, BORDER);
    for (cx, cw, key) in [
        (x_no + 6.0, c_no_w - 8.0, "remarks.board.col.no"),
        (x_where + 6.0, c_where_w - 8.0, "remarks.board.col.where"),
        (x_sum + 6.0, c_sum_w - 8.0, "remarks.board.col.summary"),
        (x_status + 6.0, c_status_w - 8.0, "remarks.board.col.status"),
        (x_when + 6.0, c_when_w - 8.0, "remarks.board.col.when"),
    ] {
        controls.text_styled(
            fs,
            swash,
            buf,
            width,
            height,
            cx,
            y + 4.0,
            (cx + cw) as i32,
            i18n.t(key),
            true,
            78,
            color_from_argb(TEXT_MUTED),
        );
    }
    y += hdr_h + 2.0;

    if page_slice.is_empty() {
        let empty_key = if state.remarks.items.is_empty() {
            "remarks.empty"
        } else {
            "remarks.board.empty_filtered"
        };
        controls.text_styled(
            fs,
            swash,
            buf,
            width,
            height,
            x + 8.0,
            y + 12.0,
            (x + w) as i32,
            i18n.t(empty_key),
            false,
            84,
            color_from_argb(TEXT_MUTED),
        );
    } else {
        let avail_rows_h = (table_bottom - y).max(24.0);
        let row_h = (avail_rows_h / (BOARD_PAGE_SIZE as f32)).clamp(24.0, 34.0);
        for (row_i, &(orig_idx, entry)) in page_slice.iter().enumerate() {
            let ry0 = y + (row_i as f32) * row_h;
            if ry0 + 20.0 > table_bottom {
                break;
            }
            let selected = state.remarks.expanded_remark == Some(orig_idx);
            let bg = if selected {
                0xFF1D_2C42
            } else if row_i % 2 == 0 {
                0xFF10_151E
            } else {
                SURFACE_ALT
            };
            let row_rect: Rect = [x, ry0, x + w, ry0 + row_h - 1.0];
            rect(
                buf,
                width,
                height,
                row_rect[0] as i32,
                row_rect[1] as i32,
                w as i32,
                (row_rect[3] - row_rect[1]) as i32,
                bg,
            );
            if selected {
                rect_border(
                    buf,
                    width,
                    height,
                    row_rect[0] as i32,
                    row_rect[1] as i32,
                    w as i32,
                    (row_rect[3] - row_rect[1]) as i32,
                    1,
                    ACCENT_BLUE,
                );
            }

            let ty = ry0 + ((row_h - 16.0) * 0.5).max(2.0);
            let num_s = format!("#{}", entry.seq);
            controls.text_styled(
                fs,
                swash,
                buf,
                width,
                height,
                x_no + 6.0,
                ty,
                (x_where - 4.0) as i32,
                &num_s,
                true,
                78,
                color_from_argb(TEXT_PRIMARY),
            );
            let loc = format_board_location(&entry.context);
            controls.text_styled(
                fs,
                swash,
                buf,
                width,
                height,
                x_where + 6.0,
                ty,
                (x_sum - 6.0) as i32,
                &loc,
                false,
                76,
                color_from_argb(ACCENT_BLUE),
            );
            let summary = first_line_preview(&entry.text);
            controls.text_styled(
                fs,
                swash,
                buf,
                width,
                height,
                x_sum + 6.0,
                ty,
                (x_status - 6.0) as i32,
                &summary,
                false,
                80,
                color_from_argb(TEXT_PRIMARY),
            );
            let (st_lbl, st_bg, st_ink) = board_row_status_display(entry, i18n);
            controls.pill(
                fs, swash, buf, width, height,
                x_status + 6.0, ry0 + ((row_h - 18.0) * 0.5).max(2.0),
                &st_lbl, st_bg, color_from_argb(st_ink),
            );
            let when = format_short_time(&entry.created_at);
            controls.text_styled(
                fs,
                swash,
                buf,
                width,
                height,
                x_when + 6.0,
                ty,
                (x + w - 4.0) as i32,
                &when,
                false,
                74,
                color_from_argb(TEXT_MUTED),
            );
            controls.target(row_rect, Action::ToggleRemarkDetail(orig_idx));
        }
    }

    if let Some((orig_idx, entry)) = detail_entry {
        paint_board_detail_pane(
            state,
            orig_idx,
            entry,
            controls,
            fs,
            swash,
            buf,
            width,
            height,
            [x, table_bottom + 6.0, x + w, footer_y - 4.0],
        );
    }

    paint_board_pagination(
        state,
        page,
        total_pages,
        total_filtered,
        controls,
        fs,
        swash,
        buf,
        width,
        height,
        x,
        footer_y,
        w,
    );
}

#[allow(clippy::too_many_arguments)]
fn paint_board_detail_pane(
    state: &WorkbenchState,
    orig_idx: usize,
    entry: &RemarkEntry,
    controls: &mut Controls,
    fs: &mut FontSystem,
    swash: &mut SwashCache,
    buf: &mut [u32],
    width: usize,
    height: usize,
    d_rect: Rect,
) {
    let i18n = &state.i18n;
    let w = d_rect[2] - d_rect[0];
    rect(
        buf,
        width,
        height,
        d_rect[0] as i32,
        d_rect[1] as i32,
        w as i32,
        (d_rect[3] - d_rect[1]) as i32,
        0xFF12_1924,
    );
    rect_border(
        buf,
        width,
        height,
        d_rect[0] as i32,
        d_rect[1] as i32,
        w as i32,
        (d_rect[3] - d_rect[1]) as i32,
        1,
        ACCENT_BLUE,
    );
    let vstate = remark_version_state(&state.project, entry);
    let is_prior = vstate.is_prior();
    let mut rx = d_rect[2] - 10.0;
    let watch_lbl = if is_prior {
        i18n.t("remarks.prior.watch_current_frame")
    } else if entry.fixed_watch_again == Some(true) {
        i18n.t("remarks.fixed_watch_again")
    } else {
        i18n.t("remarks.board.watch_spot")
    };
    let watch_w = (controls.width(fs, watch_lbl) + 16.0).clamp(112.0, 210.0);
    controls.button(
        fs,
        swash,
        buf,
        width,
        height,
        [rx - watch_w, d_rect[1] + 5.0, rx, d_rect[1] + 27.0],
        watch_lbl,
        STATUS_PASS,
        color_from_argb(0xFF0A_0D12),
        Action::WatchRemarkRange(orig_idx),
    );
    rx -= watch_w + 6.0;
    if is_prior {
        let carry_lbl = i18n.t("remarks.prior.still_here");
        let carry_w = (controls.width(fs, carry_lbl) + 14.0).clamp(74.0, 124.0);
        controls.button(
            fs, swash, buf, width, height,
            [rx - carry_w, d_rect[1] + 5.0, rx, d_rect[1] + 27.0],
            carry_lbl, ACCENT_AMBER, color_from_argb(0xFF0A_0D12),
            Action::CarryForwardRemark(orig_idx),
        );
        rx -= carry_w + 6.0;
        let res_lbl = i18n.t("remarks.prior.resolve");
        let res_w = (controls.width(fs, res_lbl) + 14.0).clamp(60.0, 100.0);
        controls.button(
            fs, swash, buf, width, height,
            [rx - res_w, d_rect[1] + 5.0, rx, d_rect[1] + 27.0],
            res_lbl, SURFACE_ALT, color_from_argb(TEXT_PRIMARY),
            Action::ResolveRemark(orig_idx),
        );
        rx -= res_w + 6.0;
    }
    // Keep Retry in the leftmost action slot (never shifting CarryForward/Resolve into its
    // coordinates!) and hold a disabled placeholder while `"sending"` so double-clicks are safe.
    if can_retry_lico(entry, state) {
        let retry_lbl = i18n.t("remarks.lico_retry");
        let retry_w = (controls.width(fs, retry_lbl) + 14.0).clamp(76.0, 124.0);
        controls.button(
            fs, swash, buf, width, height,
            [rx - retry_w, d_rect[1] + 5.0, rx, d_rect[1] + 27.0],
            retry_lbl, ACCENT_BLUE, color_from_argb(TEXT_PRIMARY),
            Action::RetryRemarkLico(orig_idx),
        );
        rx -= retry_w + 6.0;
    } else if entry.lico_status.as_deref() == Some("sending") {
        let retry_lbl = i18n.t("remarks.lico_retry");
        let retry_w = (controls.width(fs, retry_lbl) + 14.0).clamp(76.0, 124.0);
        controls.pill(
            fs, swash, buf, width, height,
            rx - retry_w, d_rect[1] + 6.0, retry_lbl, SURFACE_ALT, color_from_argb(TEXT_MUTED),
        );
        rx -= retry_w + 6.0;
    }

    let mut hx = d_rect[0] + 10.0;
    let hy = d_rect[1] + 7.0;
    let about_bg = match entry.effective_about() {
        RemarkAbout::Video => 0xFF1F_2C42,
        RemarkAbout::Voice => 0xFF3A_2D12,
        RemarkAbout::Music => 0xFF2B_1F42,
    };
    let about_fg = match entry.effective_about() {
        RemarkAbout::Video => ACCENT_BLUE,
        RemarkAbout::Voice => ACCENT_AMBER,
        RemarkAbout::Music => ACCENT_PURPLE,
    };
    let about_lbl = i18n.t(entry.effective_about().i18n_key());
    let aw = controls.pill(fs, swash, buf, width, height, hx, hy - 1.0, about_lbl, about_bg, color_from_argb(about_fg));
    hx += aw + 6.0;
    if is_prior {
        let vk = if vstate == RemarkVersionState::UnknownVersion {
            "remarks.version.unknown_badge"
        } else {
            "remarks.version.prior_badge"
        };
        let vw = controls.pill(fs, swash, buf, width, height, hx, hy - 1.0, i18n.t(vk), 0xFF3B_2A12, color_from_argb(ACCENT_AMBER));
        hx += vw + 6.0;
    }
    let hdr = format!("{} | {}", entry.id, format_board_location(&entry.context));
    let hw = controls.text_styled(
        fs,
        swash,
        buf,
        width,
        height,
        hx,
        hy,
        (rx - 6.0) as i32,
        &hdr,
        true,
        78,
        color_from_argb(ACCENT_BLUE),
    );
    hx += hw + 6.0;
    if let Some((b_txt, b_bg, b_ink)) = lico_status_badge(entry, state) {
        if hx + 56.0 < rx {
            controls.pill(fs, swash, buf, width, height, hx, hy - 1.0, &b_txt, b_bg, color_from_argb(b_ink));
        }
    }

    let mut content_x0 = d_rect[0] + 10.0;
    let text_top = d_rect[1] + 32.0;
    if is_prior {
        let thumb_w = 196.0_f32.min((w * 0.28).max(120.0));
        let thumb_h = (d_rect[3] - text_top - 18.0).clamp(54.0, 112.0);
        let tr: Rect = [content_x0, text_top, content_x0 + thumb_w, text_top + thumb_h];
        rect(buf, width, height, tr[0] as i32, tr[1] as i32, thumb_w as i32, thumb_h as i32, 0xFF07_0A10);
        rect_border(buf, width, height, tr[0] as i32, tr[1] as i32, thumb_w as i32, thumb_h as i32, 1, BORDER);
        let cache_key = WorkbenchState::prior_frame_cache_key(entry);
        if let (Some(k), Some((ck, rgb))) = (cache_key.as_ref(), state.remarks.prior_frame_cache.as_ref()) {
            if k == ck {
                blit_rgb_scaled(buf, width, height, tr, &rgb.pixels, rgb.width, rgb.height);
            }
        }
        controls.text_styled(
            fs,
            swash,
            buf,
            width,
            height,
            tr[0],
            tr[3] + 2.0,
            tr[2] as i32,
            i18n.t("remarks.prior.old_frame_title"),
            false,
            70,
            color_from_argb(TEXT_MUTED),
        );
        content_x0 = tr[2] + 10.0;
    }

    let inner_w = (d_rect[2] - 10.0 - content_x0).max(160.0);
    let mid_y = (text_top + 56.0).min(d_rect[3] - 48.0);
    let used_h = controls.text_wrapped(
        fs,
        swash,
        buf,
        width,
        height,
        content_x0,
        text_top,
        inner_w,
        mid_y,
        &entry.text,
        false,
        82,
        color_from_argb(TEXT_PRIMARY),
    );
    if let Some(ref err_msg) = entry.lico_error {
        let err_y = (text_top + used_h + 4.0).min(d_rect[3] - 24.0);
        let err_key = if entry.lico_status.as_deref() == Some("delivered_interrupted") {
            "remarks.lico_delivered_interrupted_reason"
        } else {
            "remarks.lico_not_delivered_reason"
        };
        let err_line = i18n.tf(err_key, &[("reason", err_msg)]);
        controls.text_styled(
            fs,
            swash,
            buf,
            width,
            height,
            content_x0,
            err_y,
            (d_rect[2] - 10.0) as i32,
            &err_line,
            false,
            76,
            color_from_argb(ACCENT_AMBER),
        );
    }
    if let Some(ref reply) = entry.reply {
        let reply_y = (text_top + used_h + 6.0).min(d_rect[3] - 32.0);
        let rb: Rect = [content_x0, reply_y, d_rect[2] - 10.0, d_rect[3] - 6.0];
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
        let rs = i18n.tf("remarks.reply_prefix", &[("text", reply)]);
        controls.text_wrapped(
            fs,
            swash,
            buf,
            width,
            height,
            rb[0] + 6.0,
            rb[1] + 4.0,
            (inner_w - 12.0).max(80.0),
            rb[3] - 2.0,
            &rs,
            true,
            80,
            color_from_argb(STATUS_PASS),
        );
    }
}
