//! Real localhost TCP end-to-end tests for `vcue-web`:
//! - Embedded UI shell (`GET /`, `/app.css`, `/app.js`) & Start Screen state
//! - Localhost `Host`/`Origin` CSRF guard & corrupt project save-block
//! - Genesis 9 v3.1 Markdown plan import (5 shots, 4 characters, 8 lines) + symlink path verbatim
//!   memory + `/api/fs/list` + `/api/project/reload-plan`
//! - Shot/Character/Line CRUD + persistent Undo/Redo + Language switch `en <-> ko` + Theme
//! - Mock Voice/BGM/Video + `/api/media/*` `206 Partial Content` Range + `403` traversal guard
//! - 4-step Repair (anchors -> splice -> blocked adopt -> seam-check + ack -> adopt -> approve)
//! - `DraftPreview` export pass + `FinalMaster` strict mock block + non-clobber external import

use serde_json::{json, Value};
use std::collections::BTreeMap;
use std::fs;
use std::io::{Read, Write};
use std::net::TcpStream;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, MutexGuard};
use std::time::{SystemTime, UNIX_EPOCH};
use vcue_audio::wav::{write_wav_file, WavAudio, WavFormat};
use vcue_gui_primitives::prefs::CONFIG_DIR_ENV;
use vcue_model::PROJECT_V4_FILENAME;
use vcue_web::{start_web_server, WebServerConfig};

static E2E_LOCK: Mutex<()> = Mutex::new(());

fn serial_guard() -> MutexGuard<'static, ()> {
    E2E_LOCK.lock().unwrap_or_else(|e| e.into_inner())
}

fn scratch_dir(tag: &str) -> PathBuf {
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    let base = std::env::var_os("TMPDIR")
        .map(PathBuf::from)
        .unwrap_or_else(std::env::temp_dir);
    let dir = base.join(format!("vcue_web_e2e_{tag}_{}_{}", std::process::id(), nanos));
    fs::create_dir_all(&dir).expect("create scratch dir");
    dir
}

struct RawResponse {
    status: u16,
    headers: BTreeMap<String, String>,
    body: Vec<u8>,
}

impl RawResponse {
    fn json(&self) -> Value {
        serde_json::from_slice(&self.body).unwrap_or_else(|e| {
            panic!(
                "invalid JSON (status {}): {e}; body={}",
                self.status,
                String::from_utf8_lossy(&self.body)
            )
        })
    }

    fn header(&self, name: &str) -> Option<&str> {
        self.headers.get(&name.to_ascii_lowercase()).map(String::as_str)
    }
}

fn send_http(
    port: u16,
    method: &str,
    target: &str,
    extra_headers: &[(&str, &str)],
    body: &[u8],
) -> RawResponse {
    let mut stream = TcpStream::connect(("127.0.0.1", port)).expect("connect localhost server");
    let has_host = extra_headers
        .iter()
        .any(|(k, _)| k.eq_ignore_ascii_case("host"));

    let mut req = format!("{method} {target} HTTP/1.1\r\n");
    if !has_host {
        req.push_str(&format!("Host: 127.0.0.1:{port}\r\n"));
    }
    for (k, v) in extra_headers {
        req.push_str(&format!("{k}: {v}\r\n"));
    }
    if !body.is_empty() {
        req.push_str(&format!("Content-Length: {}\r\n", body.len()));
    }
    req.push_str("Connection: close\r\n\r\n");

    stream.write_all(req.as_bytes()).expect("write request head");
    if !body.is_empty() {
        stream.write_all(body).expect("write request body");
    }
    stream.flush().expect("flush request");

    let mut raw = Vec::new();
    stream.read_to_end(&mut raw).expect("read response");
    let split = raw
        .windows(4)
        .position(|w| w == b"\r\n\r\n")
        .expect("response header separator");
    let head_str = std::str::from_utf8(&raw[..split]).expect("utf8 response headers");
    let mut lines = head_str.split("\r\n");
    let status_line = lines.next().expect("status line");
    let status: u16 = status_line
        .split_whitespace()
        .nth(1)
        .expect("status code")
        .parse()
        .expect("numeric status");
    let mut headers = BTreeMap::new();
    for line in lines {
        if let Some((k, v)) = line.split_once(':') {
            headers.insert(k.trim().to_ascii_lowercase(), v.trim().to_string());
        }
    }
    RawResponse {
        status,
        headers,
        body: raw[split + 4..].to_vec(),
    }
}

fn get_json(port: u16, target: &str) -> (u16, Value) {
    let r = send_http(port, "GET", target, &[], &[]);
    (r.status, r.json())
}

fn post_json(port: u16, target: &str, payload: &Value) -> (u16, Value) {
    let bytes = serde_json::to_vec(payload).expect("encode json");
    let r = send_http(
        port,
        "POST",
        target,
        &[("Content-Type", "application/json")],
        &bytes,
    );
    (r.status, r.json())
}

const GEN09_V31_PLAN: &str = r#"# EP. Genesis Chapter 9 — Rainbow Covenant in the Clouds (v3.1)

- **Target Runtime**: 3m 40s (220s) / `ACT 1 ~ ACT 5`

## 2. Characters

| 캐릭터 | 드라이브 정본 ID / Ref # | 로컬 SSOT / 얼굴 마스터 | 창 9장 구간별 화면 연령 아크 | Era 1 복식 | 고정 음성 |
|---|---|---|---|---|---|
| **노아 (주연)** | `chr_era1_noah` / `Ref #01` | `noah` | 33세 → 950세 | 오트밀 갈색 생삼베 겉옷 | 저음 남성 |
| **셈 (주연)** | `chr_era1_shem` / `Ref #02` | `shem` | 20대 후반 → 60대 | 크림 생삼베 겉옷 | 중저음 남성 |
| **야벳 (조연)** | `chr_era1_japheth` / `Ref #01-J` | `japheth` | 20대 후반 → 30대 | 황토색 생삼베 겉옷 | 차분한 남성 |
| **함 (조연)** | `chr_era1_ham` / `Ref #01-H` | `ham` | 20대 후반 → 30대 | 숯갈색 생삼베 겉옷 | 들뜬 남성 |
| **하나님 음성** | — / `Ref #DIV-01` | `god` (`aniconic`) | 비시각화 | — | 장엄 음성 |
| **내레이션** | — / `Ref #NAR-01` | `narrator` | — | — | 해설 |

## 3. Visual Prompts

### 핵심 4컷 영문 프롬프트

- **ACT 2 (★ CLIMAX / Rainbow Covenant)**:
  `Wide majestic shot over an ancient mountain valley after rain with a luminous full rainbow above a field-stone altar.`

- **ACT 4 (Covering Love)**:
  `Warm dusk medium shot outside a timber shelter beside hillside grapevines. Shem and Japheth walk backward carrying a coarse hemp cloak.`

## 4. ACT 기반 타임라인

| ACT / 타임라인 | 원문 절 | 씬 구성 및 연출 | 외모 단계 | BGM |
|---|---|---|---|---|
| **ACT 1. New Earth Blessing** (`0:00~0:45`, 45초) | 창 9:1–7 | 제단 옆 푸른 대지와 경건히 서 있는 노아와 셈 | 노아 33세 | 잔잔한 현악 |
| **ACT 2. ★ CLIMAX — Rainbow Covenant** (`0:45~1:45`, 60초) | 창 9:8–17 | 먹구름 뒤 BGM 정적, 하나님 직접 음성과 거대한 무지개 | 노아 33세 | 정적 후 절정 |
| **ACT 3. Vineyard and Vulnerability** (`1:45~2:20`, 35초) | 창 9:18–22 | 포도덩굴을 가꾸는 노아, 토기 술잔과 그림자, 밖으로 나온 함 | 노아 33세 | 저음 현악 |
| **ACT 4. Walking Backward in Love** (`2:20~3:05`, 45초) | 창 9:23 | 마직 겉옷을 메고 얼굴을 돌린 채 뒷걸음질치는 셈과 야벳 | 셈/야벳 30대 | 따뜻한 화음 |
| **ACT 5. Blessing and Twilight at 950** (`3:05~3:40`, 35초) | 창 9:24–29 | 깨어난 노아의 선포와 축복, 350년 후 950세 임종과 황혼 | 백발 | 여운 |

## 5. 발화 구분 대본

### ACT 1 (`0:00~0:45`)
**[하나님 직접 음성 / Ref #DIV-01]**
- **KR**: "생육하고 번성하여 땅에 충만하라."
- **EN (WEB)**: "Be fruitful, and multiply, and replenish the earth."

### ACT 2 — ★ CLIMAX (`0:45~1:45`)
**[하나님 직접 음성 / Ref #DIV-01]**
- **KR**: "내가 내 무지개를 구름 속에 두었나니, 이것이 나의 세상과의 언약의 증거니라."
- **EN (WEB)**: "I have set my rainbow in the cloud, and it will be a sign of a covenant."

**[인물 대화]**
- **노아 (`Ref #01`, 33세)**: "셈아, 저 구름 사이의 무지개를 잊지 말아라."
  - **EN (WEB)**: "Shem, never forget that rainbow in the clouds."

### ACT 3 (`1:45~2:20`)
**[내레이션 / Ref #NAR-01]**
- **KR**: "노아가 농업을 시작하여 포도나무를 심었더니..."
- **EN (WEB)**: "Noah began to be a farmer, and planted a vineyard."

### ACT 4 (`2:20~3:05`)
**[인물 대화]**
- **셈 (`Ref #02`, 30대)**: "야벳, 이 옷을 함께 드세."
  - **EN (WEB)**: "Japheth, lift this garment with me."
- **야벳 (`Ref #01-J`, 30대)**: "얼굴을 돌리고 뒷걸음으로 들어갑시다."
  - **EN (WEB)**: "Let us turn our faces away and walk backward."

### ACT 5 (`3:05~3:40`)
**[노아 선포 (`Ref #01`)]**
- **KR**: "셈의 하나님 여호와를 찬송하리로다."
- **EN (WEB)**: "Blessed be Yahweh, the God of Shem."

**[내레이션 / Ref #NAR-01]**
- **KR**: "홍수 후에 노아가 삼백 오십년을 지내었고 향년이 구백 오십세에 죽었더라."
- **EN (WEB)**: "Noah lived three hundred fifty years after the flood."
"#;

#[test]
fn web_api_start_screen_plan_import_crud_undo_lang_and_security() {
    let _g = serial_guard();
    let ws = scratch_dir("crud_ws");
    let cfg_dir = scratch_dir("crud_cfg");
    std::env::set_var(CONFIG_DIR_ENV, &cfg_dir);

    let mut srv = start_web_server(WebServerConfig {
        workspace_dir: ws.clone(),
        port: 0,
        auto_port_fallback: true,
        lang_override: Some("en".to_string()),
        demo: false,
    })
    .expect("start web server");
    let port = srv.port();

    // 1. Static embedded UI shell
    let html = send_http(port, "GET", "/", &[], &[]);
    assert_eq!(html.status, 200);
    assert!(html
        .header("content-type")
        .unwrap_or("")
        .starts_with("text/html"));
    let css = send_http(port, "GET", "/app.css", &[], &[]);
    assert_eq!(css.status, 200);
    assert!(css
        .header("content-type")
        .unwrap_or("")
        .starts_with("text/css"));
    let js = send_http(port, "GET", "/app.js", &[], &[]);
    assert_eq!(js.status, 200);
    assert!(js
        .header("content-type")
        .unwrap_or("")
        .starts_with("application/javascript"));

    // 2. Host & Origin CSRF guards
    let bad_host = send_http(port, "GET", "/api/state", &[("Host", "evil.example:80")], &[]);
    assert_eq!(bad_host.status, 403);
    let bad_origin = send_http(
        port,
        "POST",
        "/api/theme",
        &[
            ("Origin", "http://evil.example"),
            ("Content-Type", "application/json"),
        ],
        br#"{"theme":"light"}"#,
    );
    assert_eq!(bad_origin.status, 403);

    // 3. Start Screen state on empty workspace
    let (st, state0) = get_json(port, "/api/state");
    assert_eq!(st, 200);
    assert_eq!(state0["missing_project"], true);
    assert_eq!(state0["project_loaded"], false);
    assert_eq!(state0["load_errors"].as_array().unwrap().len(), 0);
    assert_eq!(state0["lang"]["code"], "en");
    assert_eq!(state0["model_catalog_summary"]["allow_live_gpu"], false);

    // 4. Corrupt vcue_project.json blocks save and reports honest load_errors
    let corrupt_dir = scratch_dir("corrupt_proj");
    fs::write(corrupt_dir.join(PROJECT_V4_FILENAME), b"{ broken json").unwrap();
    let (st, open_corrupt) = post_json(
        port,
        "/api/project/open",
        &json!({ "dir": corrupt_dir.to_string_lossy() }),
    );
    assert_eq!(st, 200);
    assert_eq!(open_corrupt["state"]["project_loaded"], false);
    assert_eq!(open_corrupt["state"]["missing_project"], false);
    assert!(!open_corrupt["state"]["load_errors"]
        .as_array()
        .unwrap()
        .is_empty());
    let (st_add_err, _) = post_json(port, "/api/shot/add", &json!({ "title": "Blocked" }));
    assert_eq!(st_add_err, 400);

    // Switch back to empty workspace before importing plan
    let (st, _) = post_json(
        port,
        "/api/project/open",
        &json!({ "dir": ws.to_string_lossy() }),
    );
    assert_eq!(st, 200);

    // 5. Genesis 9 v3.1 import through a symlinked mount dir (verifying verbatim path memory)
    let real_plans = scratch_dir("real_plans");
    let plan_file = real_plans.join("genesis_ch09_v31.md");
    fs::write(&plan_file, GEN09_V31_PLAN).unwrap();
    let link_mount = scratch_dir("sym_mount").join("cloud_drive_link");
    #[cfg(unix)]
    std::os::unix::fs::symlink(&real_plans, &link_mount).expect("create symlink");
    let verbatim_plan_path = if link_mount.exists() {
        link_mount.join("genesis_ch09_v31.md")
    } else {
        plan_file.clone()
    };
    let verbatim_str = verbatim_plan_path.to_string_lossy().to_string();

    let (st, imp_resp) = post_json(
        port,
        "/api/project/import-plan",
        &json!({ "plan_path": verbatim_str }),
    );
    assert_eq!(st, 200, "import-plan failed: {imp_resp}");
    assert_eq!(imp_resp["ok"], true);
    let imp_state = &imp_resp["state"];
    assert_eq!(imp_state["project_loaded"], true);
    assert_eq!(imp_state["missing_project"], false);
    assert_eq!(imp_state["project"]["shots"].as_array().unwrap().len(), 5);
    assert_eq!(imp_state["project"]["sheets"].as_array().unwrap().len(), 4);
    assert_eq!(imp_state["project"]["lines"].as_array().unwrap().len(), 8);
    assert_eq!(imp_state["source_plan_path"], verbatim_str);
    assert_eq!(imp_state["prefs"]["last_plan_path"], verbatim_str);
    assert_eq!(
        imp_state["prefs"]["last_plan_dir"],
        verbatim_plan_path.parent().unwrap().to_string_lossy().as_ref()
    );
    assert!(imp_state["prefs"]["recent_plans"]
        .as_array()
        .unwrap()
        .iter()
        .any(|v| v.as_str() == Some(verbatim_str.as_str())));

    // /api/fs/list?kind=plan should start at last_plan_dir verbatim and show the .md file
    let (st, fs_list) = get_json(port, "/api/fs/list?kind=plan");
    assert_eq!(st, 200);
    assert_eq!(
        fs_list["current_dir"],
        verbatim_plan_path.parent().unwrap().to_string_lossy().as_ref()
    );
    assert!(fs_list["files"]
        .as_array()
        .unwrap()
        .iter()
        .any(|f| f["name"] == "genesis_ch09_v31.md"));

    // 6. Shot CRUD + Undo / Redo
    let (st, r) = post_json(
        port,
        "/api/shot/add",
        &json!({ "title": "Epilogue Shot", "duration_frames": 96, "tier": "Highlight", "notes": "Sunset pan" }),
    );
    assert_eq!(st, 200);
    assert_eq!(r["state"]["project"]["shots"].as_array().unwrap().len(), 6);
    assert!(r["state"]["undo_count"].as_u64().unwrap() >= 1);

    let (st, r) = post_json(
        port,
        "/api/shot/update",
        &json!({ "shot_idx": 5, "title": "Epilogue Updated", "duration_frames": 72, "target_tier": "Draft" }),
    );
    assert_eq!(st, 200);
    assert_eq!(r["state"]["project"]["shots"][5]["title"], "Epilogue Updated");
    assert_eq!(r["state"]["project"]["shots"][5]["duration_frames"], 72);

    let (st, r) = post_json(port, "/api/shot/move", &json!({ "from_idx": 5, "to_idx": 0 }));
    assert_eq!(st, 200);
    assert_eq!(r["state"]["project"]["shots"][0]["title"], "Epilogue Updated");

    let (st, r) = post_json(port, "/api/undo", &json!({}));
    assert_eq!(st, 200);
    assert_eq!(r["state"]["project"]["shots"][5]["title"], "Epilogue Updated");
    assert_eq!(r["state"]["redo_count"], 1);

    let (st, r) = post_json(port, "/api/redo", &json!({}));
    assert_eq!(st, 200);
    assert_eq!(r["state"]["project"]["shots"][0]["title"], "Epilogue Updated");

    let (st, r) = post_json(port, "/api/shot/delete", &json!({ "shot_idx": 0 }));
    assert_eq!(st, 200);
    assert_eq!(r["state"]["project"]["shots"].as_array().unwrap().len(), 5);

    // 7. Character & Line CRUD
    let (st, r) = post_json(
        port,
        "/api/character/add",
        &json!({ "name": "Dove", "notes": "White olive-branch dove" }),
    );
    assert_eq!(st, 200);
    assert_eq!(r["state"]["project"]["sheets"].as_array().unwrap().len(), 5);

    let (st, r) = post_json(
        port,
        "/api/character/update",
        &json!({ "sheet_idx": 4, "name": "White Dove", "notes": "Olive leaf" }),
    );
    assert_eq!(st, 200);
    assert_eq!(r["state"]["project"]["sheets"][4]["character_id"], "White Dove");

    let (st, r) = post_json(
        port,
        "/api/line/add",
        &json!({ "speaker": "Noah", "text": "Peace returns.", "assign_shot_idx": 0 }),
    );
    assert_eq!(st, 200);
    assert_eq!(r["state"]["project"]["lines"].as_array().unwrap().len(), 9);

    let (st, r) = post_json(
        port,
        "/api/line/offset",
        &json!({ "shot_idx": 0, "line_idx": 8, "offset_frames": 30 }),
    );
    assert_eq!(st, 200);
    assert_eq!(r["ok"], true);

    let (st, r) = post_json(
        port,
        "/api/line/assign",
        &json!({ "shot_idx": 0, "line_idx": 8, "assign": false }),
    );
    assert_eq!(st, 200);
    assert!(!r["state"]["unassigned_line_ids"].as_array().unwrap().is_empty());

    let (st, r) = post_json(port, "/api/line/delete", &json!({ "line_idx": 8 }));
    assert_eq!(st, 200);
    assert_eq!(r["state"]["project"]["lines"].as_array().unwrap().len(), 8);

    // 8. Language switch en <-> ko & Theme switch
    let (st, r_ko) = post_json(port, "/api/lang", &json!({ "code": "ko" }));
    assert_eq!(st, 200);
    assert_eq!(r_ko["state"]["lang"]["code"], "ko");
    assert_eq!(r_ko["state"]["lang"]["label"], "한국어");

    let (st, r_en) = post_json(port, "/api/lang", &json!({ "code": "en" }));
    assert_eq!(st, 200);
    assert_eq!(r_en["state"]["lang"]["code"], "en");
    // Localized impact reasons in English mode must not leak raw Korean prefixes
    for reason in r_en["state"]["change_impact"]["reasons"].as_array().unwrap() {
        let s = reason.as_str().unwrap_or("");
        assert!(
            !s.starts_with("대사 음성 누락:"),
            "English mode leaked raw Korean impact reason: {s}"
        );
    }

    let (st, r_theme) = post_json(port, "/api/theme", &json!({ "theme": "light" }));
    assert_eq!(st, 200);
    assert_eq!(r_theme["state"]["theme"], "light");

    // 9. Reload plan with Undo
    let (st, r_reload) = post_json(port, "/api/project/reload-plan", &json!({}));
    assert_eq!(st, 200);
    assert_eq!(r_reload["state"]["project"]["shots"].as_array().unwrap().len(), 5);

    srv.shutdown();
}

#[test]
fn web_api_media_range_guard_repair_and_export_gates() {
    let _g = serial_guard();
    let ws = scratch_dir("media_ws");
    let cfg_dir = scratch_dir("media_cfg");
    std::env::set_var(CONFIG_DIR_ENV, &cfg_dir);

    let mut srv = start_web_server(WebServerConfig {
        workspace_dir: ws.clone(),
        port: 0,
        auto_port_fallback: true,
        lang_override: Some("en".to_string()),
        demo: false,
    })
    .expect("start web server");
    let port = srv.port();

    // Create a clean blank project (1 shot, 1 line) and trim shot to 72 frames for fast ffmpeg E2E
    let (st, created) = post_json(
        port,
        "/api/project/new",
        &json!({ "title": "Repair & Export E2E" }),
    );
    assert_eq!(st, 200);
    let proj_dir = PathBuf::from(created["state"]["workspace_dir"].as_str().unwrap());

    let (st, _) = post_json(
        port,
        "/api/shot/update",
        &json!({ "shot_idx": 0, "duration_frames": 72, "target_tier": "Draft" }),
    );
    assert_eq!(st, 200);

    // Non-clobber external WAV import: two different files with same basename `voice.wav`
    let ext1 = scratch_dir("ext_wav1").join("voice.wav");
    let ext2 = scratch_dir("ext_wav2").join("voice.wav");
    write_test_wav(&ext1, 440.0);
    write_test_wav(&ext2, 660.0);

    let (st, r1) = post_json(
        port,
        "/api/line/import-wav",
        &json!({ "line_idx": 0, "src_path": ext1.to_string_lossy() }),
    );
    assert_eq!(st, 200, "import wav 1 failed: {r1}");
    let path1 = r1["state"]["project"]["lines"][0]["audio"]["path"]
        .as_str()
        .unwrap()
        .to_string();
    assert_eq!(path1, "audio/voice.wav");

    let (st, r2) = post_json(
        port,
        "/api/line/import-wav",
        &json!({ "line_idx": 0, "src_path": ext2.to_string_lossy() }),
    );
    assert_eq!(st, 200, "import wav 2 failed: {r2}");
    let path2 = r2["state"]["project"]["lines"][0]["audio"]["path"]
        .as_str()
        .unwrap()
        .to_string();
    assert_ne!(path1, path2, "second import must allocate unique _imp_ name");
    assert!(path2.contains("_imp_"));
    assert!(proj_dir.join(&path1).is_file(), "original imported file must remain intact");

    // Generate Mock Voice, Mock BGM, and Mock Shot Video
    let (st, r_voice) = post_json(port, "/api/line/mock-voice", &json!({ "line_idx": 0 }));
    assert_eq!(st, 200, "mock-voice failed: {r_voice}");

    let (st, r_bgm) = post_json(port, "/api/bgm/mock", &json!({}));
    assert_eq!(st, 200, "bgm mock failed: {r_bgm}");

    let (st, r_vid) = post_json(port, "/api/video/mock-shot", &json!({ "shot_idx": 0 }));
    assert_eq!(st, 200, "mock-shot failed: {r_vid}");
    let take_rel = r_vid["state"]["project"]["takes"][0]["video"]["path"]
        .as_str()
        .unwrap()
        .to_string();
    let take_abs = proj_dir.join(&take_rel);
    assert!(take_abs.is_file());
    let disk_bytes = fs::read(&take_abs).unwrap();
    assert!(disk_bytes.len() > 128);

    // /api/media/* 200 + 206 Partial Content Range streaming
    let full = send_http(port, "GET", &format!("/api/media/{take_rel}"), &[], &[]);
    assert_eq!(full.status, 200);
    assert_eq!(full.header("content-type"), Some("video/mp4"));
    assert_eq!(full.header("accept-ranges"), Some("bytes"));
    assert_eq!(full.body.len(), disk_bytes.len());

    let partial = send_http(
        port,
        "GET",
        &format!("/api/media/{take_rel}"),
        &[("Range", "bytes=0-63")],
        &[],
    );
    assert_eq!(partial.status, 206);
    assert_eq!(
        partial.header("content-range"),
        Some(format!("bytes 0-63/{}", disk_bytes.len()).as_str())
    );
    assert_eq!(partial.body.as_slice(), &disk_bytes[..64]);

    // /api/media/* strict 403 traversal guard
    let trav1 = send_http(port, "GET", "/api/media/../vcue_project.json", &[], &[]);
    assert_eq!(trav1.status, 403);
    let trav2 = send_http(port, "GET", "/api/media/%2e%2e/%2e%2e/etc/passwd", &[], &[]);
    assert_eq!(trav2.status, 403);

    // 4-step Frame-Anchored Repair flow
    let (st, r_anc) = post_json(
        port,
        "/api/repair/anchors",
        &json!({ "shot_idx": 0, "defect_start": 24, "defect_end": 44 }),
    );
    assert_eq!(st, 200, "repair/anchors failed: {r_anc}");
    let before_list = r_anc["anchors"]["before"].as_array().unwrap();
    let after_list = r_anc["anchors"]["after"].as_array().unwrap();
    assert!(!before_list.is_empty());
    assert!(!after_list.is_empty());
    let anc_url = before_list[0]["url"].as_str().unwrap();
    let anc_png = send_http(port, "GET", anc_url, &[], &[]);
    assert_eq!(anc_png.status, 200);
    assert_eq!(anc_png.header("content-type"), Some("image/png"));

    let before_anchor = r_anc["anchors"]["recommended_before"]
        .as_u64()
        .unwrap_or(18);
    let after_anchor = r_anc["anchors"]["recommended_after"]
        .as_u64()
        .unwrap_or(50);

    let (st, r_spl) = post_json(
        port,
        "/api/repair/splice",
        &json!({
            "shot_idx": 0,
            "defect_start": 24,
            "defect_end": 44,
            "before_anchor": before_anchor,
            "after_anchor": after_anchor,
            "keep_after": true,
            "instruction": "Fix hand tremor",
            "mock_bridge": true
        }),
    );
    assert_eq!(st, 200, "repair/splice failed: {r_spl}");
    let repair_id = r_spl["report"]["repair_id"].as_str().unwrap().to_string();
    let cand_take_id = r_spl["report"]["candidate_take_id"]
        .as_str()
        .unwrap()
        .to_string();

    // Adopt MUST be blocked before seam review!
    let (st_blocked, _) = post_json(
        port,
        "/api/repair/adopt",
        &json!({ "shot_idx": 0, "repair_id": repair_id, "take_id": cand_take_id }),
    );
    assert_eq!(st_blocked, 400, "adopt must be blocked before seam review");

    // Review before & after seams + acknowledge warning if seam failed
    let (st, _) = post_json(
        port,
        "/api/repair/seam-check",
        &json!({ "repair_id": repair_id, "take_id": cand_take_id, "which": "before" }),
    );
    assert_eq!(st, 200);
    let (st, _) = post_json(
        port,
        "/api/repair/seam-check",
        &json!({ "repair_id": repair_id, "take_id": cand_take_id, "which": "after" }),
    );
    assert_eq!(st, 200);
    let (st, _) = post_json(
        port,
        "/api/repair/ack-warning",
        &json!({ "repair_id": repair_id, "take_id": cand_take_id }),
    );
    assert_eq!(st, 200);

    let (st, r_adopt) = post_json(
        port,
        "/api/repair/adopt",
        &json!({ "shot_idx": 0, "repair_id": repair_id, "take_id": cand_take_id }),
    );
    assert_eq!(st, 200, "adopt after seam-check+ack failed: {r_adopt}");
    assert_eq!(
        r_adopt["state"]["project"]["shots"][0]["selected_take_id"],
        cand_take_id
    );

    let (st, r_app) = post_json(port, "/api/video/approve", &json!({ "shot_idx": 0 }));
    assert_eq!(st, 200);
    assert_eq!(
        r_app["state"]["project"]["shots"][0]["approved_take_id"],
        cand_take_id
    );

    // DraftPreview export MUST pass and produce streamable MP4
    let (st, r_draft) = post_json(port, "/api/export/draft", &json!({}));
    assert_eq!(st, 200, "DraftPreview export failed: {r_draft}");
    assert_eq!(r_draft["report"]["verified_ok"], true);
    let draft_url = r_draft["media_url"].as_str().unwrap();
    let draft_head = send_http(port, "HEAD", draft_url, &[], &[]);
    assert_eq!(draft_head.status, 200);
    assert_eq!(draft_head.header("content-type"), Some("video/mp4"));

    // FinalMaster export MUST be strictly blocked due to mock takes/voice/BGM
    let (st_final, r_final) = post_json(port, "/api/export/final", &json!({}));
    assert_eq!(st_final, 400, "FinalMaster must block mock assets: {r_final}");
    assert_eq!(r_final["ok"], false);

    // Immutable repair protection: splicing a different defect range forks a new Repair
    let (st, r_fork) = post_json(
        port,
        "/api/repair/splice",
        &json!({
            "shot_idx": 0,
            "defect_start": 20,
            "defect_end": 42,
            "before_anchor": 14,
            "after_anchor": 48,
            "keep_after": true,
            "instruction": "Forked repair range",
            "mock_bridge": true
        }),
    );
    assert_eq!(st, 200, "forked repair/splice failed: {r_fork}");
    let forked_repair_id = r_fork["report"]["repair_id"].as_str().unwrap();
    assert_ne!(forked_repair_id, repair_id, "immutable repair must fork on range change");
    assert_eq!(r_fork["state"]["project"]["repairs"].as_array().unwrap().len(), 2);

    // Demo mode + mock sheet + batch-tier + select-take coverage
    let (st, r_demo) = post_json(port, "/api/project/demo", &json!({}));
    assert_eq!(st, 200);
    assert_eq!(r_demo["state"]["is_demo"], true);
    let (st, r_sh) = post_json(port, "/api/character/mock-sheet", &json!({ "sheet_idx": 0 }));
    assert_eq!(st, 200);
    assert!(r_sh["state"]["project"]["sheets"][0]["views"]["front"].is_object());
    let (st, r_bt) = post_json(port, "/api/video/batch-tier", &json!({ "tier": "Draft" }));
    assert_eq!(st, 200);
    let first_take = r_bt["state"]["project"]["takes"][0]["id"].as_str().unwrap().to_string();
    let (st, _) = post_json(
        port,
        "/api/video/select-take",
        &json!({ "shot_idx": 0, "take_id": first_take }),
    );
    assert_eq!(st, 200);

    srv.shutdown();
}

#[test]
fn web_ui_assets_and_plan_prefs_persist_across_server_restart() {
    let _g = serial_guard();
    let ws = scratch_dir("restart_ws");
    let cfg_dir = scratch_dir("restart_cfg");
    std::env::set_var(CONFIG_DIR_ENV, &cfg_dir);
    let real_plans = scratch_dir("restart_plans");
    let plan_file = real_plans.join("chapter_09.md");
    fs::write(&plan_file, GEN09_V31_PLAN).unwrap();
    let sym_dir = scratch_dir("restart_sym").join("drive_mount");
    #[cfg(unix)]
    std::os::unix::fs::symlink(&real_plans, &sym_dir).expect("create symlink");
    let verbatim_plan = if sym_dir.exists() { sym_dir.join("chapter_09.md") } else { plan_file };
    let verbatim_str = verbatim_plan.to_string_lossy().to_string();
    let verbatim_dir = verbatim_plan.parent().unwrap().to_string_lossy().to_string();

    let mut srv1 = start_web_server(WebServerConfig {
        workspace_dir: ws, port: 0, auto_port_fallback: true, lang_override: None, demo: false,
    }).expect("start srv1");
    let p1 = srv1.port();
    let html = String::from_utf8(send_http(p1, "GET", "/", &[], &[]).body).unwrap();
    let css = String::from_utf8(send_http(p1, "GET", "/app.css", &[], &[]).body).unwrap();
    let js = String::from_utf8(send_http(p1, "GET", "/app.js", &[], &[]).body).unwrap();
    let fav = send_http(p1, "GET", "/favicon.ico", &[], &[]);
    assert_eq!(fav.status, 204);
    assert!(html.contains("studio-header") && html.contains("/app.js") && html.contains("rel=\"icon\""));
    assert!(css.contains(".theme-light") && css.contains(".video-shot-strip"));
    assert!(js.contains("renderPlanTab") && js.contains("renderVideoTab") && js.contains("/api/repair/seam-check"));

    let (st, imp) = post_json(p1, "/api/project/import-plan", &json!({ "plan_path": verbatim_str }));
    assert_eq!(st, 200, "import failed: {imp}");
    let created_dir = PathBuf::from(imp["state"]["workspace_dir"].as_str().unwrap());
    srv1.shutdown();

    let mut srv2 = start_web_server(WebServerConfig {
        workspace_dir: created_dir, port: 0, auto_port_fallback: true, lang_override: None, demo: false,
    }).expect("start srv2");
    let (st2, st_after) = get_json(srv2.port(), "/api/state");
    assert_eq!(st2, 200);
    assert_eq!(st_after["source_plan_path"], verbatim_str);
    assert_eq!(st_after["prefs"]["last_plan_path"], verbatim_str);
    assert_eq!(st_after["prefs"]["last_plan_dir"], verbatim_dir);
    let (st_fs, fs_res) = get_json(srv2.port(), "/api/fs/list?kind=plan");
    assert_eq!(st_fs, 200);
    assert_eq!(fs_res["current_dir"], verbatim_dir);
    srv2.shutdown();
}

fn write_test_wav(path: &Path, freq_hz: f32) {
    let sr = 48_000u32;
    let total = sr as usize; // 1.0s
    let mut samples = vec![0.0f32; total];
    for (i, s) in samples.iter_mut().enumerate() {
        let t = i as f32 / sr as f32;
        *s = (std::f32::consts::TAU * freq_hz * t).sin() * 0.3;
    }
    write_wav_file(
        path,
        &WavAudio {
            sample_rate: sr,
            channels: 1,
            samples,
        },
        WavFormat::Pcm16,
    )
    .expect("write test wav");
}
