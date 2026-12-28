//! Tab 3 (`3. Blocking`): 3-column progressive spatial blocking studio dispatcher,
//! Left Column (scrollable shot selector + shared `SpatialSet` selector), and Center Column
//! header + 4-stage mode switcher (`None` / `2D Animatic` / `3D Stage` / `Blender 3D`).

use crate::paint::paint_panel;
use crate::paint_blocking_center::{paint_2d_animatic_body, paint_3d_stage_body};
use crate::paint_blocking_right::paint_blocking_right_column;
use crate::paint_blocking_stage::paint_topdown_stage;
use crate::state::WorkbenchState;
use cosmic_text::{FontSystem, SwashCache};
use vcue_gui_primitives::{
    controls::{Action, Controls, Rect},
    pixels::{color_from_argb, rect, rect_border},
    ACCENT_AMBER, ACCENT_BLUE, ACCENT_PURPLE, BORDER, STATUS_FAIL, STATUS_PASS, SURFACE_ALT,
    TEXT_MUTED, TEXT_PRIMARY,
};
use vcue_model::{GuidanceMode, ShotBlocking, SpatialSet};

fn mode_badge_short(mode: GuidanceMode) -> (&'static str, u32, u32) {
    match mode {
        GuidanceMode::None => ("None", 0xFF28_3140, TEXT_MUTED),
        GuidanceMode::Animatic2D => ("2D", ACCENT_AMBER, 0xFF0A_0D12),
        GuidanceMode::Stage3D => ("3D", ACCENT_BLUE, TEXT_PRIMARY),
        GuidanceMode::Blender3D => ("Blender", ACCENT_PURPLE, TEXT_PRIMARY),
    }
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn paint_blocking_tab(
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
    let total_w = bounds[2] - bounds[0];
    let left_w = (total_w * 0.22).clamp(245.0, 300.0);
    let right_w = (total_w * 0.30).clamp(330.0, 410.0);
    let left: Rect = [bounds[0], bounds[1], bounds[0] + left_w, bounds[3]];
    let center: Rect = [left[2] + gap, bounds[1], bounds[2] - right_w - gap, bounds[3]];
    let right: Rect = [center[2] + gap, bounds[1], bounds[2], bounds[3]];

    paint_panel(buf, width, height, left);
    paint_panel(buf, width, height, center);
    paint_panel(buf, width, height, right);

    paint_left_column(state, controls, fs, swash, buf, width, height, left);
    paint_center_column(state, controls, fs, swash, buf, width, height, center);
    paint_blocking_right_column(state, controls, fs, swash, buf, width, height, right);
}

#[allow(clippy::too_many_arguments)]
fn paint_left_column(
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
    let x = bounds[0] + 10.0;
    let w = (bounds[2] - bounds[0] - 20.0).max(120.0);
    let total_h = bounds[3] - bounds[1];
    let shots_bottom = bounds[1] + (total_h * 0.56).clamp(210.0, 400.0);

    let shots = state.ordered_shots();
    let cnt_s = shots.len().to_string();
    let hdr = i18n.tf("blocking.shots_title", &[("count", &cnt_s)]);
    controls.text_styled(
        fs,
        swash,
        buf,
        width,
        height,
        x,
        bounds[1] + 10.0,
        (bounds[2] - 10.0) as i32,
        &hdr,
        true,
        92,
        color_from_argb(TEXT_PRIMARY),
    );

    let mut y = bounds[1] + 34.0;
    let list_end = shots_bottom - 30.0;
    if shots.is_empty() {
        controls.text_wrapped(
            fs,
            swash,
            buf,
            width,
            height,
            x,
            y,
            w,
            list_end,
            i18n.t("blocking.no_shot"),
            false,
            82,
            color_from_argb(TEXT_MUTED),
        );
    } else {
        let row_h = 46.0;
        let start = state
            .blocking_ui
            .shot_scroll
            .min(shots.len().saturating_sub(1));
        for (idx, shot) in shots.iter().enumerate().skip(start) {
            if y + row_h > list_end {
                break;
            }
            let selected = idx == state.selected_shot;
            let card: Rect = [x, y, x + w, y + row_h];
            rect(
                buf,
                width,
                height,
                card[0] as i32,
                card[1] as i32,
                w as i32,
                row_h as i32,
                if selected { 0xFF21_2D3D } else { SURFACE_ALT },
            );
            rect_border(
                buf,
                width,
                height,
                card[0] as i32,
                card[1] as i32,
                w as i32,
                row_h as i32,
                if selected { 2 } else { 1 },
                if selected { ACCENT_BLUE } else { BORDER },
            );
            if selected {
                rect(buf, width, height, card[0] as i32, card[1] as i32, 4, row_h as i32, ACCENT_BLUE);
            }
            controls.text_styled(
                fs,
                swash,
                buf,
                width,
                height,
                x + 10.0,
                y + 4.0,
                (x + w - 8.0) as i32,
                &format!("#{}. {}", idx + 1, shot.title),
                true,
                82,
                color_from_argb(TEXT_PRIMARY),
            );
            let mode = shot
                .blocking
                .as_ref()
                .map(|b| b.mode)
                .unwrap_or(GuidanceMode::None);
            let (m_lbl, m_bg, m_ink) = mode_badge_short(mode);
            let pw = controls.pill(
                fs,
                swash,
                buf,
                width,
                height,
                x + 10.0,
                y + 23.0,
                m_lbl,
                m_bg,
                color_from_argb(m_ink),
            );
            if mode != GuidanceMode::None {
                let vec_pos = state.project.shots.iter().position(|s| s.id == shot.id);
                let passed = vec_pos
                    .and_then(|p| state.blocking_ui.all_evals.get(p))
                    .map(|ev| ev.all_passed)
                    .unwrap_or(true);
                let (g_lbl, g_bg, g_ink) = if passed {
                    (i18n.t("blocking.gate.pass"), STATUS_PASS, 0xFF0A_0D12)
                } else {
                    (i18n.t("blocking.gate.fail"), STATUS_FAIL, TEXT_PRIMARY)
                };
                controls.pill(
                    fs,
                    swash,
                    buf,
                    width,
                    height,
                    x + 16.0 + pw,
                    y + 23.0,
                    g_lbl,
                    g_bg,
                    color_from_argb(g_ink),
                );
            }
            controls.target(card, Action::SelectShot(idx));
            y += row_h + 5.0;
        }
    }

    if shots.len() > 4 {
        let sy = shots_bottom - 26.0;
        let half = (w - 6.0) * 0.5;
        controls.button(
            fs,
            swash,
            buf,
            width,
            height,
            [x, sy, x + half, sy + 22.0],
            i18n.t("plan.scroll_up"),
            SURFACE_ALT,
            color_from_argb(TEXT_PRIMARY),
            Action::ScrollBlockingShots(-1),
        );
        controls.button(
            fs,
            swash,
            buf,
            width,
            height,
            [x + half + 6.0, sy, x + w, sy + 22.0],
            i18n.t("plan.scroll_down"),
            SURFACE_ALT,
            color_from_argb(TEXT_PRIMARY),
            Action::ScrollBlockingShots(1),
        );
    }

    let set_top = shots_bottom + 4.0;
    rect(buf, width, height, x as i32, set_top as i32, w as i32, 1, BORDER);
    let set_cnt = state.project.sets.len().to_string();
    let set_hdr = i18n.tf("blocking.sets_title", &[("count", &set_cnt)]);
    controls.text_styled(
        fs,
        swash,
        buf,
        width,
        height,
        x,
        set_top + 8.0,
        (x + w) as i32,
        &set_hdr,
        true,
        88,
        color_from_argb(TEXT_PRIMARY),
    );

    let active_set_id = state
        .current_shot()
        .and_then(|s| s.blocking.as_ref())
        .and_then(|b| b.set_id.as_deref());
    let mut sy = set_top + 30.0;

    if sy + 28.0 <= bounds[3] - 8.0 {
        let active = active_set_id.is_none();
        controls.button(
            fs,
            swash,
            buf,
            width,
            height,
            [x, sy, x + w, sy + 26.0],
            i18n.t("blocking.set.none"),
            if active { 0xFF21_2D3D } else { SURFACE_ALT },
            color_from_argb(if active { ACCENT_BLUE } else { TEXT_MUTED }),
            Action::AssignBlockingSet(None),
        );
        sy += 31.0;
    }

    for st in &state.project.sets {
        if sy + 42.0 > bounds[3] - 8.0 {
            break;
        }
        let active = active_set_id == Some(st.id.as_str());
        let card: Rect = [x, sy, x + w, sy + 40.0];
        rect(
            buf,
            width,
            height,
            card[0] as i32,
            card[1] as i32,
            w as i32,
            40,
            if active { 0xFF1A_2940 } else { SURFACE_ALT },
        );
        rect_border(
            buf,
            width,
            height,
            card[0] as i32,
            card[1] as i32,
            w as i32,
            40,
            if active { 2 } else { 1 },
            if active { ACCENT_BLUE } else { BORDER },
        );
        controls.text_styled(
            fs,
            swash,
            buf,
            width,
            height,
            x + 8.0,
            sy + 4.0,
            (x + w - 8.0) as i32,
            &st.name,
            true,
            80,
            color_from_argb(TEXT_PRIMARY),
        );
        let sub = format!("{} ({} el)", st.id, st.elements.len());
        controls.text_styled(
            fs,
            swash,
            buf,
            width,
            height,
            x + 8.0,
            sy + 21.0,
            (x + w - 8.0) as i32,
            &sub,
            false,
            72,
            color_from_argb(TEXT_MUTED),
        );
        controls.target(card, Action::AssignBlockingSet(Some(st.id.clone())));
        sy += 45.0;
    }
}

#[allow(clippy::too_many_arguments)]
fn paint_center_column(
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
    let x = bounds[0] + 12.0;
    let w = (bounds[2] - bounds[0] - 24.0).max(200.0);
    let mut y = bounds[1] + 10.0;

    let Some(shot) = state.current_shot() else {
        controls.text_wrapped(
            fs,
            swash,
            buf,
            width,
            height,
            x,
            y + 8.0,
            w,
            bounds[3] - 12.0,
            i18n.t("blocking.no_shot"),
            false,
            90,
            color_from_argb(TEXT_MUTED),
        );
        return;
    };

    let next_w = 132.0;
    controls.text_styled(
        fs,
        swash,
        buf,
        width,
        height,
        x,
        y + 3.0,
        (x + w - next_w - 8.0) as i32,
        &format!("{} | {}", i18n.t("blocking.title"), shot.title),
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
        [x + w - next_w, y, x + w, y + 26.0],
        i18n.t("stepper.next_audio"),
        STATUS_PASS,
        color_from_argb(0xFF0A_0D12),
        Action::NextWorkflowStep,
    );
    y += 32.0;

    let blk = state
        .current_shot_blocking_or_default()
        .unwrap_or_else(ShotBlocking::default);
    let set = blk.set_id.as_deref().and_then(|id| state.project.set(id));

    let mode_w = ((w - 18.0) / 4.0).max(70.0);
    let modes: [(GuidanceMode, u8, u32); 4] = [
        (GuidanceMode::None, 0, 0xFF33_4155),
        (GuidanceMode::Animatic2D, 1, ACCENT_AMBER),
        (GuidanceMode::Stage3D, 2, ACCENT_BLUE),
        (GuidanceMode::Blender3D, 3, ACCENT_PURPLE),
    ];
    for (i, (m, code, col)) in modes.into_iter().enumerate() {
        let mx = x + (i as f32) * (mode_w + 6.0);
        let active = blk.mode == m;
        let ink = if active && m == GuidanceMode::Animatic2D {
            0xFF0A_0D12
        } else {
            TEXT_PRIMARY
        };
        controls.button(
            fs,
            swash,
            buf,
            width,
            height,
            [mx, y, mx + mode_w, y + 26.0],
            i18n.t(m.label_key()),
            if active { col } else { SURFACE_ALT },
            color_from_argb(ink),
            Action::SetBlockingMode(code),
        );
    }
    y += 34.0;

    match blk.mode {
        GuidanceMode::None => {
            paint_none_mode_body(
                state, controls, fs, swash, buf, width, height, x, y, w, bounds[3], &blk, set,
            );
        }
        GuidanceMode::Animatic2D => {
            paint_2d_animatic_body(
                state, controls, fs, swash, buf, width, height, x, y, w, bounds[3], &blk,
            );
        }
        GuidanceMode::Stage3D | GuidanceMode::Blender3D => {
            paint_3d_stage_body(
                state, controls, fs, swash, buf, width, height, x, y, w, bounds[3], &blk, set,
            );
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn paint_none_mode_body(
    state: &WorkbenchState,
    controls: &mut Controls,
    fs: &mut FontSystem,
    swash: &mut SwashCache,
    buf: &mut [u32],
    width: usize,
    height: usize,
    x: f32,
    mut y: f32,
    w: f32,
    bottom: f32,
    blk: &ShotBlocking,
    set: Option<&SpatialSet>,
) {
    let i18n = &state.i18n;
    let (_, hint_h) = controls.measure_wrapped(fs, i18n.t("blocking.none_hint"), false, 84, w - 20.0);
    let box_h = (hint_h + 54.0).min(130.0);
    rect(buf, width, height, x as i32, y as i32, w as i32, box_h as i32, SURFACE_ALT);
    rect_border(buf, width, height, x as i32, y as i32, w as i32, box_h as i32, 1, BORDER);
    controls.text_wrapped(
        fs,
        swash,
        buf,
        width,
        height,
        x + 10.0,
        y + 8.0,
        w - 20.0,
        y + box_h - 36.0,
        i18n.t("blocking.none_hint"),
        false,
        84,
        color_from_argb(TEXT_PRIMARY),
    );
    let by = y + box_h - 32.0;
    let bw = ((w - 28.0) / 2.0).max(120.0);
    controls.button(
        fs,
        swash,
        buf,
        width,
        height,
        [x + 10.0, by, x + 10.0 + bw, by + 24.0],
        i18n.t("blocking.quick_start_2d"),
        ACCENT_AMBER,
        color_from_argb(0xFF0A_0D12),
        Action::SetBlockingMode(1),
    );
    controls.button(
        fs,
        swash,
        buf,
        width,
        height,
        [x + 18.0 + bw, by, x + w - 10.0, by + 24.0],
        i18n.t("blocking.mode.stage_3d"),
        ACCENT_BLUE,
        color_from_argb(TEXT_PRIMARY),
        Action::SetBlockingMode(2),
    );
    y += box_h + 10.0;
    if bottom - y >= 150.0 {
        let stage_rect: Rect = [x, y, x + w, bottom - 10.0];
        paint_topdown_stage(state, controls, fs, swash, buf, width, height, stage_rect, blk, set);
    }
}
