//! V13-3 Sheet Image Lightbox Overlay & V13-4 `0. Watch` Shot Canonical Faces side panel.

use crate::state::WorkbenchState;
use cosmic_text::{FontSystem, SwashCache};
use vcue_gui_primitives::{
    controls::{Action, Controls, Rect},
    pixels::{blit_rgb_scaled, color_from_argb, rect, rect_border},
    ACCENT_BLUE, BORDER, SURFACE, SURFACE_ALT, TEXT_MUTED, TEXT_PRIMARY,
};
use vcue_model::{sheet_age_display, sheet_display_name, sheet_title_display};

const VIEW_KEYS: [&str; 5] = [
    "characters.view.face",
    "characters.view.front",
    "characters.view.left",
    "characters.view.right",
    "characters.view.back",
];

fn fit_aspect_rect(outer: Rect, img_w: u32, img_h: u32) -> Rect {
    let ow = (outer[2] - outer[0]).max(16.0);
    let oh = (outer[3] - outer[1]).max(16.0);
    let aspect = (img_w.max(1) as f32) / (img_h.max(1) as f32);
    let (w, h) = if ow / oh > aspect {
        (oh * aspect, oh)
    } else {
        (ow, ow / aspect)
    };
    let dx = (ow - w) * 0.5;
    let dy = (oh - h) * 0.5;
    [outer[0] + dx, outer[1] + dy, outer[0] + dx + w, outer[1] + dy + h]
}

/// Paint the V13-4 "Shot Characters" canonical faces strip beside the `0. Watch` video frame.
#[allow(clippy::too_many_arguments)]
pub(crate) fn paint_v0_shot_chars_strip(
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
    let lang = i18n.active_code();
    rect(
        buf,
        width,
        height,
        bounds[0] as i32,
        bounds[1] as i32,
        (bounds[2] - bounds[0]) as i32,
        (bounds[3] - bounds[1]) as i32,
        0xFF0E_131C,
    );
    rect_border(
        buf,
        width,
        height,
        bounds[0] as i32,
        bounds[1] as i32,
        (bounds[2] - bounds[0]) as i32,
        (bounds[3] - bounds[1]) as i32,
        1,
        ACCENT_BLUE,
    );

    let x0 = bounds[0] + 8.0;
    let x1 = bounds[2] - 8.0;
    let inner_w = (x1 - x0).max(80.0);
    controls.text_styled(
        fs,
        swash,
        buf,
        width,
        height,
        x0,
        bounds[1] + 6.0,
        (x1 - 24.0) as i32,
        i18n.t("v0.shot_chars.title"),
        true,
        82,
        color_from_argb(TEXT_PRIMARY),
    );
    controls.button(
        fs,
        swash,
        buf,
        width,
        height,
        [x1 - 22.0, bounds[1] + 4.0, x1, bounds[1] + 22.0],
        "x",
        SURFACE_ALT,
        color_from_argb(TEXT_PRIMARY),
        Action::ToggleV0ShotChars,
    );

    let linked: Vec<usize> = state
        .current_shot()
        .map(|sh| {
            sh.sheet_ids
                .iter()
                .filter_map(|sid| state.project.sheets.iter().position(|s| &s.id == sid))
                .collect()
        })
        .unwrap_or_default();

    let list_top = bounds[1] + 28.0;
    let list_bottom = bounds[3] - 18.0;
    if linked.is_empty() {
        controls.text_wrapped(
            fs,
            swash,
            buf,
            width,
            height,
            x0,
            list_top + 8.0,
            inner_w,
            list_bottom,
            i18n.t("v0.shot_chars.empty"),
            false,
            78,
            color_from_argb(TEXT_MUTED),
        );
        return;
    }

    let avail_h = (list_bottom - list_top).max(60.0);
    let cols: usize = if linked.len() > 2 && inner_w >= 170.0 { 2 } else { 1 };
    let rows = linked.len().div_ceil(cols).max(1);
    let gap = 6.0;
    let cell_w = ((inner_w - gap * (cols.saturating_sub(1) as f32)) / (cols as f32)).max(64.0);
    let cell_h = ((avail_h - gap * (rows.saturating_sub(1) as f32)) / (rows as f32)).clamp(56.0, 180.0);

    for (pos, &sheet_idx) in linked.iter().enumerate() {
        let Some(sheet) = state.project.sheets.get(sheet_idx) else {
            continue;
        };
        let col = pos % cols;
        let row = pos / cols;
        let cx0 = x0 + (col as f32) * (cell_w + gap);
        let cy0 = list_top + (row as f32) * (cell_h + gap);
        let cy1 = (cy0 + cell_h).min(list_bottom);
        if cy0 + 44.0 > list_bottom {
            break;
        }
        let card: Rect = [cx0, cy0, cx0 + cell_w, cy1];
        rect(
            buf,
            width,
            height,
            card[0] as i32,
            card[1] as i32,
            (card[2] - card[0]) as i32,
            (card[3] - card[1]) as i32,
            SURFACE,
        );
        rect_border(
            buf,
            width,
            height,
            card[0] as i32,
            card[1] as i32,
            (card[2] - card[0]) as i32,
            (card[3] - card[1]) as i32,
            1,
            BORDER,
        );

        let label_h = 30.0;
        let img_outer: Rect = [
            card[0] + 3.0,
            card[1] + 3.0,
            card[2] - 3.0,
            (card[3] - label_h).max(card[1] + 24.0),
        ];
        let (angle_idx, frame_opt) =
            if let Some(f) = state.sheet_view_cache.get(&(sheet.id.clone(), 0)) {
                (0usize, Some(f))
            } else if let Some(f) = state.sheet_view_cache.get(&(sheet.id.clone(), 1)) {
                (1usize, Some(f))
            } else {
                (0usize, None)
            };

        if let Some(frame) = frame_opt {
            let dst = fit_aspect_rect(img_outer, frame.width, frame.height);
            blit_rgb_scaled(buf, width, height, dst, &frame.pixels, frame.width, frame.height);
        } else {
            controls.text_styled(
                fs,
                swash,
                buf,
                width,
                height,
                img_outer[0] + 4.0,
                img_outer[1] + 10.0,
                (img_outer[2] - 4.0) as i32,
                i18n.t("characters.empty_view"),
                false,
                72,
                color_from_argb(TEXT_MUTED),
            );
        }

        let name = sheet_display_name(&state.project, sheet, lang);
        let age = sheet_age_display(sheet, lang);
        controls.text_styled(
            fs,
            swash,
            buf,
            width,
            height,
            card[0] + 5.0,
            card[3] - label_h + 1.0,
            (card[2] - 4.0) as i32,
            &name,
            true,
            78,
            color_from_argb(TEXT_PRIMARY),
        );
        controls.text_styled(
            fs,
            swash,
            buf,
            width,
            height,
            card[0] + 5.0,
            card[3] - 15.0,
            (card[2] - 4.0) as i32,
            &age,
            false,
            70,
            color_from_argb(TEXT_MUTED),
        );
        controls.target(card, Action::OpenSheetLightbox(sheet_idx, angle_idx));
    }

    controls.text_styled(
        fs,
        swash,
        buf,
        width,
        height,
        x0,
        bounds[3] - 16.0,
        x1 as i32,
        i18n.t("v0.shot_chars.click_hint"),
        false,
        70,
        color_from_argb(TEXT_MUTED),
    );
}

/// Paint the V13-3 Full-Resolution Character Sheet Lightbox Modal Overlay.
#[allow(clippy::too_many_arguments)]
pub(crate) fn paint_sheet_lightbox_overlay(
    state: &WorkbenchState,
    controls: &mut Controls,
    fs: &mut FontSystem,
    swash: &mut SwashCache,
    buf: &mut [u32],
    width: usize,
    height: usize,
) {
    let Some((sheet_idx, angle_idx)) = state.v0.sheet_lightbox else {
        return;
    };
    let Some(sheet) = state.project.sheets.get(sheet_idx) else {
        return;
    };
    let i18n = &state.i18n;
    let lang = i18n.active_code();

    let backdrop: Rect = [0.0, 0.0, width as f32, height as f32];
    rect(buf, width, height, 0, 0, width as i32, height as i32, 0xCC06_090F);
    controls.target(backdrop, Action::CloseSheetLightbox);

    let mw = (width as f32 * 0.84).clamp(480.0, 1120.0);
    let mh = (height as f32 * 0.86).clamp(400.0, 820.0);
    let mx0 = ((width as f32 - mw) * 0.5).max(16.0);
    let my0 = ((height as f32 - mh) * 0.5).max(16.0);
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
    // Absorb clicks inside modal except explicit controls
    controls.target(modal, Action::OpenSheetLightbox(sheet_idx, angle_idx));

    let title = format!(
        "{}  |  {}",
        sheet_title_display(&state.project, sheet, lang),
        i18n.t(VIEW_KEYS[angle_idx % 5])
    );
    controls.text_styled(
        fs,
        swash,
        buf,
        width,
        height,
        modal[0] + 14.0,
        modal[1] + 10.0,
        (modal[2] - 116.0) as i32,
        &title,
        true,
        98,
        color_from_argb(TEXT_PRIMARY),
    );
    controls.button(
        fs,
        swash,
        buf,
        width,
        height,
        [modal[2] - 108.0, modal[1] + 8.0, modal[2] - 12.0, modal[1] + 32.0],
        i18n.t("characters.lightbox_close"),
        SURFACE_ALT,
        color_from_argb(TEXT_PRIMARY),
        Action::CloseSheetLightbox,
    );

    // Angle switcher bar
    let mut bx = modal[0] + 14.0;
    let by = modal[1] + 38.0;
    let view_present = [
        sheet.views.face.is_some(),
        sheet.views.front.is_some(),
        sheet.views.left.is_some(),
        sheet.views.right.is_some(),
        sheet.views.back.is_some(),
    ];
    for (idx, key) in VIEW_KEYS.iter().enumerate() {
        let lbl = i18n.t(key);
        let bw = (controls.width(fs, lbl) + 18.0).clamp(56.0, 96.0);
        let active = idx == (angle_idx % 5);
        let bg = if active {
            ACCENT_BLUE
        } else if view_present[idx] {
            SURFACE_ALT
        } else {
            0xFF12_1720
        };
        controls.button(
            fs,
            swash,
            buf,
            width,
            height,
            [bx, by, bx + bw, by + 24.0],
            lbl,
            bg,
            color_from_argb(if view_present[idx] || active {
                TEXT_PRIMARY
            } else {
                TEXT_MUTED
            }),
            Action::OpenSheetLightbox(sheet_idx, idx),
        );
        bx += bw + 6.0;
    }

    let img_outer: Rect = [modal[0] + 14.0, by + 32.0, modal[2] - 14.0, modal[3] - 42.0];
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
    let frame_opt = state
        .v0
        .lightbox_frame
        .as_ref()
        .filter(|(k, _)| *k == (sheet_idx, angle_idx % 5))
        .map(|(_, f)| f)
        .or_else(|| state.sheet_view_cache.get(&(sheet.id.clone(), angle_idx % 5)));

    if let Some(frame) = frame_opt {
        let dst = fit_aspect_rect(img_outer, frame.width, frame.height);
        blit_rgb_scaled(buf, width, height, dst, &frame.pixels, frame.width, frame.height);
    } else {
        controls.text_styled(
            fs,
            swash,
            buf,
            width,
            height,
            img_outer[0] + 16.0,
            img_outer[1] + 20.0,
            (img_outer[2] - 16.0) as i32,
            i18n.t("characters.empty_view"),
            false,
            92,
            color_from_argb(TEXT_MUTED),
        );
    }

    let foot = format!("{}  |  {}", sheet.outfit, i18n.t("characters.lightbox_hint"));
    controls.text_styled(
        fs,
        swash,
        buf,
        width,
        height,
        modal[0] + 14.0,
        modal[3] - 30.0,
        (modal[2] - 14.0) as i32,
        &foot,
        false,
        80,
        color_from_argb(TEXT_MUTED),
    );
}
