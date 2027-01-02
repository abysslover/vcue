use vcue_model::{
    Chapter, ObjectAsset, ObjectCategory, ObjectGenRequest, ObjectGenStatus, ObjectRefImage,
    ProjectV4, SCHEMA_PROJECT_V4,
};

fn minimal_project_json_without_objects() -> String {
    serde_json::json!({
        "schema": SCHEMA_PROJECT_V4,
        "chapter": {
            "schema": "vcue.chapter/v4",
            "id": "ch_legacy",
            "title": "Legacy Chapter",
            "fps": 24,
            "width": 1280,
            "height": 720,
            "shot_ids": []
        }
    })
    .to_string()
}

#[test]
fn project_v4_deserializes_without_objects_field() {
    let raw = minimal_project_json_without_objects();
    let proj: ProjectV4 = serde_json::from_str(&raw).expect("backwards-compat deserialize");
    assert!(proj.objects.is_empty());
    assert!(proj.object("obj_missing").is_none());

    let reserialized = serde_json::to_string(&proj).expect("serialize");
    assert!(
        !reserialized.contains("\"objects\""),
        "empty objects vec should be omitted on serialize"
    );
}

#[test]
fn object_category_helpers_and_serde_roundtrip() {
    let expected = [
        (ObjectCategory::Building, "building", 0),
        (ObjectCategory::GarmentCloth, "garment_cloth", 1),
        (ObjectCategory::Prop, "prop", 2),
        (ObjectCategory::Sacred, "sacred", 3),
        (ObjectCategory::Nature, "nature", 4),
    ];

    assert_eq!(ObjectCategory::default(), ObjectCategory::Prop);
    assert_eq!(ObjectCategory::ALL.len(), expected.len());

    for (i, (cat, s, code)) in expected.iter().enumerate() {
        assert_eq!(ObjectCategory::ALL[i], *cat);
        assert_eq!(cat.as_str(), *s);
        assert_eq!(cat.code(), *code);
        assert_eq!(ObjectCategory::from_code(*code), *cat);
        assert_eq!(ObjectCategory::from_str_lossy(s), *cat);
        let next = cat.next();
        assert_eq!(next, expected[(i + 1) % expected.len()].0);
        let json = serde_json::to_string(cat).expect("serialize category");
        assert_eq!(json, format!("\"{s}\""));
        let back: ObjectCategory = serde_json::from_str(&json).expect("deserialize category");
        assert_eq!(back, *cat);
    }

    assert_eq!(
        ObjectCategory::from_str_lossy("garment-cloth"),
        ObjectCategory::GarmentCloth
    );
    assert_eq!(
        ObjectCategory::from_str_lossy("cloth"),
        ObjectCategory::GarmentCloth
    );
    assert_eq!(
        ObjectCategory::from_str_lossy("unknown_kind"),
        ObjectCategory::Prop
    );
    assert_eq!(ObjectCategory::from_code(99), ObjectCategory::Prop);
}

#[test]
fn object_asset_and_gen_request_json_roundtrip_and_accessors() {
    let obj = ObjectAsset {
        id: "obj_hut_01".to_string(),
        name: "Conical Hut Master".to_string(),
        category: ObjectCategory::Building,
        description: "Woven reed conical hut with low entrance".to_string(),
        prompt: "canonical ancient conical reed hut, mud base, warm sunlight".to_string(),
        state_variants: vec!["dry".to_string(), "rain".to_string()],
        reference_images: vec![ObjectRefImage {
            id: "ref_front".to_string(),
            label: "Front Elevation".to_string(),
            path: "assets/objects/obj_hut_01/ref_front.png".to_string(),
            sha256: "abc123".to_string(),
            notes: "canonical lighting".to_string(),
            width: Some(1024),
            height: Some(768),
        }],
        linked_set_id: Some("set_village".to_string()),
        shot_ids: vec!["sh_01".to_string()],
        locked: true,
        requests: vec![ObjectGenRequest {
            id: "req_0001".to_string(),
            created_at: "2027-01-02T00:00:00Z".to_string(),
            provider: "p-image-oss".to_string(),
            profile: "w4a8".to_string(),
            prompt: "front orthographic view of conical hut".to_string(),
            resolution: "2720x1536".to_string(),
            status: ObjectGenStatus::EmittedJob,
            lico_session: Some("VCUE-Obj".to_string()),
            job_path: Some("work/object_requests/req_0001.json".to_string()),
            notes: "rain variant needed".to_string(),
        }],
    };
    obj.validate().expect("valid object asset");

    let mut proj = ProjectV4 {
        schema: SCHEMA_PROJECT_V4.to_string(),
        chapter: Chapter {
            schema: "vcue.chapter/v4".to_string(),
            id: "ch_obj".to_string(),
            title: "Objects Test".to_string(),
            fps: 24,
            width: 1280,
            height: 720,
            shot_ids: vec![],
            bgm_regions: vec![],
            bgm_candidates: vec![],
            selected_bgm_candidate_id: None,
            script: vec![],
            bgm_mix: None,
            bgm_dips: vec![],
        },
        lines: vec![],
        shots: vec![],
        takes: vec![],
        repairs: vec![],
        sheets: vec![],
        sets: vec![],
        objects: vec![obj.clone()],
    };

    assert_eq!(proj.object("obj_hut_01"), Some(&obj));
    assert_eq!(
        proj.object("obj_hut_01").and_then(|o| o.primary_ref()),
        Some(&obj.reference_images[0])
    );

    if let Some(m) = proj.object_mut("obj_hut_01") {
        m.locked = false;
    }
    assert!(!proj.object("obj_hut_01").unwrap().locked);

    let json = serde_json::to_string_pretty(&proj).expect("serialize");
    let decoded: ProjectV4 = serde_json::from_str(&json).expect("deserialize");
    assert_eq!(decoded, proj);

    let mut bad = obj;
    bad.description = "bad \u{00B7} dot".to_string();
    assert!(bad.validate().is_err());

    let req_default: ObjectGenRequest = serde_json::from_value(serde_json::json!({
        "id": "req_min",
        "created_at": "2027-01-02T00:00:00Z",
        "provider": "qwen-edit",
        "profile": "fp8",
        "prompt": "cloak",
        "resolution": "1024x1024"
    }))
    .expect("minimal gen request");
    assert_eq!(req_default.status, ObjectGenStatus::Pending);
    assert!(req_default.lico_session.is_none());
    assert!(req_default.job_path.is_none());
}
