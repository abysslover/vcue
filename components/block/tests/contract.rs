use std::io::{BufRead, BufReader, Write};
use std::net::{SocketAddr, TcpListener};
use std::thread;
use std::time::Duration;
use vcue_block::{
    check_camera_clearance, check_ground_contact, check_passage_clearance, check_rainbow_arc,
    count_visible_hidden_volume_samples, face_height_ratio, route_camera_by_yaw,
    screen_gaze_direction, select_character_sheet_refs, validate_method_allowed, BlenderCommand,
    BlenderMcpClient, BlenderMcpError, Box3f, JsonRpcRequest, JsonRpcResponse, RenderPassKind,
    Vec3f,
};
use vcue_model::{CanonicalAngle, CharacterAsset, ViewSheetRef};

fn sample_character() -> CharacterAsset {
    CharacterAsset {
        id: "chr_test_hero".to_string(),
        name_ko: "시험인물".to_string(),
        name_en: "Hero".to_string(),
        height_cm: 183.0,
        face_height_m: 0.19,
        shoulder_width_m: 0.456,
        color_rgb: [238, 224, 200],
        views: vec![
            ViewSheetRef {
                angle: CanonicalAngle::Front0,
                image_path: "views/front_0.png".to_string(),
                sha256: None,
                locked: true,
            },
            ViewSheetRef {
                angle: CanonicalAngle::LeftNeg90,
                image_path: "views/left_neg90.png".to_string(),
                sha256: None,
                locked: true,
            },
            ViewSheetRef {
                angle: CanonicalAngle::RightPos90,
                image_path: "views/right_pos90.png".to_string(),
                sha256: None,
                locked: true,
            },
            ViewSheetRef {
                angle: CanonicalAngle::Back180,
                image_path: "views/back_180.png".to_string(),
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

#[test]
fn four_view_router_picks_cardinal_and_oblique_views() {
    let ch = sample_character();
    let origin = [0.0, 0.0, 0.0];

    // Character yaw=0 faces +Z South
    let front = route_camera_by_yaw(origin, 0.0, [0.0, 1.5, 4.0]);
    assert_eq!(front.primary_angle, CanonicalAngle::Front0);
    assert!(front.secondary_angle.is_none());
    assert!((front.primary_weight - 1.0).abs() < 1e-5);
    assert_eq!(select_character_sheet_refs(&ch, &front).len(), 1);

    let back = route_camera_by_yaw(origin, 0.0, [0.0, 1.5, -4.0]);
    assert_eq!(back.primary_angle, CanonicalAngle::Back180);
    assert!(back.secondary_angle.is_none());

    let right_pos90 = route_camera_by_yaw(origin, 0.0, [4.0, 1.5, 0.0]);
    assert_eq!(right_pos90.primary_angle, CanonicalAngle::RightPos90);
    assert!(right_pos90.secondary_angle.is_none());

    let left_neg90 = route_camera_by_yaw(origin, 0.0, [-4.0, 1.5, 0.0]);
    assert_eq!(left_neg90.primary_angle, CanonicalAngle::LeftNeg90);
    assert!(left_neg90.secondary_angle.is_none());

    // 3/4 oblique view at +35 deg blends Front0 and RightPos90
    let oblique = route_camera_by_yaw(origin, 0.0, [2.3, 1.5, 3.3]);
    assert_eq!(oblique.primary_angle, CanonicalAngle::Front0);
    assert_eq!(oblique.secondary_angle, Some(CanonicalAngle::RightPos90));
    assert!((oblique.primary_weight + oblique.secondary_weight - 1.0).abs() < 1e-5);
    let refs = select_character_sheet_refs(&ch, &oblique);
    assert_eq!(refs.len(), 2);
    assert_eq!(refs[0].image_path, "views/front_0.png");
    assert_eq!(refs[1].image_path, "views/right_pos90.png");
}

#[test]
fn blender_mcp_loopback_rpc_and_security_guards() {
    // Raw arbitrary execution methods MUST be rejected
    assert!(matches!(
        validate_method_allowed("execute_blender_code"),
        Err(BlenderMcpError::ForbiddenMethod(_))
    ));
    assert!(matches!(
        validate_method_allowed("run_python_script"),
        Err(BlenderMcpError::ForbiddenMethod(_))
    ));
    assert!(validate_method_allowed("place_mannequin").is_ok());

    // Non-loopback address MUST be refused
    let remote: SocketAddr = "192.168.1.50:9876".parse().unwrap();
    assert!(matches!(
        BlenderMcpClient::new(remote, Duration::from_secs(1)),
        Err(BlenderMcpError::NonLoopbackAddress(_))
    ));

    // Loopback TCP JSON-RPC 2.0 round-trip against ephemeral in-process mock server
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = listener.local_addr().unwrap();
    let server = thread::spawn(move || {
        for _ in 0..2 {
            let (mut sock, _) = listener.accept().unwrap();
            let mut reader = BufReader::new(sock.try_clone().unwrap());
            let mut line = String::new();
            reader.read_line(&mut line).unwrap();
            let req: JsonRpcRequest = serde_json::from_str(line.trim()).unwrap();
            let resp = JsonRpcResponse {
                jsonrpc: "2.0".to_string(),
                id: req.id,
                result: Some(serde_json::json!({
                    "ok": true,
                    "echo_method": req.method,
                    "params": req.params,
                })),
                error: None,
            };
            let mut out = serde_json::to_string(&resp).unwrap();
            out.push('\n');
            sock.write_all(out.as_bytes()).unwrap();
        }
    });

    let mut client = BlenderMcpClient::new(addr, Duration::from_secs(2)).unwrap();
    let r1 = client
        .call(&BlenderCommand::PlaceMannequin {
            character_id: "chr_test_hero".to_string(),
            stage_id: "30s".to_string(),
            pos_m: [-0.35, 0.0, 2.5],
            yaw_deg: 0.0,
            pose_name: "walk_back".to_string(),
            height_m: 1.83,
        })
        .unwrap();
    assert_eq!(r1["ok"], true);
    assert_eq!(r1["echo_method"], "place_mannequin");

    let r2 = client
        .call(&BlenderCommand::RenderBlockingPass {
            shot_id: "shot_01".to_string(),
            out_dir: "out".to_string(),
            passes: vec![RenderPassKind::Color, RenderPassKind::ObjectIdMask],
        })
        .unwrap();
    assert_eq!(r2["echo_method"], "render_blocking_pass");
    server.join().unwrap();
}

#[test]
fn cpu_fallback_geometric_blocking_checks() {
    // Face height ratio: 85mm, 0.19m at 2.2m => 30.6% >= 25%
    let ratio = face_height_ratio(85.0, 0.19, 2.2);
    assert!(ratio > 0.30);

    // Passage clearance: 0.8x1.2m door FAILS, 1.6x1.8m door PASSES
    assert!(!check_passage_clearance(1.156, 1.70, 0.8, 1.2).0);
    assert!(check_passage_clearance(1.156, 1.70, 1.6, 1.8).0);

    // Ground contact & camera clearance
    assert!(check_ground_contact(0.015, 0.0));
    assert!(!check_ground_contact(0.05, 0.0));
    let wall = Box3f {
        min: [-2.5, 0.0, -0.1],
        max: [-0.8, 2.2, 0.1],
    };
    assert!(check_camera_clearance([0.0, 1.5, 3.0], 0.0, &[wall]).0);
    assert!(!check_camera_clearance([-1.5, 1.0, 0.15], 0.0, &[wall]).0);

    // Hidden volume behind south-west wall: front 85mm sees 0, east oblique 35mm sees > 0
    let hv = Box3f {
        min: [-2.3, 0.0, -2.3],
        max: [-1.4, 1.0, -0.4],
    };
    let vis_ok = count_visible_hidden_volume_samples(
        [0.0, 1.55, 6.5],
        [0.0, 1.5, 0.0],
        85.0,
        1.75,
        &hv,
        &[wall],
    );
    assert_eq!(vis_ok, 0);
    let vis_bad = count_visible_hidden_volume_samples(
        [3.0, 1.5, 2.0],
        [-1.0, 0.6, -1.0],
        35.0,
        1.75,
        &hv,
        &[wall],
    );
    assert!(vis_bad > 0);

    // Screen-space gaze direction: camera at South looking North -> +X is screen right
    assert_eq!(
        screen_gaze_direction(Vec3f::new(1.0, 0.0, 0.2), [0.0, 1.5, 3.2], [0.0, 1.5, 1.0]),
        "right"
    );

    // Rainbow projection: 24mm +8 deg passes, 28mm 0 deg fails
    let (ok_24, arc_24, top_24) = check_rainbow_arc(270.0, 20.0, [0.0, 1.5, 0.0], [20.0, 4.31, 0.0], 24.0, 1.75, false);
    assert!(ok_24 && arc_24 > 0.95 && top_24.unwrap() >= 0.20);
    let (ok_28, _, _) = check_rainbow_arc(270.0, 20.0, [0.0, 1.5, 0.0], [20.0, 1.5, 0.0], 28.0, 1.75, false);
    assert!(!ok_28);
}
