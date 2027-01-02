//! Tab 3 (`3. Objects`): Canonical recurring/hero objects roster, quick-add buttons,
//! reference master image gallery with lightbox zoom, editable notes/prompt, and
//! structured generation request panel.

use crate::paint::paint_panel;
use crate::paint_objects_panels::{
    btn_w, paint_gen_request_panel, paint_notes_and_prompt, paint_reference_gallery,
};
use crate::state::WorkbenchState;
use cosmic_text::{FontSystem, SwashCache};
use vcue_gui_primitives::{
    controls::{Action, Controls, Rect, TextFieldPaint, TextInputTarget},
    pixels::{color_from_argb, rect, rect_border},
    ACCENT_AMBER, ACCENT_BLUE, BORDER, STATUS_LOCKED, STATUS_PASS, SURFACE_ALT, TEXT_MUTED,
    TEXT_PRIMARY,
};
use vcue_model::{ObjectAsset, ObjectCategory};

fn category_color(cat: ObjectCategory) -> u32 {
    match cat {
        ObjectCategory::Building => 0xFF3B_82F6,
        ObjectCategory::GarmentCloth => 0xFFA8_55F7,
        ObjectCategory::Prop => 0xFFF5_9E0B,
        ObjectCategory::Sacred => 0xFFEC_4899,
        ObjectCategory::Nature => 0xFF22_C55E,
    }
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn paint_objects_tab(
    state: &WorkbenchState,
    controls: &mut Controls,
    fs: &mut FontSystem,
    swash: &mut SwashCache,
    buf: &mut [u32],
    width: usize,
    height: usize,
    bounds: Rect,
) {
    let gap = 12.0;
    let total_w = (bounds[2] - bounds[0]).max(480.0);
    let left_w = (total_w * 0.27).clamp(246.0, 340.0);
    let left: Rect = [bounds[0], bounds[1], bounds[0] + left_w, bounds[3]];
    let right: Rect = [left[2] + gap, bounds[1], bounds[2], bounds[3]];

    paint_panel(buf, width, height, left);
    paint_panel(buf, width, height, right);

    paint_objects_roster(state, controls, fs, swash, buf, width, height, left);
    paint_object_inspector(state, controls, fs, swash, buf, width, height, right);
}

#[allow(clippy::too_many_arguments)]
fn paint_objects_roster(
    state: &WorkbenchState,
    controls: &mut Controls,
    fs: &mut FontSystem,
    swash: &mut SwashCache,
    buf: &mut [u32],
    width: usize,
    height: usize,
    left: Rect,
) {
    let i18n = &state.i18n;
    let cnt_s = state.project.objects.len().to_string();
    let hdr = i18n.tf("objects.count", &[("count", &cnt_s)]);
    controls.text_styled(
        fs,
        swash,
        buf,
        width,
        height,
        left[0] + 12.0,
        left[1] + 10.0,
        (left[2] - 12.0) as i32,
        &hdr,
        true,
        96,
        color_from_argb(TEXT_PRIMARY),
    );

    // Quick-add row: + Building, + Cloth, + Prop
    let qy = left[1] + 34.0;
    let qh = 26.0;
    let mut qx = left[0] + 10.0;
    let q_right = left[2] - 10.0;
    let quick_adds: [(&str, u8, u32); 3] = [
        (i18n.t("objects.add_building"), 0, 0xFF1D_4ED8),
        (i18n.t("objects.add_cloth"), 1, 0xFF7E_22CE),
        (i18n.t("objects.add_prop"), 2, 0xFFB4_5309),
    ];
    let q_gap = 4.0;
    let mut raw_qw: Vec<f32> = quick_adds
        .iter()
        .map(|(lbl, _, _)| (controls.width(fs, lbl) + 12.0).ceil().max(52.0))
        .collect();
    let avail_qw = (q_right - qx - q_gap * 2.0).max(120.0);
    let sum_qw: f32 = raw_qw.iter().sum();
    if sum_qw > avail_qw && sum_qw > 1.0 {
        let scale = avail_qw / sum_qw;
        for w in &mut raw_qw {
            *w = (*w * scale).floor().max(40.0);
        }
    }
    for ((lbl, code, fill), bw) in quick_adds.into_iter().zip(raw_qw) {
        controls.button(
            fs,
            swash,
            buf,
            width,
            height,
            [qx, qy, qx + bw, qy + qh],
            lbl,
            fill,
            color_from_argb(TEXT_PRIMARY),
            Action::AddObject(code),
        );
        qx += bw + q_gap;
    }

    let list_top = qy + qh + 10.0;
    let list_bottom = left[3] - 28.0;
    if state.project.objects.is_empty() {
        state.objects_ui.list_visible_slots.set(0);
        state.objects_ui.list_max_scroll.set(0);
        controls.text_wrapped(
            fs,
            swash,
            buf,
            width,
            height,
            left[0] + 12.0,
            list_top + 4.0,
            left[2] - left[0] - 24.0,
            left[3] - 16.0,
            i18n.t("objects.empty"),
            false,
            86,
            color_from_argb(TEXT_MUTED),
        );
        return;
    }

    let card_h = 62.0;
    let card_gap = 6.0;
    let avail_h = (list_bottom - list_top).max(0.0);
    let max_vis = if avail_h >= card_h {
        1 + ((avail_h - card_h) / (card_h + card_gap)).floor() as usize
    } else {
        1
    };
    let total = state.project.objects.len();
    let max_scroll = total.saturating_sub(max_vis);
    state.objects_ui.list_visible_slots.set(max_vis);
    state.objects_ui.list_max_scroll.set(max_scroll);
    let start = state.objects_ui.list_scroll.min(max_scroll);
    let end = (start + max_vis).min(total);

    let mut cy = list_top;
    for (idx, obj) in state.project.objects[start..end].iter().enumerate() {
        let abs_idx = start + idx;
        let selected = abs_idx == state.objects_ui.selected_idx;
        let cr: Rect = [left[0] + 10.0, cy, left[2] - 10.0, cy + card_h];
        rect(
            buf,
            width,
            height,
            cr[0] as i32,
            cr[1] as i32,
            (cr[2] - cr[0]) as i32,
            card_h as i32,
            if selected { 0xFF1C_2D47 } else { SURFACE_ALT },
        );
        rect_border(
            buf,
            width,
            height,
            cr[0] as i32,
            cr[1] as i32,
            (cr[2] - cr[0]) as i32,
            card_h as i32,
            if selected { 2 } else { 1 },
            if selected { ACCENT_BLUE } else { BORDER },
        );
        // Category color stripe
        let cat_col = category_color(obj.category);
        rect(buf, width, height, cr[0] as i32, cr[1] as i32, 4, card_h as i32, cat_col);

        let cat_lbl = i18n.t(obj.category.label_key());
        let lock_lbl = if obj.locked {
            i18n.t("objects.badge.locked")
        } else {
            i18n.t("objects.badge.draft")
        };
        let lock_col = if obj.locked { STATUS_LOCKED } else { TEXT_MUTED };
        let cat_w = controls.text_styled(
            fs,
            swash,
            buf,
            width,
            height,
            cr[0] + 10.0,
            cr[1] + 5.0,
            (cr[2] - 58.0) as i32,
            cat_lbl,
            true,
            76,
            color_from_argb(cat_col),
        );
        controls.text_styled(
            fs,
            swash,
            buf,
            width,
            height,
            (cr[0] + 16.0 + cat_w).min(cr[2] - 50.0),
            cr[1] + 5.0,
            (cr[2] - 8.0) as i32,
            lock_lbl,
            obj.locked,
            76,
            color_from_argb(lock_col),
        );

        controls.text_styled(
            fs,
            swash,
            buf,
            width,
            height,
            cr[0] + 10.0,
            cr[1] + 22.0,
            (cr[2] - 8.0) as i32,
            &obj.name,
            selected,
            88,
            color_from_argb(TEXT_PRIMARY),
        );

        let refs_s = obj.reference_images.len().to_string();
        let shots_s = obj.shot_ids.len().to_string();
        let reqs_s = obj.requests.len().to_string();
        let chips = format!(
            "{} | {} | {}",
            i18n.tf("objects.badge.refs_count", &[("count", &refs_s)]),
            i18n.tf("objects.badge.shots_count", &[("count", &shots_s)]),
            i18n.tf("objects.badge.reqs_count", &[("count", &reqs_s)]),
        );
        controls.text_styled(
            fs,
            swash,
            buf,
            width,
            height,
            cr[0] + 10.0,
            cr[1] + 42.0,
            (cr[2] - 8.0) as i32,
            &chips,
            false,
            74,
            color_from_argb(TEXT_MUTED),
        );

        controls.target(cr, Action::SelectObject(abs_idx));
        cy += card_h + card_gap;
    }

    if total > max_vis {
        let foot = format!("{}-{} / {}", start + 1, end, total);
        controls.text_styled(
            fs,
            swash,
            buf,
            width,
            height,
            left[0] + 12.0,
            left[3] - 22.0,
            (left[2] - 10.0) as i32,
            &foot,
            false,
            76,
            color_from_argb(TEXT_MUTED),
        );
    }
}

#[allow(clippy::too_many_arguments)]
fn paint_object_inspector(
    state: &WorkbenchState,
    controls: &mut Controls,
    fs: &mut FontSystem,
    swash: &mut SwashCache,
    buf: &mut [u32],
    width: usize,
    height: usize,
    right: Rect,
) {
    let i18n = &state.i18n;
    let rx0 = right[0] + 14.0;
    let rx1 = right[2] - 14.0;
    let rw = (rx1 - rx0).max(200.0);

    // Always-visible stepper at bottom right -> 4. Blocking
    let next_lbl = i18n.t("objects.next_blocking");
    let next_w = btn_w(controls, fs, next_lbl, 150.0).min(rw);
    controls.button(
        fs,
        swash,
        buf,
        width,
        height,
        [rx1 - next_w, right[3] - 38.0, rx1, right[3] - 10.0],
        next_lbl,
        STATUS_PASS,
        color_from_argb(0xFF0A_0D12),
        Action::NextWorkflowStep,
    );

    let Some(obj) = state.current_object() else {
        controls.text_wrapped(
            fs,
            swash,
            buf,
            width,
            height,
            rx0,
            right[1] + 24.0,
            rw,
            right[3] - 54.0,
            i18n.t("objects.empty"),
            false,
            92,
            color_from_argb(TEXT_MUTED),
        );
        return;
    };

    let mut y = right[1] + 10.0;
    y = paint_inspector_topbar(state, obj, controls, fs, swash, buf, width, height, rx0, y, rx1);

    let gen_panel_h = 152.0;
    let mid_bottom = (right[3] - 46.0 - gen_panel_h - 10.0).max(y + 150.0);
    let mid_gap = 12.0;
    let refs_w = (rw * 0.44).clamp(220.0, 390.0);
    let refs_rect: Rect = [rx0, y, rx0 + refs_w, mid_bottom];
    let fields_rect: Rect = [refs_rect[2] + mid_gap, y, rx1, mid_bottom];

    paint_reference_gallery(state, obj, controls, fs, swash, buf, width, height, refs_rect);
    paint_notes_and_prompt(state, obj, controls, fs, swash, buf, width, height, fields_rect);

    let gen_rect: Rect = [rx0, mid_bottom + 10.0, rx1, right[3] - 46.0];
    paint_gen_request_panel(state, obj, controls, fs, swash, buf, width, height, gen_rect);
}

#[allow(clippy::too_many_arguments)]
fn paint_inspector_topbar(
    state: &WorkbenchState,
    obj: &ObjectAsset,
    controls: &mut Controls,
    fs: &mut FontSystem,
    swash: &mut SwashCache,
    buf: &mut [u32],
    width: usize,
    height: usize,
    rx0: f32,
    y: f32,
    rx1: f32,
) -> f32 {
    let i18n = &state.i18n;
    let row_h = 28.0;

    // Right-side action buttons measured dynamically
    let shot_id_opt = state.current_shot().map(|s| s.id.as_str());
    let is_linked = shot_id_opt.is_some_and(|sid| obj.shot_ids.iter().any(|s| s == sid));
    let link_lbl = if is_linked {
        i18n.t("objects.btn.unlink_shot")
    } else {
        i18n.t("objects.btn.link_shot")
    };
    let lock_lbl = if obj.locked {
        i18n.t("objects.btn.unlock")
    } else {
        i18n.t("objects.btn.lock")
    };
    let cat_lbl = format!("{} [v]", i18n.t(obj.category.label_key()));

    let link_w = btn_w(controls, fs, link_lbl, 86.0);
    let lock_w = btn_w(controls, fs, lock_lbl, 76.0);
    let cat_w = btn_w(controls, fs, &cat_lbl, 66.0);
    let gap = 5.0;

    let link_x = rx1 - link_w;
    let lock_x = link_x - gap - lock_w;
    let cat_x = lock_x - gap - cat_w;
    let name_max_x = (cat_x - 8.0).max(rx0 + 120.0);

    let editing_name = state.focused_text_input == Some(TextInputTarget::ObjectName);
    let name_rect: Rect = [rx0, y, name_max_x, y + row_h];
    rect(
        buf,
        width,
        height,
        name_rect[0] as i32,
        name_rect[1] as i32,
        (name_rect[2] - name_rect[0]) as i32,
        row_h as i32,
        if editing_name { 0xFF13_2034 } else { 0xFF11_161F },
    );
    rect_border(
        buf,
        width,
        height,
        name_rect[0] as i32,
        name_rect[1] as i32,
        (name_rect[2] - name_rect[0]) as i32,
        row_h as i32,
        if editing_name { 2 } else { 1 },
        if editing_name { ACCENT_AMBER } else { BORDER },
    );
    let name_val = if editing_name {
        state.active_text_for_target(TextInputTarget::ObjectName).unwrap_or_else(|| obj.name.clone())
    } else {
        obj.name.clone()
    };
    let (name_cur, name_sel) = state.text_cursor_for_paint(TextInputTarget::ObjectName, &name_val);
    controls.paint_editable_text(
        fs,
        swash,
        buf,
        width,
        height,
        TextFieldPaint {
            target: TextInputTarget::ObjectName,
            box_rect: name_rect,
            pad_x: 8.0,
            pad_y: 6.0,
            raw_text: &name_val,
            unfocused_override: None,
            placeholder: i18n.t("objects.field.name"),
            focused_prefix: None,
            focused: editing_name,
            cursor_byte: name_cur,
            affinity_before: state.text_cursor.affinity_before,
            selection: name_sel,
            ime_preedit: state.ime_preedit.as_deref(),
            bold: true,
            size_pct: 92,
            multiline: false,
            text_ink: color_from_argb(TEXT_PRIMARY),
            placeholder_ink: color_from_argb(TEXT_MUTED),
            caret_color: ACCENT_AMBER,
            selection_bg: 0xFF26_4F78,
            register_hit: true,
        },
    );

    controls.button(
        fs,
        swash,
        buf,
        width,
        height,
        [cat_x, y, cat_x + cat_w, y + row_h],
        &cat_lbl,
        category_color(obj.category),
        color_from_argb(TEXT_PRIMARY),
        Action::CycleObjectCategory,
    );
    controls.button(
        fs,
        swash,
        buf,
        width,
        height,
        [lock_x, y, lock_x + lock_w, y + row_h],
        lock_lbl,
        if obj.locked { STATUS_LOCKED } else { SURFACE_ALT },
        color_from_argb(if obj.locked { 0xFF0A_0D12 } else { TEXT_PRIMARY }),
        Action::ToggleObjectLock,
    );
    controls.button(
        fs,
        swash,
        buf,
        width,
        height,
        [link_x, y, rx1, y + row_h],
        link_lbl,
        if is_linked { ACCENT_AMBER } else { SURFACE_ALT },
        color_from_argb(if is_linked { 0xFF0A_0D12 } else { TEXT_PRIMARY }),
        Action::LinkObjectCurrentShot,
    );

    let mut next_y = y + row_h + 6.0;
    if let Some(set_id) = obj.linked_set_id.as_deref() {
        if let Some(sp_set) = state.project.set(set_id) {
            let badge = format!("{} | {}", i18n.t("objects.set_master_badge"), sp_set.name);
            let bw = (controls.width(fs, &badge) + 14.0).ceil().min(rx1 - rx0);
            rect(buf, width, height, rx0 as i32, next_y as i32, bw as i32, 20, 0xFF1A_3354);
            rect_border(buf, width, height, rx0 as i32, next_y as i32, bw as i32, 20, 1, ACCENT_BLUE);
            controls.text_styled(
                fs,
                swash,
                buf,
                width,
                height,
                rx0 + 7.0,
                next_y + 3.0,
                (rx0 + bw - 4.0) as i32,
                &badge,
                true,
                76,
                color_from_argb(TEXT_PRIMARY),
            );
            next_y += 26.0;
        }
    }
    next_y + 4.0
}

