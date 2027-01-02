//! Embedded HTML/CSS/JS asset assembler served at `GET /`, `GET /app.css`, and `GET /app.js`.
//!
//! 100% pure Rust (zero `.html`/`.css`/`.js` files on disk). All studio styles and scripts
//! are embedded across modular Rust files (`ui_css.rs`, `ui_js_core.rs`, `ui_js_plan_chars.rs`,
//! `ui_js_audio_video.rs`) and assembled once via `OnceLock`.

use crate::{
    ui_css, ui_css_blocking, ui_css_watch, ui_js_audio_video, ui_js_bgm, ui_js_blocking,
    ui_js_blocking_stage, ui_js_core, ui_js_first_frame, ui_js_live_gpu, ui_js_objects,
    ui_js_plan_chars, ui_js_watch, ui_js_watch_panels,
};
use std::sync::OnceLock;

const INDEX_HTML_BODY: &str = r#####"<!DOCTYPE html>
<html lang="en">
<head>
  <meta charset="utf-8" />
  <meta name="viewport" content="width=device-width, initial-scale=1" />
  <title>VCUE Local Web Studio</title>
  <link rel="icon" type="image/svg+xml" href="data:image/svg+xml,%3Csvg xmlns='http://www.w3.org/2000/svg' viewBox='0 0 32 32'%3E%3Crect width='32' height='32' rx='8' fill='%233b82f6'/%3E%3Ctext x='16' y='22' font-family='sans-serif' font-size='18' font-weight='800' text-anchor='middle' fill='white'%3EV%3C/text%3E%3C/svg%3E" />
  <link rel="stylesheet" href="/app.css" />
</head>
<body class="theme-dark">
  <div id="app" class="studio-app">
    <header id="studio-header" class="studio-header">
      <div class="header-left">
        <span class="brand-badge">VCUE</span>
        <span class="header-loading">Loading Studio...</span>
      </div>
    </header>
    <div id="warning-banner" class="warning-banner hidden"></div>
    <main id="studio-main" class="studio-main">
      <div class="loading-shell">Connecting to VCUE Local Studio...</div>
    </main>
    <footer id="studio-footer" class="studio-footer"></footer>
  </div>
  <div id="modal-root" class="modal-root hidden" role="dialog" aria-modal="true"></div>
  <div id="toast-root" class="toast-root" aria-live="polite"></div>
  <script src="/app.js"></script>
</body>
</html>
"#####;

pub fn render_index_html() -> &'static str {
    INDEX_HTML_BODY
}

pub fn render_app_css() -> &'static str {
    static CSS_BUNDLE: OnceLock<String> = OnceLock::new();
    CSS_BUNDLE
        .get_or_init(|| {
            let cap = ui_css::STUDIO_CSS.len()
                + ui_css_blocking::BLOCKING_CSS.len()
                + ui_css_watch::WATCH_CSS.len()
                + 16;
            let mut out = String::with_capacity(cap);
            out.push_str(ui_css::STUDIO_CSS);
            out.push('\n');
            out.push_str(ui_css_blocking::BLOCKING_CSS);
            out.push('\n');
            out.push_str(ui_css_watch::WATCH_CSS);
            out
        })
        .as_str()
}

pub fn render_app_js() -> &'static str {
    static JS_BUNDLE: OnceLock<String> = OnceLock::new();
    JS_BUNDLE
        .get_or_init(|| {
            let cap = ui_js_core::JS_CORE.len()
                + ui_js_watch_panels::JS_WATCH_PANELS.len()
                + ui_js_watch::JS_WATCH.len()
                + ui_js_plan_chars::JS_PLAN_CHARS.len()
                + ui_js_objects::JS_OBJECTS.len()
                + ui_js_blocking_stage::JS_BLOCKING_STAGE.len()
                + ui_js_blocking::JS_BLOCKING.len()
                + ui_js_first_frame::JS_FIRST_FRAME.len()
                + ui_js_bgm::JS_BGM_CANDIDATES.len()
                + ui_js_live_gpu::JS_LIVE_GPU.len()
                + ui_js_audio_video::JS_AUDIO_VIDEO.len()
                + 160;
            let mut out = String::with_capacity(cap);
            out.push_str("\"use strict\";\n");
            out.push_str(ui_js_core::JS_CORE);
            out.push('\n');
            out.push_str(ui_js_watch_panels::JS_WATCH_PANELS);
            out.push('\n');
            out.push_str(ui_js_watch::JS_WATCH);
            out.push('\n');
            out.push_str(ui_js_plan_chars::JS_PLAN_CHARS);
            out.push('\n');
            out.push_str(ui_js_objects::JS_OBJECTS);
            out.push('\n');
            out.push_str(ui_js_blocking_stage::JS_BLOCKING_STAGE);
            out.push('\n');
            out.push_str(ui_js_blocking::JS_BLOCKING);
            out.push('\n');
            out.push_str(ui_js_first_frame::JS_FIRST_FRAME);
            out.push('\n');
            out.push_str(ui_js_bgm::JS_BGM_CANDIDATES);
            out.push('\n');
            out.push_str(ui_js_live_gpu::JS_LIVE_GPU);
            out.push('\n');
            out.push_str(ui_js_audio_video::JS_AUDIO_VIDEO);
            out.push_str("\nwindow.VCUE && window.VCUE.boot && window.VCUE.boot();\n");
            out
        })
        .as_str()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn embedded_assets_include_six_tab_blocking_studio_and_endpoints() {
        let css = render_app_css();
        assert!(css.contains(".blocking-shot-strip"));
        assert!(css.contains(".stage-canvas-wrap"));
        assert!(css.contains(".blender-gallery"));
        assert!(css.contains(".gate-chip"));
        assert!(css.contains(".ff-strip"));
        assert!(css.contains(".watch-shell"));
        assert!(css.contains(".watch-wave-canvas"));
        assert!(css.contains(".watch-wave-grid"));
        assert!(css.contains(".watch-track-mute"));
        assert!(css.contains(".btn-fixed-again"));

        let js = render_app_js();
        for needle in [
            "0. Watch",
            "header.tab.watch",
            "renderWatchTab",
            "afterRenderWatchTab",
            "/api/v0/watch",
            "/api/v0/audio-stems",
            "watch-voice-audio",
            "watch-bgm-audio",
            "watch-toggle-voice-mute",
            "watch-toggle-music-mute",
            "v0.wave.db_scale",
            "/api/version",
            "/api/remarks/lico-session",
            "remarks.fixed_watch_again",
            "renderFirstFrameSection",
            "handleFirstFrameAction",
            "renderBgmCandidatesSection",
            "handleBgmCandidateAction",
            "/api/audio/bgm-candidate/import",
            "/api/audio/bgm-candidate/select",
            "/api/audio/bgm-candidates/rename",
            "export-part-select",
            "watch-part-hdr",
            "/api/shots/first-frame/import",
            "/api/shots/first-frame/select",
            "/api/shots/first-frame/approve",
            "/api/shots/first-frame/mode",
            "header.tab.objects",
            "3. Objects",
            "4. Blocking",
            "5. Audio",
            "6. Video",
            "7. Export",
            "characters.next_objects",
            "objects.next_blocking",
            "renderObjectsTab",
            "handleObjectsAction",
            "/api/v0/objects",
            "/api/v0/objects/request",
            "/api/v0/objects/update",
            "/api/v0/objects/lock",
            "/api/v0/objects/link-shot",
            "/api/v0/objects/add-ref",
            "header.tab.blocking",
            "renderBlockingTab",
            "afterRenderBlockingTab",
            "BlockingStage",
            "/api/blocking/mode",
            "/api/blocking/shot/update",
            "/api/blocking/set/upsert",
            "/api/blocking/set/delete",
            "/api/blocking/2d/add-keyframe",
            "/api/blocking/2d/remove-keyframe",
            "/api/blocking/2d/render",
            "/api/blocking/2d/import-clip",
            "/api/blocking/set-blender-bin",
            "/api/blocking/blender/render",
            "/api/blocking/blender/open",
            "/api/blocking/blender/reimport",
            "Defect Range (0-based)",
            "min=\"0\"",
        ] {
            assert!(js.contains(needle), "missing '{needle}' in embedded /app.js");
        }
    }
}
