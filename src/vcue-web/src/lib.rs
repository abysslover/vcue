//! Pure-Rust localhost HTTP server and REST/media backend for VCUE Local Web Studio UI.
//!
//! Uses only `std::net::TcpListener` with zero heavy web framework dependencies.

pub mod api_bgm;
pub mod api_blocking;
mod api_blocking_blender;
pub mod api_edit;
mod api_edit_audio;
pub mod api_keyframe;
pub mod api_live_gpu;
pub mod api_media_repair;
pub mod api_objects;
pub mod api_project;
pub mod api_remarks;
mod api_repair;
pub mod api_watch;
pub mod http;
pub mod server;
pub mod state;
mod state_helpers;
pub mod ui_assets;
mod ui_css;
mod ui_css_blocking;
mod ui_css_watch;
mod ui_js_audio_video;
mod ui_js_bgm;
mod ui_js_blocking;
mod ui_js_blocking_stage;
mod ui_js_core;
mod ui_js_first_frame;
mod ui_js_live_gpu;
mod ui_js_objects;
mod ui_js_plan_chars;
mod ui_js_watch;
mod ui_js_watch_panels;

pub use server::{start_web_server, WebServerConfig, WebServerHandle};
pub use state::{
    AnchorCandidateView, AnchorExtractionSnapshot, LineAudioMeta, WebExportSummary, WebJobView,
    WebStudioState,
};
