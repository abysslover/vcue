use crate::base_temp_dir;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use vcue_core::commands::run_cli_outcome;
use vcue_core::{
    create_blank_v4_project, resolve_shot_object_refs, resolve_shot_still_images_with_objects,
};
use vcue_model::{sha256_bytes, ProjectHistoryV4, ProjectV4, PROJECT_V4_FILENAME};

static WS_SEQ: AtomicU64 = AtomicU64::new(1);

fn temp_ws(label: &str) -> PathBuf {
    let seq = WS_SEQ.fetch_add(1, Ordering::Relaxed);
    let dir = base_temp_dir().join(format!(
        "vcue_r78_objects_{label}_{}_{}",
        std::process::id(),
        seq
    ));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).expect("create temp workspace");
    dir
}

fn minimal_png_bytes(width: u32, height: u32) -> Vec<u8> {
    let mut bytes = Vec::with_capacity(64);
    bytes.extend_from_slice(b"\x89PNG\r\n\x1a\n");
    bytes.extend_from_slice(&13u32.to_be_bytes());
    bytes.extend_from_slice(b"IHDR");
    bytes.extend_from_slice(&width.to_be_bytes());
    bytes.extend_from_slice(&height.to_be_bytes());
    bytes.extend_from_slice(&[8, 2, 0, 0, 0]);
    bytes.extend_from_slice(&0u32.to_be_bytes());
    bytes.extend_from_slice(&0u32.to_be_bytes());
    bytes.extend_from_slice(b"IEND");
    bytes.extend_from_slice(&0u32.to_be_bytes());
    bytes
}

fn write_png(path: &Path, width: u32, height: u32) -> String {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).expect("create image parent");
    }
    let data = minimal_png_bytes(width, height);
    fs::write(path, &data).expect("write png");
    sha256_bytes(&data)
}

fn run(args: &[&str]) -> vcue_core::CommandOutcome {
    let owned: Vec<String> = args.iter().map(|s| s.to_string()).collect();
    run_cli_outcome(&owned)
}

#[test]
fn objects_cli_full_lifecycle_and_undo() {
    let ws = temp_ws("lifecycle");
    let root = ws.to_str().unwrap();
    create_blank_v4_project(&ws, "Noah Objects Chapter").expect("create blank workspace");

    let empty = run(&["objects", "list", "--root", root, "--json"]);
    assert!(empty.ok, "{}", empty.human_text);
    assert_eq!(empty.data["count"], 0);

    let add_hut = run(&[
        "objects",
        "add",
        "--root",
        root,
        "--id",
        "obj_hut_01",
        "--name",
        "Noah Conical Hut",
        "--category",
        "building",
        "--description",
        "Canonical woven reed conical hut",
        "--prompt",
        "ancient conical reed hut, mud plinth, warm dawn light",
        "--state",
        "dry,rain",
        "--json",
    ]);
    assert!(add_hut.ok, "{}", add_hut.human_text);
    assert_eq!(add_hut.data["object"]["category"], "building");
    assert_eq!(add_hut.data["undo_depth"], 1);

    let add_cloth = run(&[
        "objects",
        "add",
        "--root",
        root,
        "--id",
        "obj_rain_cloth",
        "--name",
        "Rain Head Cover Cloth",
        "--category",
        "garment_cloth",
        "--description",
        "Woven wool cloth draped over head during rain",
        "--prompt",
        "coarse dark wool rain cloak cloth over head and shoulders",
        "--json",
    ]);
    assert!(add_cloth.ok, "{}", add_cloth.human_text);
    assert_eq!(add_cloth.data["object"]["category"], "garment_cloth");

    let src_png = ws.join("incoming").join("hut_front.png");
    let expected_sha = write_png(&src_png, 640, 480);

    let add_ref = run(&[
        "objects",
        "add-ref",
        "--root",
        root,
        "--id",
        "obj_hut_01",
        "--label",
        "Front Elevation",
        "--image",
        src_png.to_str().unwrap(),
        "--notes",
        "canonical master angle",
        "--json",
    ]);
    assert!(add_ref.ok, "{}", add_ref.human_text);
    assert_eq!(add_ref.data["ref"]["sha256"], expected_sha);
    assert_eq!(add_ref.data["ref"]["width"], 640);
    assert_eq!(add_ref.data["ref"]["height"], 480);

    let bad_req = run(&[
        "objects",
        "request",
        "--root",
        root,
        "--id",
        "obj_hut_01",
        "--provider",
        "unknown-engine",
    ]);
    assert!(!bad_req.ok);
    assert_eq!(bad_req.exit_code, 2);

    let req_out = run(&[
        "objects",
        "request",
        "--root",
        root,
        "--id",
        "obj_hut_01",
        "--provider",
        "p-image-oss",
        "--profile",
        "w4a8",
        "--notes",
        "rain state sheet",
        "--json",
    ]);
    assert!(req_out.ok, "{}", req_out.human_text);
    let job_rel = req_out.data["request"]["job_path"]
        .as_str()
        .expect("job_path present");
    assert!(job_rel.starts_with("work/object_requests/"));
    let job_abs = ws.join(job_rel);
    assert!(job_abs.is_file(), "job JSON missing at {}", job_abs.display());
    let job_json: serde_json::Value =
        serde_json::from_str(&fs::read_to_string(&job_abs).expect("read job")).expect("parse job");
    assert_eq!(job_json["schema"], "vcue.object_gen_job/v1");
    assert_eq!(job_json["provider"], "p-image-oss");
    assert_eq!(job_json["profile"], "w4a8");
    assert_eq!(job_json["object_id"], "obj_hut_01");
    assert_eq!(job_json["reference_images"].as_array().unwrap().len(), 1);

    let lock_on = run(&["objects", "lock", "--root", root, "--id", "obj_hut_01", "--json"]);
    assert!(lock_on.ok, "{}", lock_on.human_text);
    assert_eq!(lock_on.data["locked"], true);

    let link_on = run(&[
        "objects",
        "link-shot",
        "--root",
        root,
        "--id",
        "obj_hut_01",
        "--shot",
        "shot_01",
        "--json",
    ]);
    assert!(link_on.ok, "{}", link_on.human_text);
    assert_eq!(link_on.data["linked"], true);

    let proj = ProjectV4::load(ws.join(PROJECT_V4_FILENAME)).expect("load project");
    let (obj_refs, obj_rep) =
        resolve_shot_object_refs(&ws, Some(&proj), Some("shot_01"), false).expect("resolve refs");
    assert_eq!(obj_refs.len(), 1);
    assert_eq!(obj_rep.inherited_object_ids, vec!["obj_hut_01"]);

    let (merged, merged_rep) = resolve_shot_still_images_with_objects(
        &ws,
        Some(&proj),
        Some("shot_01"),
        &[],
        &[],
        false,
        &[],
        false,
    )
    .expect("resolve merged refs");
    assert_eq!(merged.images.len(), 1);
    assert_eq!(merged_rep.inherited_object_ids, vec!["obj_hut_01"]);

    let (suppressed, sup_rep) = resolve_shot_still_images_with_objects(
        &ws,
        Some(&proj),
        Some("shot_01"),
        &[],
        &[],
        false,
        &[],
        true,
    )
    .expect("resolve suppressed refs");
    assert!(suppressed.images.is_empty());
    assert!(sup_rep.suppressed);

    let list_cloth = run(&[
        "objects",
        "list",
        "--root",
        root,
        "--category",
        "garment_cloth",
        "--json",
    ]);
    assert!(list_cloth.ok, "{}", list_cloth.human_text);
    assert_eq!(list_cloth.data["count"], 1);
    assert_eq!(list_cloth.data["objects"][0]["id"], "obj_rain_cloth");

    let unlink = run(&[
        "objects",
        "link-shot",
        "--root",
        root,
        "--id",
        "obj_hut_01",
        "--shot",
        "shot_01",
        "--unlink",
        "--json",
    ]);
    assert!(unlink.ok, "{}", unlink.human_text);
    assert_eq!(unlink.data["linked"], false);

    let lock_off = run(&[
        "objects",
        "lock",
        "--root",
        root,
        "--id",
        "obj_hut_01",
        "--unlock",
        "--json",
    ]);
    assert!(lock_off.ok, "{}", lock_off.human_text);
    assert_eq!(lock_off.data["locked"], false);

    let history = ProjectHistoryV4::load(ws.join("vcue_history.json")).expect("load history");
    assert!(history.undo_stack.len() >= 6, "undo depth={}", history.undo_stack.len());

    let _ = fs::remove_dir_all(&ws);
}

#[test]
fn objects_cli_dry_run_makes_no_writes() {
    let ws = temp_ws("dry_run");
    let root = ws.to_str().unwrap();
    create_blank_v4_project(&ws, "Dry Run Chapter").expect("create blank workspace");

    let add_dry = run(&[
        "objects",
        "add",
        "--root",
        root,
        "--name",
        "Discarded Cloak",
        "--category",
        "garment_cloth",
        "--dry-run",
        "--json",
    ]);
    assert!(add_dry.ok, "{}", add_dry.human_text);
    assert!(add_dry.dry_run);

    let proj = ProjectV4::load(ws.join(PROJECT_V4_FILENAME)).expect("load project");
    assert!(proj.objects.is_empty());

    let _ = fs::remove_dir_all(&ws);
}
