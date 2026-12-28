use serde_json::{json, Value};
use std::collections::BTreeMap;
use std::io::{BufRead, BufReader, Read, Write};
use std::net::{SocketAddr, TcpListener, TcpStream};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::Duration;
use vcue_block::{
    route_camera_by_yaw, route_camera_to_canonical_views, select_character_sheet_refs,
    validate_method_allowed, AhujasidRequest, AhujasidResponse, BlenderCommand, BlenderMcpClient,
    BlenderMcpError, BlenderWireProtocol, JsonRpcRequest, JsonRpcResponse, RenderPassKind, Vec3f,
};
use vcue_model::{CanonicalAngle, CharacterAsset, ViewSheetRef};

#[derive(Default)]
struct SceneState {
    mannequins: BTreeMap<String, Value>,
    cameras: BTreeMap<String, Value>,
    sun: Option<Value>,
    commands_seen: Vec<String>,
}

struct MockBlenderServer {
    addr: SocketAddr,
    state: Arc<Mutex<SceneState>>,
    accepted: Arc<AtomicUsize>,
    stop: Arc<AtomicBool>,
    handle: Option<thread::JoinHandle<()>>,
}

impl MockBlenderServer {
    fn start(protocol: BlenderWireProtocol, chunked_no_newline: bool) -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").expect("bind loopback");
        listener.set_nonblocking(true).expect("set nonblocking");
        let addr = listener.local_addr().expect("local addr");
        let state = Arc::new(Mutex::new(SceneState::default()));
        let accepted = Arc::new(AtomicUsize::new(0));
        let stop = Arc::new(AtomicBool::new(false));

        let st = Arc::clone(&state);
        let acc = Arc::clone(&accepted);
        let sp = Arc::clone(&stop);

        let handle = thread::spawn(move || {
            while !sp.load(Ordering::Relaxed) {
                match listener.accept() {
                    Ok((stream, _)) => {
                        acc.fetch_add(1, Ordering::SeqCst);
                        let _ = stream.set_nonblocking(false);
                        let _ = stream.set_read_timeout(Some(Duration::from_secs(3)));
                        let _ = stream.set_write_timeout(Some(Duration::from_secs(3)));
                        match protocol {
                            BlenderWireProtocol::AhujasidNative => {
                                handle_native_conn(stream, &st, chunked_no_newline);
                            }
                            BlenderWireProtocol::JsonRpc2 => {
                                handle_jsonrpc_conn(stream, &st);
                            }
                        }
                    }
                    Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                        thread::sleep(Duration::from_millis(2));
                    }
                    Err(_) => break,
                }
            }
        });

        Self {
            addr,
            state,
            accepted,
            stop,
            handle: Some(handle),
        }
    }
}

impl Drop for MockBlenderServer {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        if let Some(h) = self.handle.take() {
            let _ = h.join();
        }
    }
}

fn read_json_object(stream: &mut TcpStream) -> Value {
    let mut buf = Vec::new();
    let mut tmp = [0u8; 4096];
    loop {
        let n = stream.read(&mut tmp).expect("read request");
        assert!(n > 0, "unexpected EOF reading request");
        buf.extend_from_slice(&tmp[..n]);
        match serde_json::from_slice::<Value>(&buf) {
            Ok(v) => return v,
            Err(e) if e.is_eof() => continue,
            Err(e) => panic!("invalid JSON request: {e}"),
        }
    }
}

fn dispatch_mock_command(state: &Arc<Mutex<SceneState>>, cmd_type: &str, params: &Value) -> Result<Value, String> {
    let mut s = state.lock().unwrap();
    s.commands_seen.push(cmd_type.to_string());
    match cmd_type {
        "get_addon_info" => Ok(json!({
            "name": "MCP for Blender",
            "addon_version": [2, 11],
            "protocol_version": 23,
            "blender_version": "4.2.0"
        })),
        "get_scene_info" => Ok(json!({
            "name": "BlockingScene",
            "object_count": s.mannequins.len() + s.cameras.len(),
            "objects": s.mannequins.keys().cloned().collect::<Vec<_>>(),
            "materials_count": 3
        })),
        "get_object_info" => {
            let name = params
                .get("name")
                .and_then(|v| v.as_str())
                .unwrap_or("");
            if let Some(m) = s.mannequins.get(name) {
                Ok(m.clone())
            } else {
                Err(format!("Object not found: {name}"))
            }
        }
        "get_viewport_screenshot" => Ok(json!({
            "status": "ok",
            "max_size": params.get("max_size").cloned().unwrap_or(json!(800)),
            "method": "offscreen"
        })),
        "place_mannequin" => {
            let cid = params["character_id"].as_str().unwrap_or("unknown").to_string();
            let pos = params["pos_m"].clone();
            let yaw = params["yaw_deg"].clone();
            let h = params["height_m"].as_f64().unwrap_or(1.8);
            let info = json!({
                "name": cid,
                "type": "MESH",
                "stage_id": params["stage_id"],
                "location": pos,
                "yaw_deg": yaw,
                "pose_name": params["pose_name"],
                "height_m": h,
                "world_bounding_box": [
                    [pos[0].as_f64().unwrap_or(0.0) - 0.25, pos[1].as_f64().unwrap_or(0.0), pos[2].as_f64().unwrap_or(0.0) - 0.20],
                    [pos[0].as_f64().unwrap_or(0.0) + 0.25, pos[1].as_f64().unwrap_or(0.0) + h, pos[2].as_f64().unwrap_or(0.0) + 0.20]
                ]
            });
            s.mannequins.insert(cid.clone(), info.clone());
            Ok(json!({"placed": cid, "object": info}))
        }
        "set_camera" => {
            let cam_id = params["camera_id"].as_str().unwrap_or("cam").to_string();
            let entry = json!({
                "camera_id": cam_id,
                "pos_m": params["pos_m"],
                "target_m": params["target_m"],
                "focal_mm": params["focal_mm"],
                "width": params["width"],
                "height": params["height"]
            });
            s.cameras.insert(cam_id, entry.clone());
            Ok(entry)
        }
        "set_sun" => {
            let entry = json!({
                "azimuth_deg": params["azimuth_deg"],
                "elevation_deg": params["elevation_deg"]
            });
            s.sun = Some(entry.clone());
            Ok(entry)
        }
        "query_object_bounds" => {
            let mut bounds = serde_json::Map::new();
            if let Some(ids) = params.get("object_ids").and_then(|v| v.as_array()) {
                for id in ids.iter().filter_map(|v| v.as_str()) {
                    if let Some(obj) = s.mannequins.get(id) {
                        bounds.insert(id.to_string(), obj["world_bounding_box"].clone());
                    }
                }
            }
            Ok(json!({ "bounds": bounds }))
        }
        "render_blocking_pass" => {
            let shot = params["shot_id"].as_str().unwrap_or("shot");
            let out_dir = params["out_dir"].as_str().unwrap_or("out");
            let passes = params["passes"]
                .as_array()
                .cloned()
                .unwrap_or_default()
                .into_iter()
                .map(|p| {
                    let name = p.as_str().unwrap_or("pass");
                    json!({
                        "pass": name,
                        "path": format!("{out_dir}/{shot}_{name}.png")
                    })
                })
                .collect::<Vec<_>>();
            Ok(json!({
                "shot_id": shot,
                "cameras_available": s.cameras.keys().cloned().collect::<Vec<_>>(),
                "outputs": passes
            }))
        }
        other => Err(format!("Unknown command type: {other}")),
    }
}

fn handle_native_conn(
    mut stream: TcpStream,
    state: &Arc<Mutex<SceneState>>,
    chunked_no_newline: bool,
) {
    let raw = read_json_object(&mut stream);
    let req: AhujasidRequest = serde_json::from_value(raw).expect("valid AhujasidRequest");
    let resp = match dispatch_mock_command(state, &req.command_type, &req.params) {
        Ok(res) => AhujasidResponse {
            status: "success".to_string(),
            result: Some(res),
            message: None,
        },
        Err(msg) => AhujasidResponse {
            status: "error".to_string(),
            result: None,
            message: Some(msg),
        },
    };
    let bytes = serde_json::to_vec(&resp).expect("serialize response");
    assert!(!bytes.ends_with(b"\n"), "native wire response has no trailing newline");
    if chunked_no_newline && bytes.len() > 16 {
        let mid1 = bytes.len() / 3;
        let mid2 = (bytes.len() * 2) / 3;
        for part in [&bytes[..mid1], &bytes[mid1..mid2], &bytes[mid2..]] {
            stream.write_all(part).expect("write chunk");
            stream.flush().expect("flush chunk");
            thread::sleep(Duration::from_millis(2));
        }
    } else {
        stream.write_all(&bytes).expect("write native response");
        stream.flush().expect("flush native response");
    }
}

fn handle_jsonrpc_conn(stream: TcpStream, state: &Arc<Mutex<SceneState>>) {
    let mut reader = BufReader::new(stream.try_clone().expect("clone stream"));
    let mut line = String::new();
    reader.read_line(&mut line).expect("read jsonrpc line");
    let req: JsonRpcRequest = serde_json::from_str(line.trim()).expect("valid JsonRpcRequest");
    let resp = match dispatch_mock_command(state, &req.method, &req.params) {
        Ok(res) => JsonRpcResponse {
            jsonrpc: "2.0".to_string(),
            id: req.id,
            result: Some(res),
            error: None,
        },
        Err(msg) => JsonRpcResponse {
            jsonrpc: "2.0".to_string(),
            id: req.id,
            result: None,
            error: Some(vcue_block::JsonRpcError {
                code: -32000,
                message: msg,
            }),
        },
    };
    let mut out = serde_json::to_string(&resp).expect("serialize jsonrpc");
    out.push('\n');
    let mut sock = stream;
    sock.write_all(out.as_bytes()).expect("write jsonrpc");
    sock.flush().expect("flush jsonrpc");
}

fn noah_asset() -> CharacterAsset {
    CharacterAsset {
        id: "chr_noah".to_string(),
        name_ko: "노아".to_string(),
        name_en: "Noah".to_string(),
        height_cm: 183.0,
        face_height_m: 0.19,
        shoulder_width_m: 0.46,
        color_rgb: [220, 200, 175],
        views: vec![
            ViewSheetRef {
                angle: CanonicalAngle::Front0,
                image_path: "library/noah/front_0.png".to_string(),
                sha256: None,
                locked: true,
            },
            ViewSheetRef {
                angle: CanonicalAngle::LeftNeg90,
                image_path: "library/noah/left_neg90.png".to_string(),
                sha256: None,
                locked: true,
            },
            ViewSheetRef {
                angle: CanonicalAngle::RightPos90,
                image_path: "library/noah/right_pos90.png".to_string(),
                sha256: None,
                locked: true,
            },
            ViewSheetRef {
                angle: CanonicalAngle::Back180,
                image_path: "library/noah/back_180.png".to_string(),
                sha256: None,
                locked: true,
            },
        ],
        stages: vec![],
        voice_profile_id: None,
        traits: vec![],
        forbid: vec![],
    }
}

fn json_vec3(v: &Value) -> [f32; 3] {
    [
        v[0].as_f64().expect("x") as f32,
        v[1].as_f64().expect("y") as f32,
        v[2].as_f64().expect("z") as f32,
    ]
}

fn run_full_blocking_workflow(client: &mut BlenderMcpClient) {
    let scene = client.call(&BlenderCommand::GetSceneInfo {}).expect("scene info");
    assert_eq!(scene["name"], "BlockingScene");

    let cast = [
        ("chr_noah", [0.0, 0.0, 0.0], 0.0_f32, "stand_steady", 1.83_f32),
        ("chr_shem", [-1.2, 0.0, 0.5], 25.0_f32, "hold_beam", 1.78_f32),
        ("chr_japheth", [1.3, 0.0, 0.4], -20.0_f32, "carry_rope", 1.80_f32),
    ];
    for (id, pos, yaw, pose, height) in cast {
        let placed = client
            .call(&BlenderCommand::PlaceMannequin {
                character_id: id.to_string(),
                stage_id: "build_stage".to_string(),
                pos_m: pos,
                yaw_deg: yaw,
                pose_name: pose.to_string(),
                height_m: height,
            })
            .expect("place mannequin");
        assert_eq!(placed["placed"], id);
    }

    let cam_specs = [
        ("cam_front_0", [0.0, 1.55, 4.0], CanonicalAngle::Front0),
        ("cam_left_neg90", [-4.0, 1.55, 0.0], CanonicalAngle::LeftNeg90),
        ("cam_right_pos90", [4.0, 1.55, 0.0], CanonicalAngle::RightPos90),
        ("cam_back_180", [0.0, 1.55, -4.0], CanonicalAngle::Back180),
    ];
    let noah = noah_asset();
    for (cam_id, cam_pos, expected_angle) in cam_specs {
        let cam_resp = client
            .call(&BlenderCommand::SetCamera {
                camera_id: cam_id.to_string(),
                pos_m: cam_pos,
                target_m: [0.0, 1.4, 0.0],
                focal_mm: 50.0,
                width: 1280,
                height: 720,
            })
            .expect("set camera");
        let returned_pos = json_vec3(&cam_resp["pos_m"]);
        let decision = route_camera_by_yaw([0.0, 0.0, 0.0], 0.0, returned_pos);
        assert_eq!(decision.primary_angle, expected_angle, "camera {cam_id}");
        assert!(decision.secondary_angle.is_none());
        assert!((decision.primary_weight - 1.0).abs() < 1e-5);
        let refs = select_character_sheet_refs(&noah, &decision);
        assert_eq!(refs.len(), 1);
        assert_eq!(refs[0].angle, expected_angle);
    }

    // Verify oblique 3/4 camera routing against bone forward vector (+Z at yaw=0)
    let oblique_front_right =
        route_camera_to_canonical_views([0.0, 0.0, 0.0], Vec3f::new(0.0, 0.0, 1.0), [2.0, 1.5, 3.0]);
    assert_eq!(oblique_front_right.primary_angle, CanonicalAngle::Front0);
    assert_eq!(oblique_front_right.secondary_angle, Some(CanonicalAngle::RightPos90));
    assert!((oblique_front_right.primary_weight + oblique_front_right.secondary_weight - 1.0).abs() < 1e-5);

    let oblique_back_left =
        route_camera_to_canonical_views([0.0, 0.0, 0.0], Vec3f::new(0.0, 0.0, 1.0), [-2.0, 1.5, -3.0]);
    assert_eq!(oblique_back_left.primary_angle, CanonicalAngle::Back180);
    assert_eq!(oblique_back_left.secondary_angle, Some(CanonicalAngle::LeftNeg90));
    assert!((oblique_back_left.primary_weight + oblique_back_left.secondary_weight - 1.0).abs() < 1e-5);

    let sun = client
        .call(&BlenderCommand::SetSun {
            azimuth_deg: 215.0,
            elevation_deg: 28.0,
        })
        .expect("set sun");
    assert_eq!(sun["azimuth_deg"], 215.0);

    let bounds = client
        .call(&BlenderCommand::QueryObjectBounds {
            object_ids: vec![
                "chr_noah".to_string(),
                "chr_shem".to_string(),
                "chr_japheth".to_string(),
            ],
        })
        .expect("query bounds");
    let bmap = bounds["bounds"].as_object().expect("bounds object");
    assert_eq!(bmap.len(), 3);
    assert!((bmap["chr_noah"][1][1].as_f64().unwrap() - 1.83).abs() < 1e-4);

    let render = client
        .call(&BlenderCommand::RenderBlockingPass {
            shot_id: "gen09_s01_c01".to_string(),
            out_dir: "blocking/s01_c01".to_string(),
            passes: vec![
                RenderPassKind::Color,
                RenderPassKind::ObjectIdMask,
                RenderPassKind::Depth,
            ],
        })
        .expect("render blocking pass");
    let outputs = render["outputs"].as_array().expect("outputs array");
    assert_eq!(outputs.len(), 3);
    assert_eq!(outputs[0]["pass"], "color");
    assert_eq!(outputs[1]["pass"], "object_id_mask");
    assert_eq!(outputs[2]["pass"], "depth");
}

#[test]
fn e2e_ahujasid_native_protocol_blocking_workflow_and_routing() {
    let srv = MockBlenderServer::start(BlenderWireProtocol::AhujasidNative, true);
    let mut client = BlenderMcpClient::new_with_protocol(
        srv.addr,
        Duration::from_secs(3),
        BlenderWireProtocol::AhujasidNative,
    )
    .expect("native client");
    assert_eq!(client.protocol(), BlenderWireProtocol::AhujasidNative);

    let addon = client.call(&BlenderCommand::GetAddonInfo {}).expect("addon info");
    assert_eq!(addon["protocol_version"], 23);

    run_full_blocking_workflow(&mut client);

    let obj = client
        .call(&BlenderCommand::GetObjectInfo {
            name: "chr_noah".to_string(),
        })
        .expect("get object info");
    assert_eq!(obj["name"], "chr_noah");

    let shot = client
        .call(&BlenderCommand::GetViewportScreenshot { max_size: 800 })
        .expect("viewport screenshot");
    assert_eq!(shot["status"], "ok");
    assert_eq!(shot["max_size"], 800);

    // Native {"status": "error", "message": "..."} propagates as BlenderMcpError::Native
    let missing_err = client
        .call(&BlenderCommand::GetObjectInfo {
            name: "chr_missing".to_string(),
        })
        .expect_err("missing object must error");
    assert!(matches!(missing_err, BlenderMcpError::Native { .. }));

    let seen = srv.state.lock().unwrap().commands_seen.clone();
    assert!(seen.contains(&"get_addon_info".to_string()));
    assert!(seen.contains(&"get_scene_info".to_string()));
    assert!(seen.contains(&"get_object_info".to_string()));
    assert!(seen.contains(&"get_viewport_screenshot".to_string()));
    assert!(seen.contains(&"place_mannequin".to_string()));
    assert!(seen.contains(&"set_camera".to_string()));
    assert!(seen.contains(&"set_sun".to_string()));
    assert!(seen.contains(&"query_object_bounds".to_string()));
    assert!(seen.contains(&"render_blocking_pass".to_string()));
}

#[test]
fn e2e_jsonrpc2_protocol_blocking_workflow_and_routing() {
    let srv = MockBlenderServer::start(BlenderWireProtocol::JsonRpc2, false);
    let mut client = BlenderMcpClient::new(srv.addr, Duration::from_secs(3)).expect("jsonrpc client");
    assert_eq!(client.protocol(), BlenderWireProtocol::JsonRpc2);
    run_full_blocking_workflow(&mut client);
}

#[test]
fn security_guards_reject_raw_exec_before_socket_and_non_loopback() {
    let srv = MockBlenderServer::start(BlenderWireProtocol::AhujasidNative, false);
    let mut client = BlenderMcpClient::new(srv.addr, Duration::from_secs(2))
        .expect("client")
        .with_protocol(BlenderWireProtocol::AhujasidNative);

    for bad in [
        "execute_blender_code",
        "execute_code",
        "exec",
        "eval",
        "run_python",
        "run_script",
        "shell",
        "unknown_custom_tool",
    ] {
        assert!(matches!(
            validate_method_allowed(bad),
            Err(BlenderMcpError::ForbiddenMethod(_))
        ));
        let err = client
            .call_raw(bad, json!({"code": "import os"}))
            .expect_err("forbidden method must fail");
        assert!(matches!(err, BlenderMcpError::ForbiddenMethod(_)));
    }
    assert_eq!(
        srv.accepted.load(Ordering::SeqCst),
        0,
        "client must reject forbidden methods BEFORE opening any socket"
    );

    let remote: SocketAddr = "10.0.0.42:9876".parse().unwrap();
    assert!(matches!(
        BlenderMcpClient::new_with_protocol(
            remote,
            Duration::from_secs(1),
            BlenderWireProtocol::AhujasidNative
        ),
        Err(BlenderMcpError::NonLoopbackAddress(_))
    ));
}
