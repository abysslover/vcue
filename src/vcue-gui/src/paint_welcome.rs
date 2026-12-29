//! Welcoming Start Screen shown when launching VCUE on an empty directory without a
//! `vcue_project.json` (zero scary load errors, zero CLI commands required).

use crate::paint::paint_panel;
use crate::state::WorkbenchState;
use cosmic_text::{FontSystem, SwashCache};
use serde_json::Value;
use std::collections::HashMap;
use std::fs;
use std::path::Path;
use std::sync::{Mutex, OnceLock};
use std::time::UNIX_EPOCH;
use vcue_gui_primitives::{
    controls::{Action, Controls, Rect},
    pixels::{color_from_argb, rect, rect_border},
    ACCENT_AMBER, ACCENT_BLUE, ACCENT_PURPLE, BORDER, STATUS_PASS, SURFACE_ALT, TEXT_MUTED,
    TEXT_PRIMARY,
};
use vcue_model::PROJECT_V4_FILENAME;

static RECENT_LABEL_CACHE: OnceLock<Mutex<HashMap<String, (u64, String)>>> = OnceLock::new();

fn read_chapter_title_lightweight(dir: &Path) -> Option<String> {
    let proj_path = dir.join(PROJECT_V4_FILENAME);
    let meta = fs::metadata(&proj_path).ok()?;
    if !meta.is_file() || meta.len() > 2 * 1024 * 1024 {
        return None;
    }
    let mtime = meta
        .modified()
        .ok()
        .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
        .map(|d| d.as_secs())
        .unwrap_or(0);
    let key = proj_path.to_string_lossy().to_string();
    let cache = RECENT_LABEL_CACHE.get_or_init(|| Mutex::new(HashMap::new()));
    if let Ok(guard) = cache.lock() {
        if let Some((cached_mtime, cached_title)) = guard.get(&key) {
            if *cached_mtime == mtime {
                return if cached_title.is_empty() {
                    None
                } else {
                    Some(cached_title.clone())
                };
            }
        }
    }
    let raw = fs::read_to_string(&proj_path).ok()?;
    let val: Value = serde_json::from_str(&raw).ok()?;
    let title = val
        .get("chapter")
        .and_then(|c| c.get("title"))
        .and_then(Value::as_str)
        .unwrap_or("");
    let clean = title.trim().replace('\u{00B7}', " ");
    if let Ok(mut guard) = cache.lock() {
        if guard.len() > 64 {
            guard.clear();
        }
        guard.insert(key, (mtime, clean.clone()));
    }
    if clean.is_empty() {
        None
    } else {
        Some(clean)
    }
}

fn truncate_display_title(s: &str, max_chars: usize) -> String {
    let chars: Vec<char> = s.chars().collect();
    if chars.len() <= max_chars {
        s.to_string()
    } else {
        let mut out: String = chars[..max_chars.saturating_sub(3)].iter().collect();
        out.push_str("...");
        out
    }
}

/// Format a recent project directory into a crisp readable label whose chapter title and
/// trailing folder components are always visible instead of clipping on a long shared prefix.
pub fn format_recent_project_label(path_str: &str) -> String {
    let path = Path::new(path_str);
    let folder_name = path
        .file_name()
        .and_then(|n| n.to_str())
        .filter(|s| !s.is_empty())
        .unwrap_or(path_str);
    let parent_name = path
        .parent()
        .and_then(|p| p.file_name())
        .and_then(|n| n.to_str())
        .filter(|s| !s.is_empty());
    let grandparent_name = path
        .parent()
        .and_then(|p| p.parent())
        .and_then(|p| p.file_name())
        .and_then(|n| n.to_str())
        .filter(|s| !s.is_empty());

    let title = read_chapter_title_lightweight(path)
        .unwrap_or_else(|| folder_name.to_string());
    let short_title = truncate_display_title(&title, 34);

    if title == folder_name {
        match (grandparent_name, parent_name) {
            (Some(gp), Some(p)) => {
                let gp_s = truncate_display_title(gp, 20);
                let p_s = truncate_display_title(p, 28);
                format!("{short_title}  (.../{gp_s}/{p_s})")
            }
            (None, Some(p)) => format!("{short_title}  (.../{})", truncate_display_title(p, 32)),
            _ => short_title,
        }
    } else {
        match parent_name {
            Some(p) => {
                let p_s = truncate_display_title(p, 24);
                let f_s = truncate_display_title(folder_name, 26);
                format!("{short_title}  (.../{p_s}/{f_s})")
            }
            None => format!("{short_title}  ({})", truncate_display_title(folder_name, 30)),
        }
    }
}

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
            let label = format_recent_project_label(path_str);
            controls.button(
                fs,
                swash,
                buf,
                width,
                height,
                [recent_rect[0] + 12.0, ry, recent_rect[2] - 12.0, ry + 26.0],
                &label,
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

/// Paint a clean, responsive workspace loading card while `WorkspaceLoadWorker` reads
/// project JSONs on a background thread (window is already live and interactive).
#[allow(clippy::too_many_arguments)]
pub(crate) fn paint_loading_screen(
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
    let cw = (bounds[2] - bounds[0]).min(640.0).max(320.0);
    let ch = 196.0;
    let x0 = bounds[0] + ((bounds[2] - bounds[0] - cw) * 0.5).max(0.0);
    let y0 = bounds[1] + ((bounds[3] - bounds[1] - ch) * 0.42).max(16.0);
    let card: Rect = [x0, y0, x0 + cw, y0 + ch];
    paint_panel(buf, width, height, card);
    rect(buf, width, height, x0 as i32, y0 as i32, 5, ch as i32, ACCENT_BLUE);

    let inner_x = x0 + 22.0;
    let inner_w = (cw - 40.0).max(200.0);
    controls.text_styled(
        fs,
        swash,
        buf,
        width,
        height,
        inner_x,
        y0 + 20.0,
        (card[2] - 16.0) as i32,
        i18n.t("loading.title"),
        true,
        124,
        color_from_argb(TEXT_PRIMARY),
    );
    controls.text_wrapped(
        fs,
        swash,
        buf,
        width,
        height,
        inner_x,
        y0 + 54.0,
        inner_w,
        y0 + 104.0,
        i18n.t("loading.subtitle"),
        false,
        90,
        color_from_argb(TEXT_MUTED),
    );

    let path_txt = state.workspace_dir.display().to_string();
    let path_box: Rect = [inner_x, y0 + 104.0, card[2] - 18.0, y0 + 134.0];
    rect(
        buf,
        width,
        height,
        path_box[0] as i32,
        path_box[1] as i32,
        (path_box[2] - path_box[0]) as i32,
        30,
        0xFF0E_141E,
    );
    rect_border(
        buf,
        width,
        height,
        path_box[0] as i32,
        path_box[1] as i32,
        (path_box[2] - path_box[0]) as i32,
        30,
        1,
        BORDER,
    );
    controls.text_styled(
        fs,
        swash,
        buf,
        width,
        height,
        path_box[0] + 10.0,
        path_box[1] + 6.0,
        (path_box[2] - 8.0) as i32,
        &path_txt,
        false,
        82,
        color_from_argb(TEXT_PRIMARY),
    );

    let lbl = i18n.t("header.open");
    let bw = (controls.width(fs, lbl) + 22.0).clamp(96.0, 200.0);
    let by = y0 + 148.0;
    controls.button(
        fs,
        swash,
        buf,
        width,
        height,
        [inner_x, by, inner_x + bw, by + 30.0],
        lbl,
        SURFACE_ALT,
        color_from_argb(TEXT_PRIMARY),
        Action::OpenProjectFolder,
    );
}
