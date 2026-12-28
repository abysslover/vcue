//! Large (`>= 120x68px`) visual anchor candidate picker overlay and folder-navigable
//! built-in file/folder browser overlay for `vcue-gui`.

use crate::state::WorkbenchState;
use cosmic_text::{FontSystem, SwashCache};
use vcue_gui_primitives::{
    controls::{Action, Controls, FilePickerKind, Rect},
    pixels::{blit_rgb_scaled, color_from_argb, rect, rect_border},
    ACCENT_AMBER, ACCENT_BLUE, BORDER, STATUS_PASS, SURFACE, SURFACE_ALT, TEXT_MUTED, TEXT_PRIMARY,
};
use vcue_model::PROJECT_V4_FILENAME;

/// Render large (`>= 148x84px`) before/after anchor candidate cards so users can clearly
/// distinguish clean frames by eye without squinting at tiny thumbnails.
#[allow(clippy::too_many_arguments)]
pub(crate) fn paint_anchor_picker_overlay(
    state: &WorkbenchState,
    controls: &mut Controls,
    fs: &mut FontSystem,
    swash: &mut SwashCache,
    buf: &mut [u32],
    width: usize,
    height: usize,
) {
    let i18n = &state.i18n;
    rect(
        buf,
        width,
        height,
        0,
        52,
        width as i32,
        (height.saturating_sub(86)) as i32,
        0xAA08_0B10,
    );

    let panel_w = (width as f32 - 80.0).clamp(620.0, 960.0);
    let panel_h = (height as f32 - 140.0).clamp(380.0, 560.0);
    let x0 = ((width as f32 - panel_w) * 0.5).max(20.0);
    let y0 = ((height as f32 - panel_h) * 0.5).max(60.0);
    let panel: Rect = [x0, y0, x0 + panel_w, y0 + panel_h];

    rect(
        buf,
        width,
        height,
        panel[0] as i32,
        panel[1] as i32,
        panel_w as i32,
        panel_h as i32,
        SURFACE,
    );
    rect_border(
        buf,
        width,
        height,
        panel[0] as i32,
        panel[1] as i32,
        panel_w as i32,
        panel_h as i32,
        2,
        ACCENT_BLUE,
    );

    let rx = panel[0] + 16.0;
    let rw = panel_w - 32.0;
    let mut y = panel[1] + 14.0;

    controls.text_styled(
        fs,
        swash,
        buf,
        width,
        height,
        rx,
        y,
        (panel[2] - 120.0) as i32,
        i18n.t("video.anchors.subtitle"),
        true,
        104,
        color_from_argb(TEXT_PRIMARY),
    );
    controls.button(
        fs,
        swash,
        buf,
        width,
        height,
        [panel[2] - 108.0, y - 2.0, panel[2] - 16.0, y + 26.0],
        i18n.t("video.anchors.close"),
        SURFACE_ALT,
        color_from_argb(TEXT_PRIMARY),
        Action::ToggleAnchorOverlay,
    );
    y += 34.0;

    // Row 1: Before anchor candidates
    let bf_s = state.before_anchor_frame.to_string();
    let before_status = if state.before_anchor_picked {
        i18n.tf("video.anchors.picked", &[("f", &bf_s)])
    } else {
        i18n.tf("video.anchors.unpicked", &[("f", &bf_s)])
    };
    let ds_s = state.defect_start.to_string();
    let before_hdr = i18n.tf(
        "video.anchors.before_hdr",
        &[("status", &before_status), ("start", &ds_s)],
    );
    controls.text_styled(
        fs,
        swash,
        buf,
        width,
        height,
        rx,
        y,
        (panel[2] - 16.0) as i32,
        &before_hdr,
        true,
        92,
        color_from_argb(ACCENT_BLUE),
    );
    y += 24.0;

    let count_b = state.anchor_before_candidates.len().clamp(1, 5);
    let gap = 10.0;
    let card_w = ((rw - gap * (count_b.saturating_sub(1) as f32)) / count_b as f32)
        .clamp(132.0, 200.0);
    let card_h = (card_w * 9.0 / 16.0).clamp(76.0, 114.0);

    if state.anchor_before_candidates.is_empty() {
        controls.text_styled(
            fs,
            swash,
            buf,
            width,
            height,
            rx,
            y + 12.0,
            (panel[2] - 16.0) as i32,
            i18n.t("video.anchors.empty_before"),
            false,
            88,
            color_from_argb(TEXT_MUTED),
        );
    } else {
        for (i, cand) in state.anchor_before_candidates.iter().take(5).enumerate() {
            let cx = rx + i as f32 * (card_w + gap);
            let cr: Rect = [cx, y, cx + card_w, y + card_h + 22.0];
            let img_r: Rect = [cx + 2.0, y + 2.0, cx + card_w - 2.0, y + card_h];
            rect(
                buf,
                width,
                height,
                cr[0] as i32,
                cr[1] as i32,
                card_w as i32,
                (card_h + 22.0) as i32,
                SURFACE_ALT,
            );
            blit_rgb_scaled(
                buf,
                width,
                height,
                img_r,
                &cand.frame.pixels,
                cand.frame.width,
                cand.frame.height,
            );
            let picked = state.before_anchor_picked && cand.frame_index == state.before_anchor_frame;
            let bcol = if picked {
                STATUS_PASS
            } else if cand.recommended {
                ACCENT_AMBER
            } else {
                BORDER
            };
            rect_border(
                buf,
                width,
                height,
                cr[0] as i32,
                cr[1] as i32,
                card_w as i32,
                (card_h + 22.0) as i32,
                if picked { 3 } else { 1 },
                bcol,
            );
            let fi_s = cand.frame_index.to_string();
            let tag = if picked {
                i18n.tf("video.anchors.tag_picked", &[("f", &fi_s)])
            } else if cand.recommended {
                i18n.tf("video.anchors.tag_rec", &[("f", &fi_s)])
            } else {
                format!("#{fi_s}")
            };
            controls.text_styled(
                fs,
                swash,
                buf,
                width,
                height,
                cx + 6.0,
                y + card_h + 3.0,
                (cx + card_w - 4.0) as i32,
                &tag,
                true,
                82,
                color_from_argb(if picked {
                    STATUS_PASS
                } else if cand.recommended {
                    ACCENT_AMBER
                } else {
                    TEXT_PRIMARY
                }),
            );
            controls.target(cr, Action::PickBeforeAnchor(cand.frame_index));
        }
    }
    y += card_h + 38.0;

    // Row 2: After anchor candidates (when keep_after is active)
    if state.keep_after {
        let af_s = state.after_anchor_frame.to_string();
        let after_status = if state.after_anchor_picked {
            i18n.tf("video.anchors.picked", &[("f", &af_s)])
        } else {
            i18n.tf("video.anchors.unpicked", &[("f", &af_s)])
        };
        let de_s = state.defect_end.to_string();
        let after_hdr = i18n.tf(
            "video.anchors.after_hdr",
            &[("status", &after_status), ("end", &de_s)],
        );
        controls.text_styled(
            fs,
            swash,
            buf,
            width,
            height,
            rx,
            y,
            (panel[2] - 16.0) as i32,
            &after_hdr,
            true,
            92,
            color_from_argb(ACCENT_AMBER),
        );
        y += 24.0;

        if state.anchor_after_candidates.is_empty() {
            controls.text_styled(
                fs,
                swash,
                buf,
                width,
                height,
                rx,
                y + 12.0,
                (panel[2] - 16.0) as i32,
                i18n.t("video.anchors.empty_after"),
                false,
                88,
                color_from_argb(TEXT_MUTED),
            );
        } else {
            let count_a = state.anchor_after_candidates.len().clamp(1, 5);
            let card_wa = ((rw - gap * (count_a.saturating_sub(1) as f32)) / count_a as f32)
                .clamp(132.0, 200.0);
            let card_ha = (card_wa * 9.0 / 16.0).clamp(76.0, 114.0);
            for (i, cand) in state.anchor_after_candidates.iter().take(5).enumerate() {
                let cx = rx + i as f32 * (card_wa + gap);
                let cr: Rect = [cx, y, cx + card_wa, y + card_ha + 22.0];
                let img_r: Rect = [cx + 2.0, y + 2.0, cx + card_wa - 2.0, y + card_ha];
                rect(
                    buf,
                    width,
                    height,
                    cr[0] as i32,
                    cr[1] as i32,
                    card_wa as i32,
                    (card_ha + 22.0) as i32,
                    SURFACE_ALT,
                );
                blit_rgb_scaled(
                    buf,
                    width,
                    height,
                    img_r,
                    &cand.frame.pixels,
                    cand.frame.width,
                    cand.frame.height,
                );
                let picked =
                    state.after_anchor_picked && cand.frame_index == state.after_anchor_frame;
                let bcol = if picked {
                    STATUS_PASS
                } else if cand.recommended {
                    ACCENT_AMBER
                } else {
                    BORDER
                };
                rect_border(
                    buf,
                    width,
                    height,
                    cr[0] as i32,
                    cr[1] as i32,
                    card_wa as i32,
                    (card_ha + 22.0) as i32,
                    if picked { 3 } else { 1 },
                    bcol,
                );
                let fi_s = cand.frame_index.to_string();
                let tag = if picked {
                    i18n.tf("video.anchors.tag_picked", &[("f", &fi_s)])
                } else if cand.recommended {
                    i18n.tf("video.anchors.tag_rec", &[("f", &fi_s)])
                } else {
                    format!("#{fi_s}")
                };
                controls.text_styled(
                    fs,
                    swash,
                    buf,
                    width,
                    height,
                    cx + 6.0,
                    y + card_ha + 3.0,
                    (cx + card_wa - 4.0) as i32,
                    &tag,
                    true,
                    82,
                    color_from_argb(if picked {
                        STATUS_PASS
                    } else if cand.recommended {
                        ACCENT_AMBER
                    } else {
                        TEXT_PRIMARY
                    }),
                );
                controls.target(cr, Action::PickAfterAnchor(cand.frame_index));
            }
        }
    } else {
        controls.text_styled(
            fs,
            swash,
            buf,
            width,
            height,
            rx,
            y,
            (panel[2] - 16.0) as i32,
            i18n.t("video.anchors.regen_note"),
            false,
            88,
            color_from_argb(TEXT_MUTED),
        );
    }
}

/// Render the folder-navigable built-in file & folder browser overlay when `state.file_picker` is open.
#[allow(clippy::too_many_arguments)]
pub(crate) fn paint_file_picker_overlay(
    state: &WorkbenchState,
    controls: &mut Controls,
    fs: &mut FontSystem,
    swash: &mut SwashCache,
    buf: &mut [u32],
    width: usize,
    height: usize,
) {
    let Some(ref fp) = state.file_picker else {
        return;
    };
    let i18n = &state.i18n;
    rect(
        buf,
        width,
        height,
        0,
        52,
        width as i32,
        (height.saturating_sub(86)) as i32,
        0xAA08_0B10,
    );

    let panel_w = (width as f32 * 0.66).clamp(540.0, 820.0);
    let panel_h = (height as f32 - 130.0).clamp(360.0, 580.0);
    let x0 = ((width as f32 - panel_w) * 0.5).max(20.0);
    let y0 = ((height as f32 - panel_h) * 0.5).max(58.0);
    let panel: Rect = [x0, y0, x0 + panel_w, y0 + panel_h];

    rect(
        buf,
        width,
        height,
        panel[0] as i32,
        panel[1] as i32,
        panel_w as i32,
        panel_h as i32,
        SURFACE,
    );
    rect_border(
        buf,
        width,
        height,
        panel[0] as i32,
        panel[1] as i32,
        panel_w as i32,
        panel_h as i32,
        2,
        ACCENT_BLUE,
    );

    let rx = panel[0] + 14.0;
    let rw = panel_w - 28.0;
    let mut y = panel[1] + 12.0;

    // Header row: title + System Dialog + Cancel
    controls.text_styled(
        fs,
        swash,
        buf,
        width,
        height,
        rx,
        y,
        (panel[2] - 250.0) as i32,
        i18n.t(fp.title_key()),
        true,
        102,
        color_from_argb(TEXT_PRIMARY),
    );
    controls.button(
        fs,
        swash,
        buf,
        width,
        height,
        [panel[2] - 238.0, y - 2.0, panel[2] - 102.0, y + 24.0],
        i18n.t("picker.system_dialog"),
        ACCENT_BLUE,
        color_from_argb(TEXT_PRIMARY),
        Action::LaunchExternalFilePicker,
    );
    controls.button(
        fs,
        swash,
        buf,
        width,
        height,
        [panel[2] - 94.0, y - 2.0, panel[2] - 14.0, y + 24.0],
        i18n.t("picker.cancel"),
        SURFACE_ALT,
        color_from_argb(TEXT_PRIMARY),
        Action::CloseFilePicker,
    );
    y += 32.0;

    // Folder navigation bar: Up (..), Home, Workspace, and Select This Folder (in folder mode)
    let mut nx = rx;
    let nav_btns: [(&str, f32, Action); 3] = [
        (i18n.t("picker.up"), 76.0, Action::BrowsePickerParent),
        (i18n.t("picker.home"), 72.0, Action::BrowsePickerHome),
        (
            i18n.t("picker.workspace"),
            96.0,
            Action::BrowsePickerWorkspace,
        ),
    ];
    for (lbl, bw, act) in nav_btns {
        controls.button(
            fs,
            swash,
            buf,
            width,
            height,
            [nx, y, nx + bw, y + 26.0],
            lbl,
            SURFACE_ALT,
            color_from_argb(TEXT_PRIMARY),
            act,
        );
        nx += bw + 6.0;
    }

    if fp.is_folder_mode() {
        let is_vcue_dir = fp.current_dir.join(PROJECT_V4_FILENAME).is_file();
        let confirm_w = 152.0;
        let fill_col = if is_vcue_dir || fp.kind == FilePickerKind::EpisodeFolder {
            STATUS_PASS
        } else {
            ACCENT_BLUE
        };
        let ink = if fill_col == STATUS_PASS {
            color_from_argb(0xFF0A_0D12)
        } else {
            color_from_argb(TEXT_PRIMARY)
        };
        controls.button(
            fs,
            swash,
            buf,
            width,
            height,
            [panel[2] - 14.0 - confirm_w, y, panel[2] - 14.0, y + 26.0],
            i18n.t("picker.select_folder"),
            fill_col,
            ink,
            Action::ConfirmPickerFolder,
        );
    }
    y += 32.0;

    // Current directory path bar
    let cur_s = fp.current_dir.display().to_string();
    let cur_lbl = i18n.tf("picker.current_path", &[("path", &cur_s)]);
    controls.text_styled(
        fs,
        swash,
        buf,
        width,
        height,
        rx,
        y,
        (panel[2] - 14.0) as i32,
        &cur_lbl,
        false,
        82,
        color_from_argb(ACCENT_AMBER),
    );
    y += 22.0;

    // Combined scrollable list: subdirectories first, then matching files
    let total_items = fp.dirs.len() + fp.entries.len();
    let list_bottom = panel[3] - 40.0;
    if total_items == 0 {
        controls.text_wrapped(
            fs,
            swash,
            buf,
            width,
            height,
            rx,
            y + 8.0,
            rw,
            list_bottom,
            i18n.t("picker.empty_dir"),
            false,
            88,
            color_from_argb(TEXT_MUTED),
        );
    } else {
        let start = fp.scroll.min(total_items.saturating_sub(1));
        for flat_idx in start..total_items {
            if y + 30.0 > list_bottom {
                break;
            }
            if flat_idx < fp.dirs.len() {
                let dpath = &fp.dirs[flat_idx];
                let dname = dpath
                    .file_name()
                    .and_then(|n| n.to_str())
                    .unwrap_or("dir");
                let has_vcue = dpath.join(PROJECT_V4_FILENAME).is_file();
                let prefix = if has_vcue {
                    i18n.t("picker.project_badge")
                } else {
                    i18n.t("picker.dir_badge")
                };
                let lbl = format!("{prefix} {dname}/");
                controls.button(
                    fs,
                    swash,
                    buf,
                    width,
                    height,
                    [rx, y, rx + rw, y + 26.0],
                    &lbl,
                    if has_vcue { 0xFF1A_2E24 } else { 0xFF1A_2230 },
                    color_from_argb(if has_vcue { STATUS_PASS } else { ACCENT_BLUE }),
                    Action::BrowsePickerDir(flat_idx),
                );
            } else {
                let file_idx = flat_idx - fp.dirs.len();
                let path = &fp.entries[file_idx];
                let display = path
                    .strip_prefix(&fp.current_dir)
                    .or_else(|_| path.strip_prefix(&state.workspace_dir))
                    .map(|p| p.to_string_lossy().into_owned())
                    .unwrap_or_else(|_| path.to_string_lossy().into_owned());
                controls.button(
                    fs,
                    swash,
                    buf,
                    width,
                    height,
                    [rx, y, rx + rw, y + 26.0],
                    &display,
                    SURFACE_ALT,
                    color_from_argb(TEXT_PRIMARY),
                    Action::PickBrowserFile(file_idx),
                );
            }
            y += 30.0;
        }
    }

    // Bottom scroll controls
    let foot_y = panel[3] - 32.0;
    if total_items > 6 {
        controls.button(
            fs,
            swash,
            buf,
            width,
            height,
            [rx, foot_y, rx + 96.0, foot_y + 24.0],
            i18n.t("picker.scroll_up"),
            SURFACE_ALT,
            color_from_argb(TEXT_PRIMARY),
            Action::ScrollPicker(-4),
        );
        controls.button(
            fs,
            swash,
            buf,
            width,
            height,
            [rx + 102.0, foot_y, rx + 198.0, foot_y + 24.0],
            i18n.t("picker.scroll_down"),
            SURFACE_ALT,
            color_from_argb(TEXT_PRIMARY),
            Action::ScrollPicker(4),
        );
        let page_info = format!("{} / {}", (fp.scroll + 1).min(total_items), total_items);
        controls.text_styled(
            fs,
            swash,
            buf,
            width,
            height,
            rx + 210.0,
            foot_y + 4.0,
            (panel[2] - 14.0) as i32,
            &page_info,
            false,
            82,
            color_from_argb(TEXT_MUTED),
        );
    }
}
