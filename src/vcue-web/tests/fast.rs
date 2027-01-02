//! Consolidated fast integration test harness for `vcue-web`.
//!
//! Contains pure-Rust localhost HTTP API, UI asset, remarks, and pure-WAV dual-stem tests
//! (zero `ffmpeg`, `blender`, `create_gen09_sample_project`, `synthesize_shot_mp4`, or live-GPU servers).

#[allow(dead_code)]
#[path = "common/mod.rs"]
pub(crate) mod common;

#[path = "fast/v12_web_dual_stems.rs"]
mod v12_web_dual_stems;
#[path = "fast/v13_v14_v15_web.rs"]
mod v13_v14_v15_web;
#[path = "fast/v17_web_regression.rs"]
mod v17_web_regression;
#[path = "fast/v18_web_objects_api.rs"]
mod v18_web_objects_api;
#[path = "fast/v8_remarks_api.rs"]
mod v8_remarks_api;
