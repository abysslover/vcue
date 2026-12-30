//! Regression tests for V3 (take import/re-select preserves planned shot.duration_frames and
//! DraftPreview export matches actual take span) and V4 (lock-free Web Studio API responsiveness
//! + concurrent edit preservation while Blender blocking render is running).

#[cfg(unix)]
use crate::common::get_json;
#[allow(dead_code)]
use crate::common::{post_json, scratch_dir, serial_guard};
use serde_json::json;
use std::fs;
#[cfg(unix)]
use std::thread;
#[cfg(unix)]
use std::time::{Duration, Instant};
use vcue_splice::{synthesize_shot_mp4, SynthTierStyle, SynthVisualSpec};
use vcue_web::{start_web_server, WebServerConfig};

#[test]
fn v3_web_import_and_reselect_takes_preserve_planned_duration_and_export_cleanly() {
    let _guard = serial_guard();
    let ws = scratch_dir("v3_repro");
    let ext_dir = scratch_dir("v3_ext_media");

    let mp4_158 = ext_dir.join("take_158f.mp4");
    let mp4_175 = ext_dir.join("take_175f.mp4");
    let mp4_48 = ext_dir.join("shot2_48f.mp4");
    synthesize_shot_mp4(
        &mp4_158,
        &SynthVisualSpec::new(160, 90, 24, 158, 101, SynthTierStyle::Standard, "158f"),
    )
    .expect("synth 158f mp4");
    synthesize_shot_mp4(
        &mp4_175,
        &SynthVisualSpec::new(160, 90, 24, 175, 202, SynthTierStyle::Highlight, "175f"),
    )
    .expect("synth 175f mp4");
    synthesize_shot_mp4(
        &mp4_48,
        &SynthVisualSpec::new(160, 90, 24, 48, 303, SynthTierStyle::Draft, "48f"),
    )
    .expect("synth 48f mp4");

    let mut srv = start_web_server(WebServerConfig {
        workspace_dir: ws.clone(),
        port: 0,
        auto_port_fallback: true,
        lang_override: Some("en".to_string()),
        demo: false,
    })
    .expect("start web server");
    let port = srv.port();

    // Create blank project and set Shot 0 planned duration to 209f, add Shot 1 at 48f
    let (st, created) = post_json(
        port,
        "/api/project/new",
        &json!({ "parent_dir": ws.to_string_lossy(), "title": "V3 Repro Chapter" }),
    );
    assert_eq!(st, 200, "create new project failed: {created}");
    let proj_dir = std::path::PathBuf::from(
        created["state"]["workspace_dir"]
            .as_str()
            .expect("created workspace_dir"),
    );
    let (st, r) = post_json(
        port,
        "/api/shot/update",
        &json!({ "shot_idx": 0, "duration_frames": 209 }),
    );
    assert_eq!(st, 200);
    assert_eq!(r["state"]["project"]["shots"][0]["duration_frames"], 209);

    let (st, _) = post_json(
        port,
        "/api/shot/add",
        &json!({ "title": "Shot 2", "duration_frames": 48, "tier": "Standard" }),
    );
    assert_eq!(st, 200);
    let (st, _) = post_json(
        port,
        "/api/video/import",
        &json!({ "shot_idx": 1, "src_path": mp4_48.to_string_lossy() }),
    );
    assert_eq!(st, 200);

    // 1. Import 158f take onto 209f shot -> duration_frames MUST remain 209 + warning emitted
    let (st, imp1) = post_json(
        port,
        "/api/video/import",
        &json!({ "shot_idx": 0, "src_path": mp4_158.to_string_lossy() }),
    );
    assert_eq!(st, 200, "import 158f failed: {imp1}");
    assert_eq!(
        imp1["state"]["project"]["shots"][0]["duration_frames"], 209,
        "importing 158f take must NOT overwrite planned 209f duration"
    );
    let warn1 = imp1["warning"].as_str().unwrap_or("");
    assert!(
        warn1.contains("158") && warn1.contains("209"),
        "expected non-fatal duration mismatch warning, got: {imp1}"
    );
    let take_158_id = imp1["state"]["project"]["shots"][0]["selected_take_id"]
        .as_str()
        .expect("selected_take_id after 158f import")
        .to_string();

    // 2. Import 175f take onto the same 209f shot -> duration_frames MUST STILL remain 209
    let (st, imp2) = post_json(
        port,
        "/api/video/import",
        &json!({ "shot_idx": 0, "src_path": mp4_175.to_string_lossy() }),
    );
    assert_eq!(st, 200, "import 175f failed: {imp2}");
    assert_eq!(
        imp2["state"]["project"]["shots"][0]["duration_frames"], 209,
        "importing 175f take must NOT overwrite planned 209f duration"
    );
    let warn2 = imp2["warning"].as_str().unwrap_or("");
    assert!(
        warn2.contains("175") && warn2.contains("209"),
        "expected warning on 175f import, got: {imp2}"
    );

    // 3. Re-select the first (158f) take -> duration_frames MUST STILL be 209 + warning emitted
    let (st, sel) = post_json(
        port,
        "/api/video/select-take",
        &json!({ "shot_idx": 0, "take_id": take_158_id }),
    );
    assert_eq!(st, 200, "re-select 158f take failed: {sel}");
    assert_eq!(sel["state"]["project"]["shots"][0]["duration_frames"], 209);
    let warn3 = sel["warning"].as_str().unwrap_or("");
    assert!(
        warn3.contains("158") && warn3.contains("209"),
        "expected warning on re-selecting 158f take, got: {sel}"
    );

    // 4. DraftPreview export succeeds cleanly with exact probed == total == 158 + 48 = 206 frames!
    let (st, exp) = post_json(
        port,
        "/api/export/draft",
        &json!({ "out_name": "v3_repro_draft.mp4" }),
    );
    assert_eq!(st, 200, "DraftPreview export failed after take re-select: {exp}");
    assert_eq!(exp["report"]["verified_ok"], true);
    assert_eq!(exp["report"]["total_frames"], 158 + 48);
    assert_eq!(exp["report"]["probed_frames"], 158 + 48);
    assert!(proj_dir.join("exports/v3_repro_draft.mp4").is_file());

    srv.shutdown();
    let _ = fs::remove_dir_all(&ws);
    let _ = fs::remove_dir_all(&ext_dir);
}

#[cfg(unix)]
#[test]
fn v4_web_state_stays_responsive_and_preserves_edits_during_slow_blender_render() {
    use std::os::unix::fs::PermissionsExt;

    let _guard = serial_guard();
    let ws = scratch_dir("v4_lockfree");
    let bin_dir = scratch_dir("v4_fake_blender");
    let fake_blender = bin_dir.join("slow_blender");
    let started_marker = bin_dir.join("render_started.flag");

    let script = format!(
        r#"#!/bin/sh
set -eu
for a in "$@"; do
    if [ "$a" = "--version" ]; then
        echo "Blender 5.2.6"
        exit 0
    fi
done
touch "{marker}"
sleep 0.7
payload=""
prev=""
for a in "$@"; do
    if [ "$prev" = "--" ]; then
        payload="$a"
        break
    fi
    prev="$a"
done
extract() {{
    sed -n "s/.*\"$1\":\"\([^\"]*\)\".*/\1/p" "$payload"
}}
for key in blend_out viewport_out depth_out pose_out; do
    p="$(extract "$key")"
    if [ -n "$p" ]; then
        mkdir -p "$(dirname "$p")"
        printf 'FAKE_PASS_DATA' > "$p"
    fi
done
echo "VCUE_BLENDER_VERSION:5.2.6"
"#,
        marker = started_marker.display()
    );
    fs::write(&fake_blender, script).expect("write slow fake blender");
    let mut perms = fs::metadata(&fake_blender)
        .expect("stat slow fake blender")
        .permissions();
    perms.set_mode(0o755);
    fs::set_permissions(&fake_blender, perms).expect("chmod slow fake blender");

    let mut srv = start_web_server(WebServerConfig {
        workspace_dir: ws.clone(),
        port: 0,
        auto_port_fallback: true,
        lang_override: Some("en".to_string()),
        demo: false,
    })
    .expect("start web server");
    let port = srv.port();

    let (st, created) = post_json(
        port,
        "/api/project/new",
        &json!({ "parent_dir": ws.to_string_lossy(), "title": "V4 Lock-Free Chapter" }),
    );
    assert_eq!(st, 200, "create new project failed: {created}");

    let (st, cfg_res) = post_json(
        port,
        "/api/blocking/set-blender-bin",
        &json!({ "path": fake_blender.to_string_lossy() }),
    );
    assert_eq!(st, 200, "set-blender-bin failed: {cfg_res}");
    assert_eq!(cfg_res["state"]["blender"]["found"], true);

    // Launch slow headless Blender render in a background client thread
    let render_thread = thread::spawn(move || {
        post_json(port, "/api/blocking/blender/render", &json!({ "shot_idx": 0 }))
    });

    // Wait until the slow Blender process has actually started sleeping
    let wait_start = Instant::now();
    while !started_marker.exists() {
        assert!(
            wait_start.elapsed() < Duration::from_secs(5),
            "slow fake blender never reached render phase"
        );
        thread::sleep(Duration::from_millis(15));
    }

    // 1. GET /api/state MUST respond immediately (<200ms) while Blender is rendering!
    let t_state = Instant::now();
    let (st_get, state_val) = get_json(port, "/api/state");
    let state_elapsed = t_state.elapsed();
    assert_eq!(st_get, 200);
    assert_eq!(state_val["ok"], true);
    assert!(
        state_elapsed < Duration::from_millis(200),
        "GET /api/state was blocked during Blender render! took {:?}",
        state_elapsed
    );

    // 2. A concurrent edit while Blender is rendering MUST succeed immediately AND survive merge!
    let t_edit = Instant::now();
    let (st_edit, edit_val) = post_json(
        port,
        "/api/shot/update",
        &json!({ "shot_idx": 0, "title": "Edited During Render" }),
    );
    let edit_elapsed = t_edit.elapsed();
    assert_eq!(st_edit, 200, "concurrent edit failed: {edit_val}");
    assert!(
        edit_elapsed < Duration::from_millis(200),
        "concurrent shot update was blocked during Blender render! took {:?}",
        edit_elapsed
    );

    // 3. Wait for Blender render to finish and verify BOTH passes AND concurrent edit are present!
    let (st_render, render_val) = render_thread.join().expect("join render thread");
    assert_eq!(st_render, 200, "blender render failed: {render_val}");
    assert_eq!(
        render_val["state"]["project"]["shots"][0]["title"],
        "Edited During Render",
        "concurrent edit made during Blender render was lost on merge!"
    );
    let passes = &render_val["state"]["project"]["shots"][0]["blocking"]["passes"];
    assert!(
        passes["blend_file"]["path"].as_str().is_some(),
        "expected merged blend_file pass: {passes}"
    );
    assert!(
        passes["viewport_png"]["path"].as_str().is_some(),
        "expected merged viewport_png pass: {passes}"
    );
    assert!(
        passes["depth_png"]["path"].as_str().is_some(),
        "expected merged depth_png pass: {passes}"
    );
    assert!(
        passes["pose_png"]["path"].as_str().is_some(),
        "expected merged pose_png pass: {passes}"
    );

    srv.shutdown();
    let _ = fs::remove_dir_all(&ws);
    let _ = fs::remove_dir_all(&bin_dir);
}
