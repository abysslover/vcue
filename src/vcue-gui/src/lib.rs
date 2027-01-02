//! Native hand-drawn VCUE Korean-first 5-tab desktop workbench (`winit` + `softbuffer` + `cosmic-text`).
//!
//! Supports both interactive native desktop windows (`run_native_window`) and headless
//! offscreen software-buffer rendering (`render_frame_to_png`) for CI/visual inspection
//! and strict `<= 100 MiB` Peak RSS verification without requiring X11/Wayland.

mod async_media;
mod async_media_ops;
mod async_md_picker;
mod async_startup;
mod bg_poll;
pub mod bg_worker;
mod chapter_mix_worker;
pub mod click_hints;
pub mod diag_advisor;
mod disk_save_guard;
mod disk_watch;
mod lico_sessions_worker;
mod lico_verify_worker;
mod objects_state;
pub mod paint;
mod paint_blocking;
mod paint_blocking_center;
mod paint_blocking_refs;
mod paint_blocking_right;
mod paint_blocking_stage;
mod paint_chapter;
mod paint_chapter_detail;
mod paint_diag;
mod paint_export;
mod paint_lico_picker;
mod paint_objects;
mod paint_objects_panels;
mod paint_remarks;
mod paint_remarks_board;
mod paint_sheets;
mod paint_shortcut_help;
mod paint_sound;
mod paint_sound_bgm;
mod paint_v0_chars;
mod paint_v0_main;
mod paint_v0_script;
mod paint_v0_voice_lane;
mod paint_v0_wave;
mod paint_video;
mod paint_video_anchors;
mod paint_video_controls;
mod paint_video_drawer;
mod paint_video_expand;
mod paint_video_first_frame;
mod paint_video_review;
mod paint_video_versions;
mod paint_welcome;
mod shortcuts;
pub mod speaker_palette;
pub mod state;
mod state_types;
mod tab_sync;
mod v0_main_actions;
mod v4_actions;
mod v4_bgm_actions;
mod v4_blocking_actions;
mod v4_blocking_ref_actions;
mod v4_chapter_audio;
mod v4_shot_audio_mix;
mod v4_startup_import;
mod v4_startup_ops;
mod v4_demo;
mod v4_first_frame_actions;
mod v4_import_ui;
mod v4_media_actions;
mod v4_objects_actions;
mod v4_project_actions;
mod v4_remarks_actions;
mod v4_repair_actions;
pub mod v4_review_actions;
mod v4_shortcut_actions;
mod text_cursor_ops;
mod v4_text_cursor;
mod v4_text_input;
mod v4_tier_actions;
pub mod v4_version_actions;
pub mod window;
mod workspace;

pub use bg_worker::BgJobKind;
pub use diag_advisor::{
    compute_diag_advisor_summary, DiagAdvisorCache, DiagHardwareAdvisorSummary,
};
pub use disk_watch::PreBlurActionSnapshot;
pub use paint::render_to_buffer;
pub use paint_blocking_right::lookup_blocking_sheet_name;
pub use paint_export::export_audio_summary_display;
pub use paint_sound::sound_line_prefilter_display;
pub use paint_welcome::format_recent_project_label;
pub use click_hints::{
    generate_hint_codes, handle_click_hint_key, ClickHintsState, HintEntry, HintKeyOutcome,
    ShortcutUiState,
};
pub use shortcuts::{
    map_non_text_ime_shortcut, map_non_text_shortcut_key, map_workbench_shortcut_key,
    NonTextImeShortcutGate,
};
pub use objects_state::ObjectsUiState;
pub use state::{
    BgmUiState, ClusterJobView, ExportSummary, LineAudioPreview, RemarksUiState, SeamLoopMode,
    TextCursorState, V0MainState, WorkbenchState, WorkbenchTab,
};
pub use v4_review_actions::ReviewPlayerState;
pub use v4_version_actions::{classify_take_origin, ShotVersionEntry, ShotVersionOrigin};
pub use window::{handle_close_requested, map_mouse_wheel_action, run_native_window};

use cosmic_text::{FontSystem, SwashCache};
use std::fs::{self, File};
use std::io::BufWriter;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, OnceLock};
use vcue_gui_primitives::controls::Controls;
use vcue_memguard::Level;

pub(crate) static OFFSCREEN_FONTS: OnceLock<Mutex<FontSystem>> = OnceLock::new();

#[derive(Debug, Clone)]
pub struct RenderReport {
    pub path: PathBuf,
    pub width: u32,
    pub height: u32,
    pub rss_kib: u64,
    pub rss_mib: f64,
    pub mem_level: Level,
}

/// Read current process resident set size (`VmRSS`) in KiB from `/proc/self/status` on Linux.
pub fn read_self_rss_kib() -> u64 {
    let Ok(text) = fs::read_to_string("/proc/self/status") else {
        return 0;
    };
    for line in text.lines() {
        if let Some(rest) = line.strip_prefix("VmRSS:") {
            if let Some(tok) = rest.split_whitespace().next() {
                if let Ok(v) = tok.parse::<u64>() {
                    return v;
                }
            }
        }
    }
    0
}

/// Render the native software workbench offscreen into a PNG file without X11/Wayland.
pub fn render_frame_to_png(
    state: &mut WorkbenchState,
    width: u32,
    height: u32,
    out_path: &Path,
) -> Result<RenderReport, String> {
    let w = width.clamp(640, 2560) as usize;
    let h = height.clamp(420, 1600) as usize;

    if state.active_tab == WorkbenchTab::Main {
        state.ensure_v0_waveform_cached();
        state.refresh_v0_blocking_fallback();
        state.sync_v0_script_autoscroll();
    } else if state.active_tab == WorkbenchTab::Objects {
        state.objects_ui.sync_from_project(&state.project);
        state.ensure_active_object_ref_thumb_loaded();
    } else if state.active_tab == WorkbenchTab::Blocking {
        state.refresh_blocking_eval();
        state.ensure_blender_probed();
    } else if state.active_tab == WorkbenchTab::Video
        && !state.review.explicit_loop_mode_in_video
        && state.review.review_loop_mode != vcue_core::ReviewLoopMode::CurrentShot
    {
        state.apply_initial_tab_defaults(WorkbenchTab::Video);
    }

    let mut controls = Controls::default();
    let mut swash = SwashCache::new();
    let mut argb = vec![0u32; w * h];

    {
        let lock = OFFSCREEN_FONTS.get_or_init(|| Mutex::new(FontSystem::new()));
        let mut fs_ctx = lock
            .lock()
            .map_err(|_| "offscreen font lock poisoned".to_string())?;

        state.rss_kib = read_self_rss_kib();
        render_to_buffer(state, &mut controls, &mut fs_ctx, &mut swash, &mut argb, w, h);

        let rss_kib = read_self_rss_kib();
        state.rss_kib = rss_kib;
        render_to_buffer(state, &mut controls, &mut fs_ctx, &mut swash, &mut argb, w, h);
    }
    drop(swash);
    drop(controls);

    if let Some(parent) = out_path.parent() {
        if !parent.as_os_str().is_empty() {
            fs::create_dir_all(parent).map_err(|e| format!("create_dir_all failed: {e}"))?;
        }
    }

    let mut rgb = Vec::with_capacity(w * h * 3);
    for px in &argb {
        rgb.push(((px >> 16) & 0xFF) as u8);
        rgb.push(((px >> 8) & 0xFF) as u8);
        rgb.push((px & 0xFF) as u8);
    }
    drop(argb);

    let file = File::create(out_path).map_err(|e| format!("create {}: {e}", out_path.display()))?;
    let writer = BufWriter::new(file);
    let mut encoder = png::Encoder::new(writer, w as u32, h as u32);
    encoder.set_color(png::ColorType::Rgb);
    encoder.set_depth(png::BitDepth::Eight);
    let mut png_writer = encoder
        .write_header()
        .map_err(|e| format!("png header error: {e}"))?;
    png_writer
        .write_image_data(&rgb)
        .map_err(|e| format!("png write error: {e}"))?;

    let final_rss_kib = read_self_rss_kib();
    let mem_level = state.limits.level(final_rss_kib);

    Ok(RenderReport {
        path: out_path.to_path_buf(),
        width: w as u32,
        height: h as u32,
        rss_kib: final_rss_kib,
        rss_mib: (final_rss_kib as f64) / 1024.0,
        mem_level,
    })
}
