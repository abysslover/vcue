//! Tab 2 (`2. Characters`): character reference sheets with `+ Add Character`, editable
//! Character Name (`TextInputTarget::CharacterName`), 4-view PNG turnaround (`Front`/`Left`/
//! `Right`/`Back`), wardrobe notes, lock/fork controls, and primary `Next: Audio ->` stepper.

use crate::paint::paint_panel;
pub(crate) use crate::paint_v0_chars::paint_sheet_lightbox_overlay;
use crate::state::WorkbenchState;
use cosmic_text::{FontSystem, SwashCache};
use vcue_gui_primitives::{
    controls::{Action, Controls, Rect, TextFieldPaint, TextInputTarget},
    pixels::{blit_rgb_scaled, color_from_argb, rect, rect_border},
    ACCENT_AMBER, ACCENT_BLUE, BORDER, STATUS_FAIL, STATUS_LOCKED, STATUS_PASS, SURFACE_ALT,
    TEXT_MUTED, TEXT_PRIMARY,
};
use vcue_model::{sheet_age_display, sheet_display_name, sheet_title_display};

const VIEW_KEYS: [&str; 5] = [
    "characters.view.face",
    "characters.view.front",
    "characters.view.left",
    "characters.view.right",
    "characters.view.back",
];

#[allow(clippy::too_many_arguments)]
pub(crate) fn paint_sheets_tab(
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
    let gap = 12.0;
    let total_w = bounds[2] - bounds[0];
    let left_w = (total_w * 0.28).clamp(240.0, 350.0);
    let right_w = (total_w * 0.28).clamp(250.0, 350.0);
    let left: Rect = [bounds[0], bounds[1], bounds[0] + left_w, bounds[3]];
    let center: Rect = [left[2] + gap, bounds[1], bounds[2] - right_w - gap, bounds[3]];
    let right: Rect = [center[2] + gap, bounds[1], bounds[2], bounds[3]];

    paint_panel(buf, width, height, left);
    paint_panel(buf, width, height, center);
    paint_panel(buf, width, height, right);

    // Left: Character list + `+ Add Character`
    let cnt_s = state.project.sheets.len().to_string();
    let hdr = i18n.tf("characters.count", &[("count", &cnt_s)]);
    let add_char_lbl = i18n.t("characters.add");
    let add_char_w = (controls.width(fs, add_char_lbl) + 16.0).ceil().max(118.0);
    controls.text_styled(
        fs,
        swash,
        buf,
        width,
        height,
        left[0] + 12.0,
        left[1] + 10.0,
        (left[2] - add_char_w - 16.0) as i32,
        &hdr,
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
        [left[2] - add_char_w - 10.0, left[1] + 8.0, left[2] - 10.0, left[1] + 32.0],
        add_char_lbl,
        ACCENT_BLUE,
        color_from_argb(TEXT_PRIMARY),
        Action::AddCharacter,
    );

    let lang = i18n.active_code();
    let list_bottom = left[3] - 34.0;
    let mut ly = left[1] + 42.0;
    let total_sheets = state.project.sheets.len();
    if state.project.sheets.is_empty() {
        state.v0.sheet_list_visible_slots.set(0);
        state.v0.sheet_list_max_scroll.set(0);
        state.v0.sheet_list_effective_scroll.set(0);
        controls.text_wrapped(
            fs,
            swash,
            buf,
            width,
            height,
            left[0] + 12.0,
            ly,
            left[2] - left[0] - 24.0,
            left[3] - 12.0,
            i18n.t("characters.empty"),
            false,
            88,
            color_from_argb(TEXT_MUTED),
        );
    } else {
        let card_h = 62.0;
        let card_gap = 6.0;
        let avail_h = (list_bottom - ly).max(0.0);
        let max_visible = if avail_h >= card_h {
            1 + ((avail_h - card_h) / (card_h + card_gap)).floor() as usize
        } else {
            1
        };
        let max_scroll = total_sheets.saturating_sub(max_visible);
        state.v0.sheet_list_visible_slots.set(max_visible);
        state.v0.sheet_list_max_scroll.set(max_scroll);
        let start_idx = if state.v0.sheet_list_reveal_selected.get() {
            crate::tab_sync::keep_sheet_in_view(
                state.v0.sheet_list_scroll,
                state.selected_sheet,
                total_sheets,
                max_visible,
            )
        } else {
            state.v0.sheet_list_scroll.min(max_scroll)
        };
        state.v0.sheet_list_effective_scroll.set(start_idx);
        let mut drawn = 0usize;

        for (idx, sheet) in state.project.sheets.iter().enumerate().skip(start_idx) {
            if drawn >= max_visible || ly + card_h > list_bottom + 0.5 {
                break;
            }
            let selected = idx == state.selected_sheet;
            let card: Rect = [left[0] + 10.0, ly, left[2] - 10.0, ly + card_h];
            rect(
                buf,
                width,
                height,
                card[0] as i32,
                card[1] as i32,
                (card[2] - card[0]) as i32,
                card_h as i32,
                if selected { 0xFF21_2D3D } else { SURFACE_ALT },
            );
            rect_border(
                buf,
                width,
                height,
                card[0] as i32,
                card[1] as i32,
                (card[2] - card[0]) as i32,
                card_h as i32,
                if selected { 2 } else { 1 },
                if selected { ACCENT_BLUE } else { BORDER },
            );
            if selected {
                rect(
                    buf,
                    width,
                    height,
                    card[0] as i32,
                    card[1] as i32,
                    4,
                    card_h as i32,
                    ACCENT_BLUE,
                );
            }

            let disp_title = sheet_title_display(&state.project, sheet, lang);
            controls.text_styled(
                fs,
                swash,
                buf,
                width,
                height,
                card[0] + 10.0,
                card[1] + 5.0,
                (card[2] - 8.0) as i32,
                &disp_title,
                true,
                92,
                color_from_argb(TEXT_PRIMARY),
            );
            let outfit_line = i18n.tf("characters.wardrobe_fmt", &[("outfit", &sheet.outfit)]);
            controls.text_styled(
                fs,
                swash,
                buf,
                width,
                height,
                card[0] + 10.0,
                card[1] + 24.0,
                (card[2] - 8.0) as i32,
                &outfit_line,
                false,
                78,
                color_from_argb(TEXT_MUTED),
            );
            let (badge, color) = if sheet.locked {
                (i18n.t("characters.locked"), STATUS_LOCKED)
            } else {
                (i18n.t("characters.unlocked"), STATUS_PASS)
            };
            controls.pill(
                fs,
                swash,
                buf,
                width,
                height,
                card[0] + 10.0,
                card[1] + 41.0,
                badge,
                color,
                color_from_argb(if sheet.locked { TEXT_PRIMARY } else { 0xFF0A_0D12 }),
            );
            controls.target(card, Action::SelectSheet(idx));
            ly += card_h + card_gap;
            drawn += 1;
        }

        // Scroll footer (Prev / Next + visible range) so all sheets are always reachable
        let sy = left[3] - 28.0;
        let end_idx = (start_idx + drawn).min(total_sheets);
        controls.button(
            fs,
            swash,
            buf,
            width,
            height,
            [left[0] + 10.0, sy, left[0] + 68.0, sy + 20.0],
            i18n.t("characters.scroll_up"),
            SURFACE_ALT,
            color_from_argb(if start_idx > 0 { TEXT_PRIMARY } else { TEXT_MUTED }),
            Action::ScrollSheetList(-3),
        );
        controls.button(
            fs,
            swash,
            buf,
            width,
            height,
            [left[0] + 74.0, sy, left[0] + 132.0, sy + 20.0],
            i18n.t("characters.scroll_down"),
            SURFACE_ALT,
            color_from_argb(if end_idx < total_sheets { TEXT_PRIMARY } else { TEXT_MUTED }),
            Action::ScrollSheetList(3),
        );
        let range_txt = format!("{}-{end_idx} / {total_sheets}", start_idx + 1);
        controls.text_styled(
            fs,
            swash,
            buf,
            width,
            height,
            left[0] + 140.0,
            sy + 2.0,
            (left[2] - 8.0) as i32,
            &range_txt,
            false,
            78,
            color_from_argb(TEXT_MUTED),
        );
    }

    // Right panel always shows Next: Blocking -> even if no sheets exist
    let rx = right[0] + 14.0;
    let rw = (right[2] - right[0] - 28.0).max(160.0);
    controls.button(
        fs,
        swash,
        buf,
        width,
        height,
        [rx, right[3] - 42.0, rx + rw, right[3] - 12.0],
        i18n.t("characters.next_objects"),
        STATUS_PASS,
        color_from_argb(0xFF0A_0D12),
        Action::NextWorkflowStep,
    );

    let Some(sheet) = state.current_sheet() else {
        return;
    };

    // Center: Editable Character Name + 4-View turnaround
    let cx0 = center[0] + 14.0;
    let cw = (center[2] - center[0] - 28.0).max(140.0);
    let mut cy = center[1] + 10.0;

    let editing_name = state.focused_text_input == Some(TextInputTarget::CharacterName);
    let name_box: Rect = [cx0, cy, cx0 + cw, cy + 28.0];
    rect(
        buf,
        width,
        height,
        name_box[0] as i32,
        name_box[1] as i32,
        cw as i32,
        28,
        if editing_name { 0xFF13_2034 } else { 0xFF11_161F },
    );
    rect_border(
        buf,
        width,
        height,
        name_box[0] as i32,
        name_box[1] as i32,
        cw as i32,
        28,
        1,
        if editing_name { ACCENT_AMBER } else { BORDER },
    );
    let unfocused_turnaround = (!editing_name && !sheet.character_id.is_empty()).then(|| {
        let disp_name = sheet_display_name(&state.project, sheet, lang);
        let disp_age = sheet_age_display(sheet, lang);
        i18n.tf(
            "characters.turnaround_title",
            &[("name", &disp_name), ("age", &disp_age)],
        )
    });
    let bound_name = editing_name
        .then(|| state.active_text_for_target(TextInputTarget::CharacterName))
        .flatten();
    let name_text = bound_name.as_deref().unwrap_or(&sheet.character_id);
    let (name_cur, name_sel) =
        state.text_cursor_for_paint(TextInputTarget::CharacterName, name_text);
    controls.paint_editable_text(
        fs,
        swash,
        buf,
        width,
        height,
        TextFieldPaint {
            target: TextInputTarget::CharacterName,
            box_rect: name_box,
            pad_x: 8.0,
            pad_y: 5.0,
            raw_text: name_text,
            unfocused_override: unfocused_turnaround.as_deref(),
            placeholder: i18n.t("characters.name_placeholder"),
            focused_prefix: None,
            focused: editing_name,
            cursor_byte: name_cur,
            affinity_before: state.text_cursor.affinity_before,
            selection: name_sel,
            ime_preedit: state.ime_preedit.as_deref(),
            bold: true,
            size_pct: 94,
            multiline: false,
            text_ink: color_from_argb(if editing_name { ACCENT_AMBER } else { TEXT_PRIMARY }),
            placeholder_ink: color_from_argb(TEXT_MUTED),
            caret_color: ACCENT_AMBER,
            selection_bg: 0xFF26_4F78,
            register_hit: true,
        },
    );
    cy += 34.0;

    let mut bx = cx0;
    let btn_w = ((cw - 24.0) / 5.0).clamp(48.0, 68.0);
    for (idx, key) in VIEW_KEYS.iter().enumerate() {
        let active = idx == state.selected_view_angle;
        controls.button(
            fs,
            swash,
            buf,
            width,
            height,
            [bx, cy, bx + btn_w, cy + 26.0],
            i18n.t(key),
            if active { ACCENT_BLUE } else { SURFACE_ALT },
            color_from_argb(TEXT_PRIMARY),
            Action::SelectViewAngle(idx),
        );
        bx += btn_w + 6.0;
    }

    let canvas_top = cy + 34.0;
    let forbid_h = 116.0;
    let canvas_bottom = (center[3] - forbid_h - 14.0).max(canvas_top + 120.0);
    let ch = (canvas_bottom - canvas_top).max(100.0);
    let face_w = (cw * 0.30).clamp(96.0, 180.0);
    let grid_x0 = cx0 + face_w + 10.0;
    let grid_w = (cw - face_w - 10.0).max(120.0);
    let cell_w = (grid_w - 10.0) * 0.5;
    let cell_h = (ch - 10.0) * 0.5;

    let view_refs = [
        sheet.views.face.as_ref(),
        sheet.views.front.as_ref(),
        sheet.views.left.as_ref(),
        sheet.views.right.as_ref(),
        sheet.views.back.as_ref(),
    ];

    for idx in 0..5 {
        let cell: Rect = if idx == 0 {
            [cx0, canvas_top, cx0 + face_w, canvas_bottom]
        } else {
            let g = idx - 1;
            let col = (g % 2) as f32;
            let row = (g / 2) as f32;
            [
                grid_x0 + col * (cell_w + 10.0),
                canvas_top + row * (cell_h + 10.0),
                grid_x0 + col * (cell_w + 10.0) + cell_w,
                canvas_top + row * (cell_h + 10.0) + cell_h,
            ]
        };
        let active = idx == state.selected_view_angle;
        rect(
            buf,
            width,
            height,
            cell[0] as i32,
            cell[1] as i32,
            (cell[2] - cell[0]) as i32,
            (cell[3] - cell[1]) as i32,
            0xFF0E_121A,
        );

        let img_rect: Rect = [cell[0] + 4.0, cell[1] + 24.0, cell[2] - 4.0, cell[3] - 4.0];
        if let Some(frame) = state.sheet_view_cache.get(&(sheet.id.clone(), idx)) {
            blit_rgb_scaled(
                buf,
                width,
                height,
                img_rect,
                &frame.pixels,
                frame.width,
                frame.height,
            );
        } else {
            let msg = match view_refs[idx] {
                Some(fref) => i18n.tf("characters.missing_png", &[("path", &fref.path)]),
                None => i18n.t("characters.empty_view").to_string(),
            };
            controls.text_wrapped(
                fs,
                swash,
                buf,
                width,
                height,
                img_rect[0] + 8.0,
                img_rect[1] + 12.0,
                (img_rect[2] - img_rect[0] - 16.0).max(40.0),
                img_rect[3] - 4.0,
                &msg,
                false,
                80,
                color_from_argb(TEXT_MUTED),
            );
        }

        rect_border(
            buf,
            width,
            height,
            cell[0] as i32,
            cell[1] as i32,
            (cell[2] - cell[0]) as i32,
            (cell[3] - cell[1]) as i32,
            if active { 2 } else { 1 },
            if active { ACCENT_BLUE } else { BORDER },
        );
        controls.text_styled(
            fs,
            swash,
            buf,
            width,
            height,
            cell[0] + 8.0,
            cell[1] + 4.0,
            (cell[2] - 8.0) as i32,
            i18n.t(VIEW_KEYS[idx]),
            true,
            84,
            color_from_argb(if active { ACCENT_BLUE } else { TEXT_PRIMARY }),
        );
        if state.sheet_view_cache.contains_key(&(sheet.id.clone(), idx)) {
            controls.target(cell, Action::OpenSheetLightbox(state.selected_sheet, idx));
        } else {
            controls.target(cell, Action::SelectViewAngle(idx));
        }
    }

    // Appearance / Wardrobe notes + Forbidden elements (measured wrapping, zero overlap)
    let mut fy = canvas_bottom + 10.0;
    controls.text_styled(
        fs,
        swash,
        buf,
        width,
        height,
        cx0,
        fy,
        (center[2] - 12.0) as i32,
        i18n.t("characters.notes"),
        true,
        86,
        color_from_argb(TEXT_PRIMARY),
    );
    fy += 18.0;
    let notes_line = if sheet.outfit.is_empty() {
        "-".to_string()
    } else {
        sheet.outfit.clone()
    };
    let notes_max_y = (center[3] - 48.0).max(fy + 18.0);
    let notes_h = controls.text_wrapped(
        fs,
        swash,
        buf,
        width,
        height,
        cx0,
        fy,
        cw,
        notes_max_y,
        &notes_line,
        false,
        84,
        color_from_argb(TEXT_MUTED),
    );
    fy += notes_h.min(notes_max_y - fy) + 6.0;
    controls.text_styled(
        fs,
        swash,
        buf,
        width,
        height,
        cx0,
        fy,
        (center[2] - 12.0) as i32,
        i18n.t("characters.forbid_title"),
        true,
        86,
        color_from_argb(STATUS_FAIL),
    );
    fy += 18.0;
    let forbid_text = if sheet.forbid.is_empty() {
        i18n.t("characters.forbid_empty").to_string()
    } else {
        sheet.forbid.join(", ")
    };
    controls.text_wrapped(
        fs,
        swash,
        buf,
        width,
        height,
        cx0,
        fy,
        cw,
        center[3] - 8.0,
        &forbid_text,
        false,
        84,
        color_from_argb(TEXT_PRIMARY),
    );

    // Right Panel: Versioned Edit & Lock Actions
    let mut ry = right[1] + 12.0;
    controls.text_styled(
        fs,
        swash,
        buf,
        width,
        height,
        rx,
        ry,
        (right[2] - 12.0) as i32,
        i18n.t("characters.version_title"),
        true,
        98,
        color_from_argb(TEXT_PRIMARY),
    );
    ry += 28.0;

    let status_desc = if sheet.locked {
        i18n.t("characters.locked_desc")
    } else {
        i18n.t("characters.unlocked_desc")
    };
    let dh = controls.text_wrapped(
        fs,
        swash,
        buf,
        width,
        height,
        rx,
        ry,
        rw,
        right[3] - 210.0,
        status_desc,
        false,
        84,
        color_from_argb(TEXT_MUTED),
    );
    ry += dh + 14.0;

    controls.button(
        fs,
        swash,
        buf,
        width,
        height,
        [rx, ry, rx + rw, ry + 32.0],
        i18n.t("characters.generate_mock"),
        ACCENT_BLUE,
        color_from_argb(TEXT_PRIMARY),
        Action::GenerateSheetMock(state.selected_sheet),
    );
    ry += 40.0;

    if state.is_demo {
        let fork_label = if sheet.locked {
            i18n.t("characters.fork")
        } else {
            i18n.t("characters.edit_fork_demo")
        };
        controls.button(
            fs,
            swash,
            buf,
            width,
            height,
            [rx, ry, rx + rw, ry + 30.0],
            fork_label,
            ACCENT_AMBER,
            color_from_argb(0xFF0A_0D12),
            Action::EditSheetFork,
        );
        ry += 38.0;
    }

    let lock_btn = if sheet.locked {
        i18n.t("characters.unlock")
    } else {
        i18n.t("characters.lock")
    };
    controls.button(
        fs,
        swash,
        buf,
        width,
        height,
        [rx, ry, rx + rw, ry + 30.0],
        lock_btn,
        SURFACE_ALT,
        color_from_argb(TEXT_PRIMARY),
        Action::ToggleSheetLock,
    );
    ry += 42.0;

    let used_by: Vec<&str> = state
        .project
        .shots
        .iter()
        .filter(|s| s.sheet_ids.iter().any(|id| id == &sheet.id))
        .map(|s| s.title.as_str())
        .collect();
    let ub_s = used_by.len().to_string();
    controls.text_styled(
        fs,
        swash,
        buf,
        width,
        height,
        rx,
        ry,
        (right[2] - 12.0) as i32,
        &i18n.tf("characters.used_by", &[("count", &ub_s)]),
        true,
        88,
        color_from_argb(TEXT_PRIMARY),
    );
    ry += 22.0;
    let used_text = if used_by.is_empty() {
        i18n.t("characters.used_by_none").to_string()
    } else {
        used_by.join("\n")
    };
    controls.text_wrapped(
        fs,
        swash,
        buf,
        width,
        height,
        rx,
        ry,
        rw,
        right[3] - 52.0,
        &used_text,
        false,
        82,
        color_from_argb(TEXT_MUTED),
    );
}
