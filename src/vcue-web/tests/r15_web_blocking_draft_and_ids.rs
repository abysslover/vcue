//! Strict `assert!`-enforced R15 P1/P2 Web Studio regression tests:
//! 1. Backend strict `kf_path` resolution on `/api/blocking/2d/remove-keyframe` (including within
//!    the pre-poller window without calling `/api/version`, and strict HTTP 400 with zero fallback
//!    to `index` when `kf_path` is already removed).
//! 2. Backend strict `char_id` resolution + `char_op` (`patch` / `remove`) on
//!    `/api/blocking/shot/update` (strict HTTP 400 with zero fallback to `char_idx` when missing).
//! 3. Frontend `/app.js` contracts:
//!    - `pointerDown` & `handlingClick` render deferral across pointerdown..click (long-press safe).
//!    - `blockingDrafts` preservation (`data-input="blk-draft"`, `recordBlockingDraft`) across
//!      poller re-renders.
//!    - `isMediaPlayingInMain` render deferral while `<video>`/`<audio>` plays on non-Watch tabs.
//!    - `data-kf-path` and `data-char-id` DOM bindings replacing stale `data-kf-idx`/`data-char-idx`.

#[allow(dead_code)]
mod common;

use common::{post_json, scratch_dir, send_http, serial_guard};
use serde_json::json;
use std::fs;
use vcue_core::{
    add_2d_keyframe, create_gen09_sample_project, load_v4_workspace, remove_2d_keyframe,
    save_v4_workspace_pair,
};
use vcue_model::{CharacterPlacement, GuidanceMode, PosePreset, ShotBlocking};
use vcue_web::{start_web_server, WebServerConfig};

fn make_char(id: &str, label: &str) -> CharacterPlacement {
    CharacterPlacement {
        character_id: id.to_string(),
        label: label.to_string(),
        start_pose: PosePreset::Standing,
        end_pose: PosePreset::Standing,
        ..CharacterPlacement::default()
    }
}

#[test]
fn r15_web_strict_kf_path_char_id_and_js_deferral_contracts() {
    let _guard = serial_guard();
    let ws = scratch_dir("r15_web_blocking_ids");
    create_gen09_sample_project(&ws).expect("seed sample");

    let (shot_id, k2_path, k3_path) = {
        let (mut p, mut h) = load_v4_workspace(&ws).expect("load");
        let sid = p.chapter.shot_ids[0].clone();
        for name in ["k1", "k2", "k3"] {
            let src = ws.join(format!("{name}.png"));
            fs::copy(ws.join("media/candidates/keyframe_regen_to_cut.png"), &src)
                .expect("copy kf");
            add_2d_keyframe(&ws, &mut p, &mut h, 0, &src).expect("add kf");
        }
        let sh = p.shot_mut(&sid).expect("shot 0");
        let blk = sh.blocking.get_or_insert_with(ShotBlocking::default);
        blk.mode = GuidanceMode::Stage3D;
        blk.characters = vec![
            make_char("char_a", "Alpha"),
            make_char("char_b", "Beta"),
            make_char("char_c", "Gamma"),
        ];
        let k2 = blk.animatic_2d.keyframes[1].path.clone();
        let k3 = blk.animatic_2d.keyframes[2].path.clone();
        save_v4_workspace_pair(&ws, &p, &h).expect("save seeded blocking");
        (sid, k2, k3)
    };

    let mut srv = start_web_server(WebServerConfig {
        workspace_dir: ws.clone(),
        port: 0,
        auto_port_fallback: true,
        lang_override: Some("ko".to_string()),
        demo: false,
    })
    .expect("start web server");
    let port = srv.port();

    // --- 1. Verify /app.js contracts for pointerDown, blockingDrafts, video playback, and stable IDs ---
    let js_resp = send_http(port, "GET", "/app.js", &[], b"");
    assert_eq!(js_resp.status, 200);
    let js = String::from_utf8_lossy(&js_resp.body);
    assert!(
        js.contains("S.pointerDown")
            && js.contains("pointerdown")
            && js.contains("pointerup")
            && js.contains("handlingClick"),
        "app.js must defer flushPendingRender while pointer is down or click is dispatching"
    );
    assert!(
        js.contains("blockingDrafts")
            && js.contains("recordBlockingDraft")
            && js.contains("data-input=\"blk-draft\""),
        "app.js must preserve unsaved blocking tab drafts across poller re-renders"
    );
    assert!(
        js.contains("isMediaPlayingInMain")
            && js.contains("addEventListener(\"pause\"")
            && js.contains("addEventListener(\"ended\""),
        "app.js must defer non-watch re-renders while video/audio is playing"
    );
    assert!(
        js.contains("data-kf-path=\"") && js.contains("kf_path:"),
        "app.js must bind and submit stable data-kf-path / kf_path"
    );
    assert!(
        js.contains("data-char-id=\"") && js.contains("char_op:"),
        "app.js must bind and submit stable data-char-id / char_id"
    );
    assert!(
        !js.contains("data-kf-idx=\"") && !js.contains("data-char-idx=\""),
        "app.js must not emit stale data-kf-idx or data-char-idx DOM attributes"
    );

    // --- 2. Strict kf_path removal even BEFORE /api/version poll ---
    // External writer deletes k1 (index 0) on disk; server has not polled /api/version yet.
    {
        let (mut p, mut h) = load_v4_workspace(&ws).expect("ext load");
        remove_2d_keyframe(&mut p, &mut h, 0, 0).expect("ext delete k1");
        save_v4_workspace_pair(&ws, &p, &h).expect("ext save");
    }

    // Client removes k2 by stable kf_path (even with stale index=1).
    let (st_rm, r_rm) = post_json(
        port,
        "/api/blocking/2d/remove-keyframe",
        &json!({ "shot_id": shot_id, "kf_path": k2_path, "index": 1 }),
    );
    assert_eq!(st_rm, 200, "removing k2 by kf_path must succeed: {r_rm}");

    let (disk1, _) = load_v4_workspace(&ws).expect("reload after k2 rm");
    let kfs1: Vec<String> = disk1
        .shot(&shot_id)
        .unwrap()
        .blocking
        .as_ref()
        .unwrap()
        .animatic_2d
        .keyframes
        .iter()
        .map(|k| k.path.clone())
        .collect();
    assert_eq!(kfs1, vec![k3_path.clone()], "only k3 must remain after k1+k2 removal");

    // Stale retry removing already-deleted k2 (passing valid index=0 which is k3!) MUST 400 without fallback!
    let (st_rm_dup, r_rm_dup) = post_json(
        port,
        "/api/blocking/2d/remove-keyframe",
        &json!({ "shot_id": shot_id, "kf_path": k2_path, "index": 0 }),
    );
    assert_eq!(
        st_rm_dup, 400,
        "unknown kf_path MUST return 400 with zero index fallback: {r_rm_dup}"
    );
    let (disk2, _) = load_v4_workspace(&ws).expect("reload after rejected kf");
    assert_eq!(
        disk2
            .shot(&shot_id)
            .unwrap()
            .blocking
            .as_ref()
            .unwrap()
            .animatic_2d
            .keyframes
            .len(),
        1,
        "k3 MUST NOT be deleted by stale kf_path"
    );

    // --- 3. Strict char_id patch & remove even BEFORE /api/version poll ---
    // Externally delete char_a (index 0) on disk.
    {
        let (mut p, h) = load_v4_workspace(&ws).expect("ext load chars");
        p.shot_mut(&shot_id)
            .unwrap()
            .blocking
            .as_mut()
            .unwrap()
            .characters
            .remove(0);
        save_v4_workspace_pair(&ws, &p, &h).expect("ext save chars");
    }

    // Patch char_b's start_pose by stable char_id -> must update char_b, not char_c.
    let (st_patch, r_patch) = post_json(
        port,
        "/api/blocking/shot/update",
        &json!({
            "shot_id": shot_id,
            "char_id": "char_b",
            "char_op": "patch",
            "field": "start_pose",
            "value": "kneeling"
        }),
    );
    assert_eq!(st_patch, 200, "char_b patch must succeed: {r_patch}");

    let (disk3, _) = load_v4_workspace(&ws).expect("reload after char patch");
    let chars3 = &disk3.shot(&shot_id).unwrap().blocking.as_ref().unwrap().characters;
    let cids3: Vec<&str> = chars3.iter().map(|c| c.character_id.as_str()).collect();
    assert_eq!(cids3, vec!["char_b", "char_c"]);
    assert_eq!(chars3[0].start_pose, PosePreset::Kneeling);
    assert_eq!(chars3[1].start_pose, PosePreset::Standing);

    // Remove char_b by stable char_id -> only char_c remains.
    let (st_crm, r_crm) = post_json(
        port,
        "/api/blocking/shot/update",
        &json!({ "shot_id": shot_id, "char_id": "char_b", "char_op": "remove" }),
    );
    assert_eq!(st_crm, 200, "char_b remove must succeed: {r_crm}");

    // Stale remove of already-deleted char_b (with char_idx=0 pointing at char_c) MUST 400!
    let (st_crm_bad, r_crm_bad) = post_json(
        port,
        "/api/blocking/shot/update",
        &json!({ "shot_id": shot_id, "char_id": "char_b", "char_idx": 0, "char_op": "remove" }),
    );
    assert_eq!(
        st_crm_bad, 400,
        "unknown char_id MUST return 400 with zero char_idx fallback: {r_crm_bad}"
    );
    let (disk4, _) = load_v4_workspace(&ws).expect("reload after rejected char rm");
    let cids4: Vec<&str> = disk4
        .shot(&shot_id)
        .unwrap()
        .blocking
        .as_ref()
        .unwrap()
        .characters
        .iter()
        .map(|c| c.character_id.as_str())
        .collect();
    assert_eq!(cids4, vec!["char_c"], "char_c MUST NOT be removed by stale char_id");

    srv.shutdown();
    let _ = fs::remove_dir_all(&ws);
}
