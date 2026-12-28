//! Compact "First Frame (Keyframe)" thumbnail strip painted inside Tab 4 (`4. Video`)
//! showing real decoded PNG thumbnails, Select/Approve controls, `+ Import First Frame`,
//! and `Text-Only (No First Frame)` toggle with explicit readiness badge.

use crate::state::WorkbenchState;
use cosmic_text::{FontSystem, SwashCache};
use vcue_gui_primitives::{
    controls::{Action, Controls, FilePickerKind, Rect},
    pixels::{blit_rgb_scaled, color_from_argb, rect, rect_border},
    ACCENT_AMBER, ACCENT_BLUE, BORDER, STATUS_PASS, SURFACE_ALT, TEXT_MUTED, TEXT_PRIMARY,
};

pub(crate) const FIRST_FRAME_STRIP_H: f32 = 88.0;

#[allow(clippy::too_many_arguments)]
pub(crate) fn paint_first_frame_strip(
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
    let x0 = bounds[0];
    let y0 = bounds[1];
    let w = (bounds[2] - bounds[0]).max(200.0);
    let h = (bounds[3] - bounds[1]).max(60.0);

    rect(buf, width, height, x0 as i32, y0 as i32, w as i32, h as i32, 0xFF12_161E);
    rect_border(buf, width, height, x0 as i32, y0 as i32, w as i32, h as i32, 1, BORDER);

    let Some(shot) = state.current_shot() else {
        return;
    };

    // Row 1: Title + Readiness Badge + Import & Text-Only Buttons
    let row_y = y0 + 5.0;
    let mut cx = x0 + 8.0;
    let title_w = controls.text_styled(
        fs,
        swash,
        buf,
        width,
        height,
        cx,
        row_y + 3.0,
        (bounds[2] - 260.0) as i32,
        i18n.t("video.first_frame.title"),
        true,
        85,
        color_from_argb(TEXT_PRIMARY),
    );
    cx += title_w + 8.0;

    let (badge_lbl, badge_bg, badge_ink) = if shot.no_first_frame {
        (
            i18n.t("video.first_frame.status_text_only"),
            ACCENT_BLUE,
            TEXT_PRIMARY,
        )
    } else if shot.is_first_frame_ready_for_final_video() {
        (
            i18n.t("video.first_frame.status_ready"),
            STATUS_PASS,
            0xFF0A_0D12,
        )
    } else {
        (
            i18n.t("video.first_frame.badge_unapproved"),
            ACCENT_AMBER,
            0xFF0A_0D12,
        )
    };
    controls.pill(
        fs,
        swash,
        buf,
        width,
        height,
        cx,
        row_y + 2.0,
        badge_lbl,
        badge_bg,
        color_from_argb(badge_ink),
    );

    let imp_lbl = i18n.t("video.first_frame.import");
    let to_lbl = if shot.no_first_frame {
        i18n.t("video.first_frame.text_only_on")
    } else {
        i18n.t("video.first_frame.text_only")
    };
    let text_only_w = (controls.width(fs, to_lbl) + 14.0).ceil().max(120.0);
    let import_w = (controls.width(fs, imp_lbl) + 14.0).ceil().max(120.0);
    let tx_x = bounds[2] - text_only_w - 8.0;
    let imp_x = tx_x - import_w - 6.0;
    controls.button(
        fs,
        swash,
        buf,
        width,
        height,
        [imp_x, row_y, imp_x + import_w, row_y + 24.0],
        imp_lbl,
        SURFACE_ALT,
        color_from_argb(TEXT_PRIMARY),
        Action::OpenFilePicker(FilePickerKind::ShotFirstFrame),
    );
    controls.button(
        fs,
        swash,
        buf,
        width,
        height,
        [tx_x, row_y, tx_x + text_only_w, row_y + 24.0],
        to_lbl,
        if shot.no_first_frame { ACCENT_AMBER } else { SURFACE_ALT },
        color_from_argb(if shot.no_first_frame { 0xFF0A_0D12 } else { TEXT_PRIMARY }),
        Action::ToggleNoFirstFrame,
    );

    // Row 2: Candidate thumbnail cards
    let strip_y = y0 + 34.0;
    let card_h = (bounds[3] - strip_y - 6.0).max(48.0);
    if shot.first_frames.is_empty() {
        controls.text_styled(
            fs,
            swash,
            buf,
            width,
            height,
            x0 + 10.0,
            strip_y + 16.0,
            (bounds[2] - 10.0) as i32,
            i18n.t("video.first_frame.empty"),
            false,
            82,
            color_from_argb(TEXT_MUTED),
        );
        return;
    }

    let card_w = 148.0;
    let mut card_x = x0 + 8.0;
    for (idx, cand) in shot.first_frames.iter().enumerate() {
        if card_x + card_w > bounds[2] - 6.0 {
            break;
        }
        let is_sel = shot.selected_first_frame_id.as_deref() == Some(cand.id.as_str());
        let is_appr = shot.approved_first_frame_id.as_deref() == Some(cand.id.as_str());
        let border_col = if is_appr {
            STATUS_PASS
        } else if is_sel {
            ACCENT_BLUE
        } else {
            BORDER
        };
        let card_rect: Rect = [card_x, strip_y, card_x + card_w, strip_y + card_h];
        rect(
            buf,
            width,
            height,
            card_rect[0] as i32,
            card_rect[1] as i32,
            card_w as i32,
            card_h as i32,
            0xFF0A_0D12,
        );
        rect_border(
            buf,
            width,
            height,
            card_rect[0] as i32,
            card_rect[1] as i32,
            card_w as i32,
            card_h as i32,
            if is_appr || is_sel { 2 } else { 1 },
            border_col,
        );

        let thumb_rect: Rect = [
            card_x + 4.0,
            strip_y + 4.0,
            card_x + 76.0,
            strip_y + card_h - 4.0,
        ];
        if let Some(frame) = state.first_frame_cache.get(&cand.id) {
            blit_rgb_scaled(
                buf,
                width,
                height,
                thumb_rect,
                &frame.pixels,
                frame.width,
                frame.height,
            );
        } else {
            rect(
                buf,
                width,
                height,
                thumb_rect[0] as i32,
                thumb_rect[1] as i32,
                (thumb_rect[2] - thumb_rect[0]) as i32,
                (thumb_rect[3] - thumb_rect[1]) as i32,
                SURFACE_ALT,
            );
            controls.text_styled(
                fs,
                swash,
                buf,
                width,
                height,
                thumb_rect[0] + 6.0,
                thumb_rect[1] + 14.0,
                thumb_rect[2] as i32,
                &format!("#{}", idx + 1),
                true,
                80,
                color_from_argb(TEXT_MUTED),
            );
        }
        // Clicking the thumbnail selects this first-frame candidate
        controls.target(thumb_rect, Action::SelectFirstFrame(idx));

        let right_x = card_x + 80.0;
        let btn_w = card_x + card_w - right_x - 4.0;
        let tag = if is_appr {
            i18n.t("video.first_frame.badge_approved")
        } else if is_sel {
            i18n.t("video.first_frame.badge_selected")
        } else {
            i18n.t("video.first_frame.select")
        };
        controls.button(
            fs,
            swash,
            buf,
            width,
            height,
            [right_x, strip_y + 3.0, right_x + btn_w, strip_y + 22.0],
            tag,
            if is_sel { ACCENT_BLUE } else { SURFACE_ALT },
            color_from_argb(TEXT_PRIMARY),
            Action::SelectFirstFrame(idx),
        );
        controls.button(
            fs,
            swash,
            buf,
            width,
            height,
            [right_x, strip_y + 25.0, right_x + btn_w, strip_y + 44.0],
            if is_appr {
                i18n.t("video.first_frame.badge_approved")
            } else {
                i18n.t("video.first_frame.approve")
            },
            if is_appr { STATUS_PASS } else { SURFACE_ALT },
            color_from_argb(if is_appr { 0xFF0A_0D12 } else { TEXT_PRIMARY }),
            Action::ApproveFirstFrame(idx),
        );

        card_x += card_w + 6.0;
    }
}
