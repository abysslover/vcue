//! SpatialSet 2D Reference Ground-Truth Viewer card (Tab 3 `3. Blocking`) and full-window
//! lightbox zoom overlay with view-selector chips and prev/next navigation.

use crate::state::WorkbenchState;
use crate::v4_blocking_ref_actions::set_ref_cache_key;
use cosmic_text::{FontSystem, SwashCache};
use vcue_gui_primitives::{
    controls::{Action, Controls, Rect},
    pixels::{blit_rgb_scaled, color_from_argb, rect, rect_border},
    ACCENT_BLUE, BORDER, SURFACE, SURFACE_ALT, TEXT_MUTED, TEXT_PRIMARY,
};
use vcue_model::SpatialSetReferenceImage;

fn fit_aspect_rect(outer: Rect, img_w: u32, img_h: u32) -> Rect {
    let ow = (outer[2] - outer[0]).max(12.0);
    let oh = (outer[3] - outer[1]).max(12.0);
    let aspect = (img_w.max(1) as f32) / (img_h.max(1) as f32);
    let (w, h) = if ow / oh > aspect {
        (oh * aspect, oh)
    } else {
        (ow, ow / aspect)
    };
    let dx = (ow - w) * 0.5;
    let dy = (oh - h) * 0.5;
    [
        outer[0] + dx,
        outer[1] + dy,
        outer[0] + dx + w,
        outer[1] + dy + h,
    ]
}

fn chip_page_range(total: usize, selected: usize, max_chips: usize) -> (usize, usize) {
    if total <= max_chips || max_chips == 0 {
        return (0, total);
    }
    let half = max_chips / 2;
    let mut start = selected.saturating_sub(half);
    if start + max_chips > total {
        start = total - max_chips;
    }
    (start, (start + max_chips).min(total))
}

#[allow(clippy::too_many_arguments)]
fn paint_view_chip_strip(
    refs: &[SpatialSetReferenceImage],
    selected: usize,
    controls: &mut Controls,
    fs: &mut FontSystem,
    swash: &mut SwashCache,
    buf: &mut [u32],
    width: usize,
    height: usize,
    x0: f32,
    y0: f32,
    x1: f32,
    row_h: f32,
    prev_lbl: &str,
    next_lbl: &str,
    open_lightbox_on_click: bool,
) {
    let total = refs.len();
    if total == 0 || x1 - x0 < 56.0 {
        return;
    }
    let nav_w = 24.0;
    let gap = 4.0;
    let has_nav = total > 1;
    let chip_x0 = if has_nav { x0 + nav_w + gap } else { x0 };
    let chip_x1 = if has_nav { x1 - nav_w - gap } else { x1 };

    if has_nav {
        controls.button(
            fs,
            swash,
            buf,
            width,
            height,
            [x0, y0, x0 + nav_w, y0 + row_h],
            prev_lbl,
            SURFACE_ALT,
            color_from_argb(TEXT_PRIMARY),
            Action::StepBlockingSetRef(-1),
        );
        controls.button(
            fs,
            swash,
            buf,
            width,
            height,
            [x1 - nav_w, y0, x1, y0 + row_h],
            next_lbl,
            SURFACE_ALT,
            color_from_argb(TEXT_PRIMARY),
            Action::StepBlockingSetRef(1),
        );
    }

    let avail_w = (chip_x1 - chip_x0).max(0.0);
    if avail_w < 36.0 {
        return;
    }

    // Estimate how many chips fit comfortably, keeping the selected chip centered in view.
    let approx_slot = if avail_w >= 420.0 {
        92.0
    } else if avail_w >= 220.0 {
        76.0
    } else {
        64.0
    };
    let max_chips = ((avail_w / approx_slot).floor() as usize).clamp(1, total);
    let (start, end) = chip_page_range(total, selected, max_chips);

    // Measure natural widths for [start..end] and shrink uniformly if needed so every chip fits.
    let count = end - start;
    let total_gap = gap * (count.saturating_sub(1) as f32);
    let raw_w: Vec<f32> = (start..end)
        .map(|i| (controls.width(fs, &refs[i].label) + 12.0).clamp(44.0, 128.0))
        .collect();
    let sum_w: f32 = raw_w.iter().sum::<f32>() + total_gap;
    let scale = if sum_w > avail_w && sum_w > 1.0 {
        ((avail_w - total_gap).max(24.0)) / (raw_w.iter().sum::<f32>().max(1.0))
    } else {
        1.0
    };

    let mut cx = chip_x0;
    for (offset, idx) in (start..end).enumerate() {
        let mut bw = (raw_w[offset] * scale).floor().max(24.0);
        if cx + bw > chip_x1 {
            bw = (chip_x1 - cx).max(0.0);
        }
        if bw < 20.0 {
            break;
        }
        let active = idx == selected;
        let act = if open_lightbox_on_click {
            Action::OpenBlockingSetRefLightbox(idx)
        } else {
            Action::SelectBlockingSetRef(idx)
        };
        controls.button(
            fs,
            swash,
            buf,
            width,
            height,
            [cx, y0, cx + bw, y0 + row_h],
            &refs[idx].label,
            if active { ACCENT_BLUE } else { 0xFF17_1F2C },
            color_from_argb(TEXT_PRIMARY),
            act,
        );
        cx += bw + gap;
    }
}

/// Paint the "2D Reference Sheet / 2D 참조 정답지" card inside the Blocking tab panel.
#[allow(clippy::too_many_arguments)]
pub(crate) fn paint_spatial_set_2d_ref_card(
    state: &WorkbenchState,
    controls: &mut Controls,
    fs: &mut FontSystem,
    swash: &mut SwashCache,
    buf: &mut [u32],
    width: usize,
    height: usize,
    card: Rect,
) {
    let cw = (card[2] - card[0]).max(0.0);
    let ch = (card[3] - card[1]).max(0.0);
    if cw < 60.0 || ch < 60.0 {
        return;
    }

    let i18n = &state.i18n;
    rect(
        buf,
        width,
        height,
        card[0] as i32,
        card[1] as i32,
        cw as i32,
        ch as i32,
        SURFACE_ALT,
    );
    rect_border(
        buf,
        width,
        height,
        card[0] as i32,
        card[1] as i32,
        cw as i32,
        ch as i32,
        1,
        BORDER,
    );

    let pad = if cw < 240.0 { 6.0 } else { 8.0 };
    let ix = card[0] + pad;
    let ix1 = card[2] - pad;
    let iw = (ix1 - ix).max(40.0);
    let mut y = card[1] + 6.0;

    let set_opt = state.active_blocking_spatial_set();
    let refs = set_opt
        .map(|st| st.reference_images.as_slice())
        .unwrap_or(&[]);
    let total = refs.len();
    let sel_idx = if total == 0 {
        0
    } else {
        state.blocking_ui.selected_set_ref_idx.min(total - 1)
    };

    let zoom_lbl = i18n.t("blocking.ref2d.zoom");
    let zoom_w = if total > 0 {
        (controls.width(fs, zoom_lbl) + 14.0).clamp(46.0, 74.0)
    } else {
        0.0
    };
    let title = if total > 0 {
        let cur_s = (sel_idx + 1).to_string();
        let tot_s = total.to_string();
        i18n.tf(
            "blocking.ref2d.title_count",
            &[("cur", &cur_s), ("total", &tot_s)],
        )
    } else {
        i18n.t("blocking.ref2d.title").to_string()
    };

    controls.text_styled(
        fs,
        swash,
        buf,
        width,
        height,
        ix,
        y + 1.0,
        (ix1 - zoom_w - 4.0).max(ix + 30.0) as i32,
        &title,
        true,
        if cw < 240.0 { 78 } else { 84 },
        color_from_argb(TEXT_PRIMARY),
    );
    if total > 0 {
        controls.button(
            fs,
            swash,
            buf,
            width,
            height,
            [ix1 - zoom_w, y - 1.0, ix1, y + 20.0],
            zoom_lbl,
            ACCENT_BLUE,
            color_from_argb(TEXT_PRIMARY),
            Action::OpenBlockingSetRefLightbox(sel_idx),
        );
    }
    y += 23.0;

    let Some(set) = set_opt else {
        controls.text_wrapped(
            fs,
            swash,
            buf,
            width,
            height,
            ix,
            y + 4.0,
            iw,
            card[3] - 6.0,
            i18n.t("blocking.ref2d.empty_no_set"),
            false,
            78,
            color_from_argb(TEXT_MUTED),
        );
        return;
    };

    if refs.is_empty() {
        controls.text_styled(
            fs,
            swash,
            buf,
            width,
            height,
            ix,
            y,
            ix1 as i32,
            &set.name,
            true,
            76,
            color_from_argb(ACCENT_BLUE),
        );
        y += 17.0;
        controls.text_wrapped(
            fs,
            swash,
            buf,
            width,
            height,
            ix,
            y + 2.0,
            iw,
            card[3] - 6.0,
            i18n.t("blocking.ref2d.empty_refs"),
            false,
            76,
            color_from_argb(TEXT_MUTED),
        );
        return;
    }

    let active_ref = &refs[sel_idx];
    let subtitle = format!("{} | {}", set.name, active_ref.label);
    controls.text_styled(
        fs,
        swash,
        buf,
        width,
        height,
        ix,
        y,
        ix1 as i32,
        &subtitle,
        false,
        74,
        color_from_argb(TEXT_MUTED),
    );
    y += 16.0;

    let chip_h = 22.0;
    let footer_h = chip_h + 6.0;
    let img_y1 = (card[3] - footer_h - 4.0).max(y + 32.0);
    let img_well: Rect = [ix, y, ix1, img_y1];

    rect(
        buf,
        width,
        height,
        img_well[0] as i32,
        img_well[1] as i32,
        (img_well[2] - img_well[0]) as i32,
        (img_well[3] - img_well[1]) as i32,
        0xFF0A_0E15,
    );
    rect_border(
        buf,
        width,
        height,
        img_well[0] as i32,
        img_well[1] as i32,
        (img_well[2] - img_well[0]) as i32,
        (img_well[3] - img_well[1]) as i32,
        1,
        BORDER,
    );

    let key = set_ref_cache_key(&set.id, active_ref);
    let frame_opt = state
        .blocking_ui
        .set_ref_thumb_cache
        .get(&key)
        .and_then(Option::as_ref);

    let inner_well: Rect = [
        img_well[0] + 3.0,
        img_well[1] + 3.0,
        img_well[2] - 3.0,
        img_well[3] - 3.0,
    ];
    if let Some(frame) = frame_opt {
        let dst = fit_aspect_rect(inner_well, frame.width, frame.height);
        blit_rgb_scaled(buf, width, height, dst, &frame.pixels, frame.width, frame.height);
    } else {
        let missing = i18n.tf("blocking.ref2d.missing_img", &[("path", &active_ref.path)]);
        controls.text_wrapped(
            fs,
            swash,
            buf,
            width,
            height,
            inner_well[0] + 4.0,
            inner_well[1] + 6.0,
            (inner_well[2] - inner_well[0] - 8.0).max(24.0),
            inner_well[3] - 2.0,
            &missing,
            false,
            74,
            color_from_argb(TEXT_MUTED),
        );
    }
    controls.target(img_well, Action::OpenBlockingSetRefLightbox(sel_idx));

    let chip_y = img_y1 + 4.0;
    if chip_y + chip_h <= card[3] - 2.0 {
        paint_view_chip_strip(
            refs,
            sel_idx,
            controls,
            fs,
            swash,
            buf,
            width,
            height,
            ix,
            chip_y,
            ix1,
            chip_h,
            i18n.t("blocking.ref2d.prev"),
            i18n.t("blocking.ref2d.next"),
            false,
        );
    }
}

/// Paint the full-window SpatialSet 2D Reference Lightbox Modal Overlay.
#[allow(clippy::too_many_arguments)]
pub(crate) fn paint_blocking_set_ref_lightbox_overlay(
    state: &WorkbenchState,
    controls: &mut Controls,
    fs: &mut FontSystem,
    swash: &mut SwashCache,
    buf: &mut [u32],
    width: usize,
    height: usize,
) {
    let Some((ref set_id, ref_idx)) = state.blocking_ui.set_ref_lightbox else {
        return;
    };
    let Some(set) = state.project.set(set_id) else {
        return;
    };
    if set.reference_images.is_empty() {
        return;
    }
    let idx = ref_idx.min(set.reference_images.len() - 1);
    let active_ref = &set.reference_images[idx];
    let i18n = &state.i18n;

    let backdrop: Rect = [0.0, 0.0, width as f32, height as f32];
    rect(buf, width, height, 0, 0, width as i32, height as i32, 0xCC06_090F);
    controls.target(backdrop, Action::CloseBlockingSetRefLightbox);

    let max_mw = (width as f32 - 20.0).max(240.0);
    let max_mh = (height as f32 - 20.0).max(220.0);
    let mw = (width as f32 * 0.86).clamp(320.0, 1140.0).min(max_mw);
    let mh = (height as f32 * 0.86).clamp(280.0, 820.0).min(max_mh);
    let mx0 = ((width as f32 - mw) * 0.5).max(10.0);
    let my0 = ((height as f32 - mh) * 0.5).max(10.0);
    let modal: Rect = [mx0, my0, mx0 + mw, my0 + mh];

    rect(
        buf,
        width,
        height,
        modal[0] as i32,
        modal[1] as i32,
        mw as i32,
        mh as i32,
        SURFACE,
    );
    rect_border(
        buf,
        width,
        height,
        modal[0] as i32,
        modal[1] as i32,
        mw as i32,
        mh as i32,
        2,
        ACCENT_BLUE,
    );
    // Absorb clicks inside modal outside explicit controls
    controls.target(modal, Action::OpenBlockingSetRefLightbox(idx));

    let close_lbl = i18n.t("blocking.ref2d.close");
    let close_w = (controls.width(fs, close_lbl) + 18.0).clamp(76.0, 120.0);
    let title = format!(
        "{} | {} ({}/{})",
        set.name,
        active_ref.label,
        idx + 1,
        set.reference_images.len()
    );
    controls.text_styled(
        fs,
        swash,
        buf,
        width,
        height,
        modal[0] + 12.0,
        modal[1] + 10.0,
        (modal[2] - close_w - 18.0).max(modal[0] + 80.0) as i32,
        &title,
        true,
        92,
        color_from_argb(TEXT_PRIMARY),
    );
    controls.button(
        fs,
        swash,
        buf,
        width,
        height,
        [modal[2] - close_w - 10.0, modal[1] + 8.0, modal[2] - 10.0, modal[1] + 32.0],
        close_lbl,
        SURFACE_ALT,
        color_from_argb(TEXT_PRIMARY),
        Action::CloseBlockingSetRefLightbox,
    );

    let bar_y = modal[1] + 38.0;
    let bar_h = 24.0;
    paint_view_chip_strip(
        &set.reference_images,
        idx,
        controls,
        fs,
        swash,
        buf,
        width,
        height,
        modal[0] + 12.0,
        bar_y,
        modal[2] - 12.0,
        bar_h,
        i18n.t("blocking.ref2d.prev"),
        i18n.t("blocking.ref2d.next"),
        true,
    );

    let img_outer: Rect = [
        modal[0] + 12.0,
        bar_y + bar_h + 8.0,
        modal[2] - 12.0,
        (modal[3] - 36.0).max(bar_y + bar_h + 48.0),
    ];
    rect(
        buf,
        width,
        height,
        img_outer[0] as i32,
        img_outer[1] as i32,
        (img_outer[2] - img_outer[0]) as i32,
        (img_outer[3] - img_outer[1]) as i32,
        0xFF0A_0D13,
    );

    let thumb_key = set_ref_cache_key(&set.id, active_ref);
    let frame_opt = state
        .blocking_ui
        .set_ref_lightbox_frame
        .as_ref()
        .filter(|((sid, i), _)| sid == &set.id && *i == idx)
        .map(|(_, f)| f)
        .or_else(|| {
            state
                .blocking_ui
                .set_ref_thumb_cache
                .get(&thumb_key)
                .and_then(Option::as_ref)
        });

    if let Some(frame) = frame_opt {
        let dst = fit_aspect_rect(img_outer, frame.width, frame.height);
        blit_rgb_scaled(buf, width, height, dst, &frame.pixels, frame.width, frame.height);
    } else {
        let missing = i18n.tf("blocking.ref2d.missing_img", &[("path", &active_ref.path)]);
        controls.text_wrapped(
            fs,
            swash,
            buf,
            width,
            height,
            img_outer[0] + 14.0,
            img_outer[1] + 16.0,
            (img_outer[2] - img_outer[0] - 28.0).max(60.0),
            img_outer[3] - 8.0,
            &missing,
            false,
            86,
            color_from_argb(TEXT_MUTED),
        );
    }

    let foot = if let Some(ref notes) = active_ref.notes {
        format!("{notes} | {}", i18n.t("blocking.ref2d.lightbox_hint"))
    } else {
        format!("{} | {}", active_ref.path, i18n.t("blocking.ref2d.lightbox_hint"))
    };
    controls.text_styled(
        fs,
        swash,
        buf,
        width,
        height,
        modal[0] + 12.0,
        modal[3] - 26.0,
        (modal[2] - 12.0) as i32,
        &foot,
        false,
        78,
        color_from_argb(TEXT_MUTED),
    );
}
