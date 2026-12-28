//! Welcoming Start Screen shown when launching VCUE on an empty directory without a
//! `vcue_project.json` (zero scary load errors, zero CLI commands required).

use crate::paint::paint_panel;
use crate::state::WorkbenchState;
use cosmic_text::{FontSystem, SwashCache};
use std::path::Path;
use vcue_gui_primitives::{
    controls::{Action, Controls, Rect},
    pixels::{color_from_argb, rect, rect_border},
    ACCENT_AMBER, ACCENT_BLUE, ACCENT_PURPLE, BORDER, STATUS_PASS, SURFACE_ALT, TEXT_MUTED,
    TEXT_PRIMARY,
};

fn last_plan_hint(state: &WorkbenchState) -> Option<String> {
    let raw = state.prefs.last_plan_path.as_deref()?.trim();
    if raw.is_empty() {
        return None;
    }
    let path = Path::new(raw);
    if !path.is_file() {
        return None;
    }
    let fname = path.file_name().and_then(|n| n.to_str()).unwrap_or(raw);
    let folder = path
        .parent()
        .and_then(|d| d.file_name())
        .and_then(|n| n.to_str())
        .filter(|s| !s.is_empty());
    let prefix = if state.i18n.active_code() == "ko" {
        "최근:"
    } else {
        "Last:"
    };
    Some(match folder {
        Some(dir) => format!("{prefix} {dir}/{fname}"),
        None => format!("{prefix} {fname}"),
    })
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn paint_welcome_screen(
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
    let total_w = (bounds[2] - bounds[0]).max(600.0);
    let max_w = total_w.min(960.0);
    let x0 = bounds[0] + (total_w - max_w) * 0.5;
    let x1 = x0 + max_w;
    let mut y = bounds[1] + 16.0;

    // Hero title + subtitle + workspace path
    controls.text_styled(
        fs,
        swash,
        buf,
        width,
        height,
        x0,
        y,
        x1 as i32,
        i18n.t("welcome.hero_title"),
        true,
        142,
        color_from_argb(TEXT_PRIMARY),
    );
    y += 32.0;

    controls.text_styled(
        fs,
        swash,
        buf,
        width,
        height,
        x0,
        y,
        x1 as i32,
        i18n.t("welcome.subtitle"),
        false,
        96,
        color_from_argb(TEXT_MUTED),
    );
    y += 22.0;

    let ws_s = state.workspace_dir.display().to_string();
    let ws_line = i18n.tf("welcome.workspace_dir", &[("path", &ws_s)]);
    controls.text_styled(
        fs,
        swash,
        buf,
        width,
        height,
        x0,
        y,
        x1 as i32,
        &ws_line,
        false,
        82,
        color_from_argb(ACCENT_BLUE),
    );
    y += 28.0;

    // 2x2 Grid of primary studio actions
    let gap = 14.0;
    let card_w = (max_w - gap) * 0.5;
    let card_h = ((bounds[3] - y - 196.0) * 0.5).clamp(108.0, 142.0);

    let cards: [(&str, &str, u32, Action); 4] = [
        (
            "welcome.card.import_plan",
            "welcome.card.import_plan_desc",
            ACCENT_BLUE,
            Action::ImportMarkdownPlan,
        ),
        (
            "welcome.card.new_project",
            "welcome.card.new_project_desc",
            STATUS_PASS,
            Action::NewBlankProject,
        ),
        (
            "welcome.card.open_folder",
            "welcome.card.open_folder_desc",
            ACCENT_PURPLE,
            Action::OpenProjectFolder,
        ),
        (
            "welcome.card.import_episode",
            "welcome.card.import_episode_desc",
            ACCENT_AMBER,
            Action::ImportEpisodeFolder,
        ),
    ];

    let plan_hint = last_plan_hint(state);

    for (idx, (title_key, desc_key, accent, action)) in cards.into_iter().enumerate() {
        let col = (idx % 2) as f32;
        let row = (idx / 2) as f32;
        let cx0 = x0 + col * (card_w + gap);
        let cy0 = y + row * (card_h + gap);
        let card: Rect = [cx0, cy0, cx0 + card_w, cy0 + card_h];

        rect(
            buf,
            width,
            height,
            card[0] as i32,
            card[1] as i32,
            card_w as i32,
            card_h as i32,
            if idx == 0 { 0xFF1A_2638 } else { SURFACE_ALT },
        );
        rect_border(
            buf,
            width,
            height,
            card[0] as i32,
            card[1] as i32,
            card_w as i32,
            card_h as i32,
            if idx == 0 { 2 } else { 1 },
            if idx == 0 { accent } else { BORDER },
        );
        rect(
            buf,
            width,
            height,
            card[0] as i32,
            card[1] as i32,
            card_w as i32,
            4,
            accent,
        );

        controls.text_styled(
            fs,
            swash,
            buf,
            width,
            height,
            cx0 + 16.0,
            cy0 + 16.0,
            (cx0 + card_w - 14.0) as i32,
            i18n.t(title_key),
            true,
            112,
            color_from_argb(TEXT_PRIMARY),
        );
        let desc_bottom = if idx == 0 && plan_hint.is_some() {
            cy0 + card_h - 28.0
        } else {
            cy0 + card_h - 10.0
        };
        controls.text_wrapped(
            fs,
            swash,
            buf,
            width,
            height,
            cx0 + 16.0,
            cy0 + 46.0,
            card_w - 32.0,
            desc_bottom,
            i18n.t(desc_key),
            false,
            88,
            color_from_argb(TEXT_MUTED),
        );
        if idx == 0 {
            if let Some(ref hint) = plan_hint {
                controls.text_styled(
                    fs,
                    swash,
                    buf,
                    width,
                    height,
                    cx0 + 16.0,
                    cy0 + card_h - 24.0,
                    (cx0 + card_w - 14.0) as i32,
                    hint,
                    false,
                    78,
                    color_from_argb(ACCENT_BLUE),
                );
            }
        }
        controls.target(card, action);
    }

    y += card_h * 2.0 + gap * 2.0 + 4.0;
    let bottom_h = (bounds[3] - y).max(110.0);
    let recent_w = (max_w - gap) * 0.65;
    let recent_rect: Rect = [x0, y, x0 + recent_w, y + bottom_h];
    let demo_rect: Rect = [recent_rect[2] + gap, y, x1, y + bottom_h];

    paint_panel(buf, width, height, recent_rect);
    paint_panel(buf, width, height, demo_rect);

    // Recent Projects panel
    controls.text_styled(
        fs,
        swash,
        buf,
        width,
        height,
        recent_rect[0] + 14.0,
        recent_rect[1] + 10.0,
        (recent_rect[2] - 12.0) as i32,
        i18n.t("welcome.recent_projects"),
        true,
        96,
        color_from_argb(TEXT_PRIMARY),
    );
    let mut ry = recent_rect[1] + 38.0;
    let valid_recents = state.valid_recent_projects();
    if valid_recents.is_empty() {
        controls.text_styled(
            fs,
            swash,
            buf,
            width,
            height,
            recent_rect[0] + 14.0,
            ry,
            (recent_rect[2] - 12.0) as i32,
            i18n.t("welcome.no_recent"),
            false,
            86,
            color_from_argb(TEXT_MUTED),
        );
    } else {
        for (idx, path_str) in valid_recents {
            if ry + 28.0 > recent_rect[3] - 8.0 {
                break;
            }
            controls.button(
                fs,
                swash,
                buf,
                width,
                height,
                [recent_rect[0] + 12.0, ry, recent_rect[2] - 12.0, ry + 26.0],
                path_str,
                SURFACE_ALT,
                color_from_argb(TEXT_PRIMARY),
                Action::OpenRecentProject(idx),
            );
            ry += 30.0;
        }
    }

    // Subtle Demo Preview panel
    let dx = demo_rect[0] + 14.0;
    let dw = (demo_rect[2] - demo_rect[0] - 28.0).max(120.0);
    controls.text_styled(
        fs,
        swash,
        buf,
        width,
        height,
        dx,
        demo_rect[1] + 10.0,
        (demo_rect[2] - 12.0) as i32,
        i18n.t("welcome.open_demo"),
        true,
        96,
        color_from_argb(ACCENT_AMBER),
    );
    controls.text_wrapped(
        fs,
        swash,
        buf,
        width,
        height,
        dx,
        demo_rect[1] + 36.0,
        dw,
        demo_rect[3] - 46.0,
        i18n.t("welcome.open_demo_hint"),
        false,
        82,
        color_from_argb(TEXT_MUTED),
    );
    let btn_y = (demo_rect[3] - 42.0).max(demo_rect[1] + 68.0);
    controls.button(
        fs,
        swash,
        buf,
        width,
        height,
        [dx, btn_y, dx + dw, btn_y + 30.0],
        i18n.t("welcome.open_demo"),
        SURFACE_ALT,
        color_from_argb(ACCENT_AMBER),
        Action::OpenDemoMode,
    );
}
