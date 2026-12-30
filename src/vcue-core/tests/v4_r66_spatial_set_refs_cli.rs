//! Regression tests for VCUE v0.0.55 (`vcue add-set-ref`):
//! - Backward-compatible `SpatialSet` JSON deserialization without `reference_images`
//! - `ProjectV4::validate()` checks for `SpatialSet.reference_images`
//! - Single image mode (positional `<workspace>` & `--root <workspace>`)
//! - Batch `--from-json` manifest import (`image` and `path` fields, Korean direction/time labels)
//! - `--dry-run` zero filesystem writes
//! - `--replace` upsert & duplicate ID rejection
//! - Real SHA-256 verification on copied files under `assets/sets/<set_id>/`
//! - Undo reversal via `undo_v4`
//! - `vcue_remarks.json` & `vcue_cluster.json` untouched byte-for-byte

use serde_json::json;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use vcue_core::{
    commands::run_cli_outcome, create_blank_v4_project, load_v4_workspace, save_v4_workspace_pair,
    undo_v4, upsert_spatial_set,
};
use vcue_model::{
    sha256_file, ProjectV4, SpatialSet, SpatialSetReferenceImage, HISTORY_V4_FILENAME,
    PROJECT_V4_FILENAME, REMARKS_V1_FILENAME,
};
use vcue_splice::{synthesize_keyframe_png, SynthTierStyle};

static SEQ: AtomicU64 = AtomicU64::new(1);

fn scratch_dir(tag: &str) -> PathBuf {
    let base = std::env::var_os("TMPDIR")
        .map(PathBuf::from)
        .unwrap_or_else(std::env::temp_dir);
    let n = SEQ.fetch_add(1, Ordering::Relaxed);
    let dir = base.join(format!("vcue_r66_set_refs_{tag}_{}_{n}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).expect("create scratch dir");
    dir
}

fn sv(items: &[&str]) -> Vec<String> {
    items.iter().map(|s| s.to_string()).collect()
}

fn write_minimal_jpeg(path: &Path, seed: u8) {
    // Valid JPEG SOI + APP0 + payload + EOI magic bytes for format validation tests
    let bytes = vec![
        0xFF, 0xD8, 0xFF, 0xE0, 0x00, 0x10, b'J', b'F', b'I', b'F', 0x00, 0x01, 0x01, 0x00,
        0x00, 0x01, 0x00, 0x01, 0x00, 0x00, seed, 0xFF, 0xD9,
    ];
    fs::write(path, bytes).expect("write minimal jpeg");
}

fn write_minimal_webp(path: &Path, seed: u8) {
    let mut bytes = b"RIFF\x10\x00\x00\x00WEBPVP8 ".to_vec();
    bytes.extend_from_slice(&[seed, 0x01, 0x02, 0x03]);
    fs::write(path, bytes).expect("write minimal webp");
}

fn seed_workspace_with_sets(tag: &str) -> (PathBuf, Vec<u8>, Vec<u8>) {
    let ws = scratch_dir(tag);
    let (mut project, mut history) =
        create_blank_v4_project(&ws, "Genesis 9 Sets Test").expect("create blank v4");

    upsert_spatial_set(
        &mut project,
        &mut history,
        SpatialSet {
            id: "set_era1_E_stone_altar".to_string(),
            name: "장소 E - 돌제단".to_string(),
            description: "비 갠 뒤 자연석 돌제단".to_string(),
            ground_y: 0.0,
            elements: Vec::new(),
            reference_images: Vec::new(),
        },
    )
    .expect("upsert set E");

    upsert_spatial_set(
        &mut project,
        &mut history,
        SpatialSet {
            id: "set_era1_F_noah_vineyard".to_string(),
            name: "장소 F - 노아 포도밭".to_string(),
            description: "한반도 산기슭 포도밭과 목조 막사".to_string(),
            ground_y: 0.0,
            elements: Vec::new(),
            reference_images: Vec::new(),
        },
    )
    .expect("upsert set F");

    save_v4_workspace_pair(&ws, &project, &history).expect("save workspace");

    let remarks_bytes = br#"{"schema":"vcue.remarks/v1","lico_session":"Pri-Director-Critique","items":[]}
"#
    .to_vec();
    let cluster_bytes = br#"{"schema":"vcue.cluster/v1","default_node":"local","nodes":[],"never_gpus":["reserved-llm:gpu7"]}
"#
    .to_vec();
    fs::write(ws.join(REMARKS_V1_FILENAME), &remarks_bytes).expect("write remarks");
    fs::write(ws.join("vcue_cluster.json"), &cluster_bytes).expect("write cluster");

    (ws, remarks_bytes, cluster_bytes)
}

#[test]
fn backward_compat_json_without_reference_images_and_validation() {
    let ws = scratch_dir("compat");
    let (mut project, mut history) =
        create_blank_v4_project(&ws, "Legacy Sets Compat").expect("create blank");

    upsert_spatial_set(
        &mut project,
        &mut history,
        SpatialSet {
            id: "set_era1_F_noah_vineyard".to_string(),
            name: "Place F".to_string(),
            description: "Legacy set without reference_images key".to_string(),
            ground_y: 0.0,
            elements: Vec::new(),
            reference_images: Vec::new(),
        },
    )
    .expect("upsert legacy set");

    let mut raw_val = serde_json::to_value(&project).expect("serialize project");
    // Verify skip_serializing_if omits empty reference_images
    assert!(raw_val["sets"][0].get("reference_images").is_none());
    // Explicitly remove key if ever present and round-trip deserialize
    if let Some(obj) = raw_val["sets"][0].as_object_mut() {
        obj.remove("reference_images");
    }
    let legacy_json = serde_json::to_string_pretty(&raw_val).unwrap();
    let parsed: ProjectV4 =
        serde_json::from_str(&legacy_json).expect("legacy JSON without reference_images must load");
    assert_eq!(parsed.sets.len(), 1);
    assert!(parsed.sets[0].reference_images.is_empty());
    parsed.validate().expect("legacy project must validate");

    // Validation catches duplicate IDs, empty ID, empty path, empty label
    let mut dup_proj = parsed.clone();
    dup_proj.sets[0].reference_images = vec![
        SpatialSetReferenceImage {
            id: "f_east_day".to_string(),
            label: "F-동-낮".to_string(),
            path: "assets/sets/set_era1_F_noah_vineyard/f_east_day.png".to_string(),
            sha256: "abc".to_string(),
            notes: None,
        },
        SpatialSetReferenceImage {
            id: "f_east_day".to_string(),
            label: "F-동-낮-2".to_string(),
            path: "assets/sets/set_era1_F_noah_vineyard/f_east_day_2.png".to_string(),
            sha256: "def".to_string(),
            notes: None,
        },
    ];
    let err = dup_proj
        .validate()
        .expect_err("duplicate reference_image id must fail validation")
        .to_string();
    assert!(err.contains("duplicate reference_image id"));

    let mut empty_path = parsed.clone();
    empty_path.sets[0].reference_images = vec![SpatialSetReferenceImage {
        id: "ok_id".to_string(),
        label: "F-동-낮".to_string(),
        path: "  ".to_string(),
        sha256: String::new(),
        notes: None,
    }];
    assert!(empty_path.validate().is_err());

    let mut empty_id = parsed.clone();
    empty_id.sets[0].reference_images = vec![SpatialSetReferenceImage {
        id: String::new(),
        label: "F-동-낮".to_string(),
        path: "assets/sets/x/a.png".to_string(),
        sha256: String::new(),
        notes: None,
    }];
    assert!(empty_id.validate().is_err());

    let _ = fs::remove_dir_all(&ws);
}

#[test]
fn single_add_dry_run_replace_duplicate_reject_undo_and_untouched_sidecars() {
    let (ws, remarks_orig, cluster_orig) = seed_workspace_with_sets("single_lifecycle");
    let src_dir = scratch_dir("single_srcs");
    let img1 = src_dir.join("f_east_day_v1.png");
    let img2 = src_dir.join("f_east_day_v2.png");
    synthesize_keyframe_png(&img1, 160, 90, 11, SynthTierStyle::Standard).expect("synth img1");
    synthesize_keyframe_png(&img2, 160, 90, 22, SynthTierStyle::Highlight).expect("synth img2");
    let expected_sha1 = sha256_file(&img1).expect("sha1");
    let expected_sha2 = sha256_file(&img2).expect("sha2");

    let proj_before = fs::read(ws.join(PROJECT_V4_FILENAME)).unwrap();
    let hist_before = fs::read(ws.join(HISTORY_V4_FILENAME)).unwrap();

    // 1. --dry-run (positional workspace) validates and writes ZERO files
    let ws_s = ws.to_string_lossy().to_string();
    let img1_s = img1.to_string_lossy().to_string();
    let img2_s = img2.to_string_lossy().to_string();
    let dry = run_cli_outcome(&sv(&[
        "add-set-ref",
        &ws_s,
        "--set",
        "set_era1_F_noah_vineyard",
        "--id",
        "f_east_day",
        "--label",
        "F-동-낮",
        "--image",
        &img1_s,
        "--notes",
        "맑은 낮 동쪽 시점",
        "--dry-run",
        "--json",
    ]));
    assert!(dry.ok, "dry-run failed: {}", dry.human_text);
    assert!(dry.dry_run);
    assert_eq!(dry.data["status"], "dry_run");
    assert_eq!(dry.data["result"]["added_count"], 1);
    assert_eq!(dry.data["result"]["items"][0]["sha256"], expected_sha1);
    assert!(!ws.join("assets").exists(), "dry-run must not create assets/");
    assert_eq!(fs::read(ws.join(PROJECT_V4_FILENAME)).unwrap(), proj_before);
    assert_eq!(fs::read(ws.join(HISTORY_V4_FILENAME)).unwrap(), hist_before);

    // 2. Real single-image registration (positional workspace)
    let add = run_cli_outcome(&sv(&[
        "add-set-ref",
        &ws_s,
        "--set",
        "set_era1_F_noah_vineyard",
        "--id",
        "f_east_day",
        "--label",
        "F-동-낮",
        "--image",
        &img1_s,
        "--notes",
        "맑은 낮 동쪽 시점",
        "--json",
    ]));
    assert!(add.ok, "single add failed: {}", add.human_text);
    assert_eq!(add.data["result"]["added_count"], 1);
    assert_eq!(add.data["result"]["replaced_count"], 0);
    let rel1 = add.data["result"]["items"][0]["path"]
        .as_str()
        .expect("dest path")
        .to_string();
    assert_eq!(rel1, "assets/sets/set_era1_F_noah_vineyard/f_east_day.png");
    assert!(ws.join(&rel1).is_file());
    assert_eq!(sha256_file(&ws.join(&rel1)).unwrap(), expected_sha1);

    let (proj_after_add, _) = load_v4_workspace(&ws).expect("reload");
    let set_f = proj_after_add.set("set_era1_F_noah_vineyard").unwrap();
    assert_eq!(set_f.reference_images.len(), 1);
    assert_eq!(set_f.reference_images[0].id, "f_east_day");
    assert_eq!(set_f.reference_images[0].label, "F-동-낮");
    assert_eq!(set_f.reference_images[0].sha256, expected_sha1);
    assert_eq!(
        set_f.reference_images[0].notes.as_deref(),
        Some("맑은 낮 동쪽 시점")
    );

    // 3. Duplicate ID without --replace MUST fail cleanly
    let dup = run_cli_outcome(&sv(&[
        "add-set-ref",
        "--root",
        &ws_s,
        "--set",
        "set_era1_F_noah_vineyard",
        "--id",
        "f_east_day",
        "--label",
        "F-동-낮 (중복)",
        "--image",
        &img2_s,
        "--json",
    ]));
    assert!(!dup.ok, "duplicate id without --replace must be rejected");
    assert_eq!(dup.exit_code, 1);

    // 4. Upsert with --replace updates entry in place with new SHA-256 and preserves Undo!
    let rep = run_cli_outcome(&sv(&[
        "add-set-ref",
        "--root",
        &ws_s,
        "--set",
        "set_era1_F_noah_vineyard",
        "--id",
        "f_east_day",
        "--label",
        "F-동-낮 (개정)",
        "--image",
        &img2_s,
        "--replace",
        "--json",
    ]));
    assert!(rep.ok, "replace failed: {}", rep.human_text);
    assert_eq!(rep.data["result"]["added_count"], 0);
    assert_eq!(rep.data["result"]["replaced_count"], 1);
    let rel2 = rep.data["result"]["items"][0]["path"]
        .as_str()
        .expect("replaced path")
        .to_string();
    assert!(ws.join(&rel2).is_file());
    assert_eq!(sha256_file(&ws.join(&rel2)).unwrap(), expected_sha2);

    // Sidecars untouched byte-for-byte
    assert_eq!(fs::read(ws.join(REMARKS_V1_FILENAME)).unwrap(), remarks_orig);
    assert_eq!(fs::read(ws.join("vcue_cluster.json")).unwrap(), cluster_orig);

    // 5. Undo reverts --replace back to v1, and second Undo reverts add back to 0 refs!
    let (mut p, mut h) = load_v4_workspace(&ws).expect("load for undo");
    assert_eq!(p.set("set_era1_F_noah_vineyard").unwrap().reference_images[0].sha256, expected_sha2);
    undo_v4(&ws, &mut p, &mut h).expect("undo replace");
    let after_u1 = &p.set("set_era1_F_noah_vineyard").unwrap().reference_images;
    assert_eq!(after_u1.len(), 1);
    assert_eq!(after_u1[0].label, "F-동-낮");
    assert_eq!(after_u1[0].sha256, expected_sha1);
    assert!(ws.join(&after_u1[0].path).is_file());

    undo_v4(&ws, &mut p, &mut h).expect("undo initial add");
    assert!(p.set("set_era1_F_noah_vineyard").unwrap().reference_images.is_empty());

    let _ = fs::remove_dir_all(&ws);
    let _ = fs::remove_dir_all(&src_dir);
}

#[test]
fn batch_from_json_manifest_supports_korean_labels_multiple_formats_and_undo() {
    let (ws, remarks_orig, cluster_orig) = seed_workspace_with_sets("batch_manifest");
    let src_dir = scratch_dir("batch_srcs");
    let f1 = src_dir.join("F_east_day.png");
    let f2 = src_dir.join("F_north_dawn.jpg");
    let f3 = src_dir.join("F_north_dusk.webp");
    let f4 = src_dir.join("F_east_aged_dusk.png");
    synthesize_keyframe_png(&f1, 160, 90, 31, SynthTierStyle::Draft).expect("f1");
    write_minimal_jpeg(&f2, 42);
    write_minimal_webp(&f3, 53);
    synthesize_keyframe_png(&f4, 160, 90, 64, SynthTierStyle::Highlight).expect("f4");

    let manifest_path = src_dir.join("place_f_manifest.json");
    let manifest = json!([
        {
            "label": "F-동-낮",
            "image": "F_east_day.png",
            "notes": "동쪽 낮 정본"
        },
        {
            "id": "f_north_dawn",
            "label": "F-북-새벽",
            "path": f2.to_string_lossy()
        },
        {
            "label": "F-북-저녁",
            "image": "F_north_dusk.webp"
        },
        {
            "label": "F-동-세월-저녁",
            "path": "F_east_aged_dusk.png",
            "notes": "노년 시점"
        }
    ]);
    fs::write(&manifest_path, serde_json::to_string_pretty(&manifest).unwrap())
        .expect("write manifest");

    let ws_s = ws.to_string_lossy().to_string();
    let man_s = manifest_path.to_string_lossy().to_string();

    // Dry-run batch first
    let dry = run_cli_outcome(&sv(&[
        "add-set-ref",
        &ws_s,
        "--set",
        "set_era1_F_noah_vineyard",
        "--from-json",
        &man_s,
        "--dry-run",
        "--json",
    ]));
    assert!(dry.ok, "batch dry-run failed: {}", dry.human_text);
    assert_eq!(dry.data["result"]["added_count"], 4);
    assert!(!ws.join("assets").exists());

    // Execute batch import
    let run = run_cli_outcome(&sv(&[
        "add-set-ref",
        &ws_s,
        "--set",
        "set_era1_F_noah_vineyard",
        "--from-json",
        &man_s,
        "--json",
    ]));
    assert!(run.ok, "batch import failed: {}", run.human_text);
    assert_eq!(run.data["result"]["added_count"], 4);
    assert_eq!(run.data["result"]["total_refs_after"], 4);

    let (mut proj, mut hist) = load_v4_workspace(&ws).expect("reload after batch");
    proj.validate().expect("project validates after batch");
    let refs = &proj.set("set_era1_F_noah_vineyard").unwrap().reference_images;
    assert_eq!(refs.len(), 4);
    assert_eq!(refs[0].label, "F-동-낮");
    assert!(refs[0].path.ends_with(".png"));
    assert_eq!(refs[1].id, "f_north_dawn");
    assert!(refs[1].path.ends_with(".jpg"));
    assert_eq!(refs[2].label, "F-북-저녁");
    assert!(refs[2].path.ends_with(".webp"));
    assert_eq!(refs[3].label, "F-동-세월-저녁");
    assert_eq!(refs[3].notes.as_deref(), Some("노년 시점"));

    // Verify every copied file exists with exact SHA-256
    for r in refs {
        let abs = ws.join(&r.path);
        assert!(abs.is_file(), "copied asset missing: {}", abs.display());
        assert_eq!(sha256_file(&abs).unwrap(), r.sha256);
    }

    // Sidecars untouched
    assert_eq!(fs::read(ws.join(REMARKS_V1_FILENAME)).unwrap(), remarks_orig);
    assert_eq!(fs::read(ws.join("vcue_cluster.json")).unwrap(), cluster_orig);

    // Single Undo reverts entire batch cleanly
    undo_v4(&ws, &mut proj, &mut hist).expect("undo batch");
    assert!(proj.set("set_era1_F_noah_vineyard").unwrap().reference_images.is_empty());

    let _ = fs::remove_dir_all(&ws);
    let _ = fs::remove_dir_all(&src_dir);
}
