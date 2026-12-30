//! Consolidated fast integration test harness for `vcue-core`.
//!
//! Contains pure-Rust contract, CLI, plan-import, remarks, and lightweight mock Lico tests
//! (zero `ffmpeg`, `ffprobe`, `blender`, `export_v4_chapter`, `synthesize_shot_mp4`,
//! `create_gen09_sample_project`, or live-GPU HTTP servers).

use std::sync::{Mutex, OnceLock};

/// Shared process-wide mutex for tests that temporarily mutate environment variables
/// (`VCUE_LICO_BIN`, `LICO_SOCKET`, `XDG_RUNTIME_DIR`, `HOME`, `XDG_CONFIG_HOME`, `PATH`).
pub(crate) fn env_lock() -> &'static Mutex<()> {
    static LOCK: OnceLock<Mutex<()>> = OnceLock::new();
    LOCK.get_or_init(|| Mutex::new(()))
}

#[path = "fast/cli_honesty.rs"]
mod cli_honesty;
#[path = "fast/contract.rs"]
mod contract;
#[path = "fast/gen09_import.rs"]
mod gen09_import;
#[path = "fast/r49_lico_session_normalize_and_verify.rs"]
mod r49_lico_session_normalize_and_verify;
#[path = "fast/r50_lico_delivery_states_and_retry.rs"]
mod r50_lico_delivery_states_and_retry;
#[path = "fast/v4_plan_import_test.rs"]
mod v4_plan_import_test;
#[path = "fast/v4_r63_lico_sessions_config.rs"]
mod v4_r63_lico_sessions_config;
#[path = "fast/v8_remarks_e2e.rs"]
mod v8_remarks_e2e;
