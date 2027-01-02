//! Reference master gallery, editable notes/prompt fields, generation request panel,
//! and full-viewport lightbox overlay for Tab 3 (`3. Objects`).

use crate::objects_state::object_ref_cache_key;
use crate::state::WorkbenchState;
use cosmic_text::{FontSystem, SwashCache};
use vcue_core::{default_object_profile, default_object_resolution};
use vcue_gui_primitives::{
    controls::{Action, Controls, Rect, TextFieldPaint, TextInputTarget},
    pixels::{blit_rgb_scaled, color_from_argb, rect, rect_border},
    ACCENT_AMBER, ACCENT_BLUE, ACCENT_PURPLE, BORDER, STATUS_PASS, SURFACE, SURFACE_ALT,
    TEXT_MUTED, TEXT_PRIMARY,
};
use vcue_model::{ObjectAsset, ObjectGenStatus};

pub(crate) fn btn_w(controls: &mut Controls, fs: &mut FontSystem, label: &str, min_w: f32) -> f32 {
    (controls.width(fs, label) + 14.0).ceil().max(min_w)
}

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

#[allow(clippy::too_many_arguments)]
pub(crate) fn paint_reference_gallery(
    state: &WorkbenchState,
    obj: &ObjectAsset,
    controls: &mut Controls,
    fs: &mut FontSystem,
    swash: &mut SwashCache,
    buf: &mut [u32],
    width: usize,
    height: usize,
    area: Rect,
) {
    let i18n = &state.i18n;
    controls.text_styled(
        fs,
        swash,
        buf,
        width,
        height,
        area[0],
        area[1],
        area[2] as i32,
        i18n.t("objects.field.refs"),
        true,
        86,
        color_from_argb(TEXT_PRIMARY),
    );
    let imp_lbl = i18n.t("objects.btn.import_ref");
    let imp_w = btn_w(controls, fs, imp_lbl, 86.0);
    controls.button(
        fs,
        swash,
        buf,
        width,
        height,
        [area[2] - imp_w, area[1] - 3.0, area[2], area[1] + 21.0],
        imp_lbl,
        ACCENT_BLUE,
        color_from_argb(TEXT_PRIMARY),
        Action::ImportObjectRefImage,
    );

    let strip_h = if obj.reference_images.len() > 1 { 26.0 } else { 0.0 };
    let preview: Rect = [area[0], area[1] + 26.0, area[2], area[3] - strip_h - 4.0];
    rect(
        buf,
        width,
        height,
        preview[0] as i32,
        preview[1] as i32,
        (preview[2] - preview[0]) as i32,
        (preview[3] - preview[1]) as i32,
        0xFF0A_0D13,
    );
    rect_border(
        buf,
        width,
        height,
        preview[0] as i32,
        preview[1] as i32,
        (preview[2] - preview[0]) as i32,
        (preview[3] - preview[1]) as i32,
        1,
        BORDER,
    );

    if obj.reference_images.is_empty() {
        controls.text_wrapped(
            fs,
            swash,
            buf,
            width,
            height,
            preview[0] + 10.0,
            preview[1] + 14.0,
            (preview[2] - preview[0] - 20.0).max(80.0),
            preview[3] - 8.0,
            i18n.t("objects.empty_ref_hint"),
            false,
            80,
            color_from_argb(TEXT_MUTED),
        );
        return;
    }

    let sel = state.objects_ui.selected_ref_idx.min(obj.reference_images.len() - 1);
    let ref_img = &obj.reference_images[sel];
    let key = object_ref_cache_key(&obj.id, ref_img);
    if let Some(Some(frame)) = state.objects_ui.thumb_cache.get(&key) {
        let dst = fit_aspect_rect(preview, frame.width, frame.height);
        blit_rgb_scaled(buf, width, height, dst, &frame.pixels, frame.width, frame.height);
    } else {
        controls.text_styled(
            fs,
            swash,
            buf,
            width,
            height,
            preview[0] + 10.0,
            preview[1] + 12.0,
            (preview[2] - 8.0) as i32,
            &ref_img.label,
            false,
            84,
            color_from_argb(TEXT_MUTED),
        );
    }
    controls.target(preview, Action::OpenObjectLightbox(state.objects_ui.selected_idx, sel));

    if obj.reference_images.len() > 1 {
        let sy = preview[3] + 4.0;
        let mut sx = area[0];
        for (idx, r) in obj.reference_images.iter().enumerate() {
            let bw = (controls.width(fs, &r.label) + 12.0).ceil().clamp(44.0, 110.0);
            if sx + bw > area[2] {
                break;
            }
            controls.button(
                fs,
                swash,
                buf,
                width,
                height,
                [sx, sy, sx + bw, sy + 22.0],
                &r.label,
                if idx == sel { ACCENT_BLUE } else { SURFACE_ALT },
                color_from_argb(TEXT_PRIMARY),
                Action::SelectObjectRef(idx),
            );
            sx += bw + 4.0;
        }
    }
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn paint_notes_and_prompt(
    state: &WorkbenchState,
    obj: &ObjectAsset,
    controls: &mut Controls,
    fs: &mut FontSystem,
    swash: &mut SwashCache,
    buf: &mut [u32],
    width: usize,
    height: usize,
    area: Rect,
) {
    let i18n = &state.i18n;
    let total_h = (area[3] - area[1]).max(140.0);
    let shots_h = 26.0;
    let notes_h = ((total_h - shots_h - 46.0) * 0.42).clamp(48.0, 110.0);

    controls.text_styled(
        fs,
        swash,
        buf,
        width,
        height,
        area[0],
        area[1],
        area[2] as i32,
        i18n.t("objects.field.notes"),
        true,
        84,
        color_from_argb(TEXT_PRIMARY),
    );
    let notes_box: Rect = [area[0], area[1] + 18.0, area[2], area[1] + 18.0 + notes_h];
    paint_multiline_field(
        state,
        controls,
        fs,
        swash,
        buf,
        width,
        height,
        notes_box,
        TextInputTarget::ObjectNotes,
        &obj.description,
        i18n.t("objects.field.notes"),
    );

    let p_lbl_y = notes_box[3] + 8.0;
    controls.text_styled(
        fs,
        swash,
        buf,
        width,
        height,
        area[0],
        p_lbl_y,
        area[2] as i32,
        i18n.t("objects.field.prompt"),
        true,
        84,
        color_from_argb(TEXT_PRIMARY),
    );
    let prompt_box: Rect = [area[0], p_lbl_y + 18.0, area[2], (area[3] - shots_h - 4.0).max(p_lbl_y + 52.0)];
    paint_multiline_field(
        state,
        controls,
        fs,
        swash,
        buf,
        width,
        height,
        prompt_box,
        TextInputTarget::ObjectPrompt,
        &obj.prompt,
        i18n.t("objects.field.prompt"),
    );

    let shots_txt = if obj.shot_ids.is_empty() {
        format!("{}: -", i18n.t("objects.field.shots"))
    } else {
        format!("{}: {}", i18n.t("objects.field.shots"), obj.shot_ids.join(", "))
    };
    controls.text_styled(
        fs,
        swash,
        buf,
        width,
        height,
        area[0],
        area[3] - 20.0,
        area[2] as i32,
        &shots_txt,
        false,
        80,
        color_from_argb(TEXT_MUTED),
    );
}

#[allow(clippy::too_many_arguments)]
fn paint_multiline_field(
    state: &WorkbenchState,
    controls: &mut Controls,
    fs: &mut FontSystem,
    swash: &mut SwashCache,
    buf: &mut [u32],
    width: usize,
    height: usize,
    box_rect: Rect,
    target: TextInputTarget,
    fallback: &str,
    placeholder: &str,
) {
    let focused = state.focused_text_input == Some(target);
    rect(
        buf,
        width,
        height,
        box_rect[0] as i32,
        box_rect[1] as i32,
        (box_rect[2] - box_rect[0]) as i32,
        (box_rect[3] - box_rect[1]) as i32,
        if focused { 0xFF13_2034 } else { 0xFF0F_141E },
    );
    rect_border(
        buf,
        width,
        height,
        box_rect[0] as i32,
        box_rect[1] as i32,
        (box_rect[2] - box_rect[0]) as i32,
        (box_rect[3] - box_rect[1]) as i32,
        if focused { 2 } else { 1 },
        if focused { ACCENT_BLUE } else { BORDER },
    );
    let val = if focused {
        state.active_text_for_target(target).unwrap_or_else(|| fallback.to_string())
    } else {
        fallback.to_string()
    };
    let (cur, sel) = state.text_cursor_for_paint(target, &val);
    controls.paint_editable_text(
        fs,
        swash,
        buf,
        width,
        height,
        TextFieldPaint {
            target,
            box_rect,
            pad_x: 8.0,
            pad_y: 6.0,
            raw_text: &val,
            unfocused_override: None,
            placeholder,
            focused_prefix: None,
            focused,
            cursor_byte: cur,
            affinity_before: state.text_cursor.affinity_before,
            selection: sel,
            ime_preedit: state.ime_preedit.as_deref(),
            bold: false,
            size_pct: 82,
            multiline: true,
            text_ink: color_from_argb(TEXT_PRIMARY),
            placeholder_ink: color_from_argb(TEXT_MUTED),
            caret_color: ACCENT_BLUE,
            selection_bg: 0xFF26_4F78,
            register_hit: true,
        },
    );
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn paint_gen_request_panel(
    state: &WorkbenchState,
    obj: &ObjectAsset,
    controls: &mut Controls,
    fs: &mut FontSystem,
    swash: &mut SwashCache,
    buf: &mut [u32],
    width: usize,
    height: usize,
    area: Rect,
) {
    let i18n = &state.i18n;
    rect(
        buf,
        width,
        height,
        area[0] as i32,
        area[1] as i32,
        (area[2] - area[0]) as i32,
        (area[3] - area[1]) as i32,
        SURFACE_ALT,
    );
    rect_border(
        buf,
        width,
        height,
        area[0] as i32,
        area[1] as i32,
        (area[2] - area[0]) as i32,
        (area[3] - area[1]) as i32,
        1,
        BORDER,
    );

    let ry = area[1] + 8.0;
    let prov_prefix = i18n.t("objects.field.provider");
    let pw = controls.text_styled(
        fs,
        swash,
        buf,
        width,
        height,
        area[0] + 10.0,
        ry + 6.0,
        (area[2] - 200.0) as i32,
        prov_prefix,
        true,
        84,
        color_from_argb(TEXT_PRIMARY),
    );
    let prov = state.objects_ui.provider();
    let prov_lbl = format!(
        "{prov} ({} / {}) [k]",
        default_object_profile(prov),
        default_object_resolution(prov)
    );
    let prov_w = btn_w(controls, fs, &prov_lbl, 160.0);
    let prov_x = area[0] + 18.0 + pw;
    controls.button(
        fs,
        swash,
        buf,
        width,
        height,
        [prov_x, ry, prov_x + prov_w, ry + 28.0],
        &prov_lbl,
        ACCENT_PURPLE,
        color_from_argb(TEXT_PRIMARY),
        Action::CycleObjectProvider,
    );

    let req_lbl = i18n.t("objects.btn.request_gen");
    let req_w = btn_w(controls, fs, req_lbl, 112.0);
    controls.button(
        fs,
        swash,
        buf,
        width,
        height,
        [area[2] - req_w - 10.0, ry, area[2] - 10.0, ry + 28.0],
        req_lbl,
        ACCENT_BLUE,
        color_from_argb(TEXT_PRIMARY),
        Action::RequestObjectGeneration,
    );

    let hist_lbl_y = ry + 34.0;
    controls.text_styled(
        fs,
        swash,
        buf,
        width,
        height,
        area[0] + 10.0,
        hist_lbl_y,
        (area[2] - 10.0) as i32,
        i18n.t("objects.field.requests"),
        true,
        80,
        color_from_argb(TEXT_MUTED),
    );

    let mut hy = hist_lbl_y + 18.0;
    let row_h = 20.0;
    for req in obj.requests.iter().rev() {
        if hy + row_h > area[3] - 4.0 {
            break;
        }
        let status_col = match req.status {
            ObjectGenStatus::Done => STATUS_PASS,
            ObjectGenStatus::DispatchedLico | ObjectGenStatus::EmittedJob => ACCENT_AMBER,
            ObjectGenStatus::Failed => 0xFFEF_4444,
            ObjectGenStatus::Pending => TEXT_MUTED,
        };
        let jp = req.job_path.as_deref().unwrap_or("-");
        let line = format!(
            "{} | {} | {} | {} | {}",
            req.id, req.provider, req.resolution, req.status.as_str(), jp
        );
        controls.text_styled(
            fs,
            swash,
            buf,
            width,
            height,
            area[0] + 10.0,
            hy,
            (area[2] - 10.0) as i32,
            &line,
            false,
            78,
            color_from_argb(status_col),
        );
        hy += row_h;
    }
}

/// Full-viewport dark overlay lightbox for inspecting an object's canonical reference images.
#[allow(clippy::too_many_arguments)]
pub(crate) fn paint_object_lightbox_overlay(
    state: &WorkbenchState,
    controls: &mut Controls,
    fs: &mut FontSystem,
    swash: &mut SwashCache,
    buf: &mut [u32],
    width: usize,
    height: usize,
) {
    let Some((obj_idx, ref_idx)) = state.objects_ui.lightbox else {
        return;
    };
    let Some(obj) = state.project.objects.get(obj_idx) else {
        return;
    };
    let Some(ref_img) = obj.reference_images.get(ref_idx) else {
        return;
    };
    let i18n = &state.i18n;

    // Dim backdrop (clicking outside modal closes lightbox)
    for px in buf.iter_mut() {
        let r = ((*px >> 16) & 0xFF) / 5;
        let g = ((*px >> 8) & 0xFF) / 5;
        let b = (*px & 0xFF) / 5;
        *px = 0xFF00_0000 | (r << 16) | (g << 8) | b;
    }
    controls.target([0.0, 0.0, width as f32, height as f32], Action::CloseObjectLightbox);

    let margin = 36.0;
    let modal: Rect = [
        margin,
        margin,
        (width as f32 - margin).max(margin + 320.0),
        (height as f32 - margin).max(margin + 240.0),
    ];
    rect(
        buf,
        width,
        height,
        modal[0] as i32,
        modal[1] as i32,
        (modal[2] - modal[0]) as i32,
        (modal[3] - modal[1]) as i32,
        SURFACE,
    );
    rect_border(
        buf,
        width,
        height,
        modal[0] as i32,
        modal[1] as i32,
        (modal[2] - modal[0]) as i32,
        (modal[3] - modal[1]) as i32,
        2,
        ACCENT_BLUE,
    );

    let close_lbl = i18n.t("objects.btn.close_lightbox");
    let close_w = btn_w(controls, fs, close_lbl, 92.0);
    controls.button(
        fs,
        swash,
        buf,
        width,
        height,
        [modal[2] - close_w - 12.0, modal[1] + 8.0, modal[2] - 12.0, modal[1] + 34.0],
        close_lbl,
        SURFACE_ALT,
        color_from_argb(TEXT_PRIMARY),
        Action::CloseObjectLightbox,
    );

    let title = format!("{} | {}", obj.name, ref_img.label);
    controls.text_styled(
        fs,
        swash,
        buf,
        width,
        height,
        modal[0] + 14.0,
        modal[1] + 12.0,
        (modal[2] - close_w - 22.0) as i32,
        &title,
        true,
        96,
        color_from_argb(TEXT_PRIMARY),
    );

    let img_outer: Rect = [modal[0] + 14.0, modal[1] + 44.0, modal[2] - 14.0, modal[3] - 34.0];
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
    let key = object_ref_cache_key(&obj.id, ref_img);
    let frame_opt = state
        .objects_ui
        .lightbox_frame
        .as_ref()
        .filter(|(k, _)| *k == (obj_idx, ref_idx))
        .map(|(_, f)| f)
        .or_else(|| state.objects_ui.thumb_cache.get(&key).and_then(|o| o.as_ref()));
    if let Some(frame) = frame_opt {
        let dst = fit_aspect_rect(img_outer, frame.width, frame.height);
        blit_rgb_scaled(buf, width, height, dst, &frame.pixels, frame.width, frame.height);
    }

    controls.text_styled(
        fs,
        swash,
        buf,
        width,
        height,
        modal[0] + 14.0,
        modal[3] - 24.0,
        (modal[2] - 14.0) as i32,
        i18n.t("objects.lightbox_hint"),
        false,
        80,
        color_from_argb(TEXT_MUTED),
    );
}
