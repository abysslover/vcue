//! Regression tests for VCUE v0.0.55 Blocking tab SpatialSet 2D Reference Ground-Truth Viewer:
//! - Displays selected SpatialSet's 2D reference image cleanly with aspect-ratio preservation
//! - Switches across multiple direction/time views (`F-동-낮`, `F-북-새벽`, `F-북-저녁`)
//! - Opens & closes full-window lightbox zoom view (`Esc` / `Action::CancelActive` & click close)
//! - Handles 0-ref SpatialSet and missing/corrupt files cleanly without crashing or repeated stalls
//! - Passes offscreen `render_to_buffer` at `1280x720` & `700x460` (`ko` & `en`) with valid hit targets

use cosmic_text::SwashCache;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use vcue_core::{
    add_set_refs_in_workspace, create_blank_v4_project, save_v4_workspace_pair,
    update_shot_blocking, upsert_spatial_set, AddSetRefsRequest, SpatialSetRefInput,
};
use vcue_gui::{render_to_buffer, WorkbenchState, WorkbenchTab};
use vcue_gui_primitives::controls::{Action, Controls};
use vcue_model::{
    GuidanceMode, ShotBlocking, SpatialElement, SpatialElementKind, SpatialSet,
    SpatialSetReferenceImage,
};
use vcue_splice::{write_rgb_png, RgbFrame};

static SEQ: AtomicU64 = AtomicU64::new(1);

fn scratch_dir(tag: &str) -> PathBuf {
    let base = std::env::var_os("TMPDIR")
        .map(PathBuf::from)
        .unwrap_or_else(std::env::temp_dir);
    let n = SEQ.fetch_add(1, Ordering::Relaxed);
    let dir = base.join(format!("vcue_r66_gui_refs_{tag}_{}_{n}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).expect("create scratch dir");
    dir
}

fn write_solid_png(path: &Path, w: u32, h: u32, rgb: [u8; 3]) {
    let mut pixels = Vec::with_capacity((w as usize) * (h as usize) * 3);
    for _ in 0..(w as usize * h as usize) {
        pixels.extend_from_slice(&rgb);
    }
    let frame = RgbFrame::new(w, h, pixels).expect("solid rgb frame");
    write_rgb_png(path, &frame).expect("write solid png");
}

fn render_and_validate_hits(
    state: &WorkbenchState,
    w: usize,
    h: usize,
) -> (Vec<u32>, Controls) {
    let mut controls = Controls::default();
    let mut fs_sys = crate::common::font_system();
    let mut swash = SwashCache::new();
    let mut buf = vec![0u32; w * h];
    render_to_buffer(state, &mut controls, &mut fs_sys, &mut swash, &mut buf, w, h);

    assert!(!controls.hits.is_empty(), "expected interactive hit targets at {w}x{h}");
    for hit in &controls.hits {
        let [x0, y0, x1, y1] = hit.rect;
        assert!(
            x0.is_finite() && y0.is_finite() && x1.is_finite() && y1.is_finite(),
            "non-finite hit rect {:?} for {:?}",
            hit.rect,
            hit.action
        );
        assert!(
            x1 > x0 && y1 > y0,
            "degenerate hit rect {:?} for {:?} at {w}x{h}",
            hit.rect,
            hit.action
        );
        assert!(
            x0 >= -0.5 && y0 >= -0.5 && x1 <= (w as f32 + 0.5) && y1 <= (h as f32 + 0.5),
            "hit rect {:?} for {:?} overflows viewport {w}x{h}",
            hit.rect,
            hit.action
        );
    }
    (buf, controls)
}

fn rect_has_color_near(buf: &[u32], width: usize, r: [f32; 4], target: [u8; 3]) -> bool {
    let x0 = (r[0].max(0.0) as usize).min(width);
    let x1 = (r[2].max(0.0) as usize).min(width);
    let y0 = r[1].max(0.0) as usize;
    let y1 = r[3].max(0.0) as usize;
    for y in y0..y1 {
        for x in x0..x1 {
            if let Some(&px) = buf.get(y * width + x) {
                let pr = ((px >> 16) & 0xFF) as i32;
                let pg = ((px >> 8) & 0xFF) as i32;
                let pb = (px & 0xFF) as i32;
                if (pr - target[0] as i32).abs() <= 4
                    && (pg - target[1] as i32).abs() <= 4
                    && (pb - target[2] as i32).abs() <= 4
                {
                    return true;
                }
            }
        }
    }
    false
}

fn seed_gui_workspace(tag: &str) -> PathBuf {
    let ws = scratch_dir(tag);
    let src = scratch_dir(&format!("{tag}_src"));
    let (mut project, mut history) =
        create_blank_v4_project(&ws, "Blocking 2D Ref Viewer Test").expect("create blank");

    upsert_spatial_set(
        &mut project,
        &mut history,
        SpatialSet {
            id: "set_era1_F_noah_vineyard".to_string(),
            name: "장소 F - 노아 포도밭".to_string(),
            description: "포도밭과 목조 막사".to_string(),
            ground_y: 0.0,
            elements: vec![SpatialElement {
                id: "shelter_main".to_string(),
                name: "Timber Shelter".to_string(),
                kind: SpatialElementKind::Shelter,
                position: [0.0, 0.0, -3.5],
                size: [4.5, 2.8, 3.8],
                yaw_deg: 0.0,
                is_hidden_volume: false,
                notes: String::new(),
            }],
            reference_images: Vec::new(),
        },
    )
    .expect("upsert set F");

    upsert_spatial_set(
        &mut project,
        &mut history,
        SpatialSet {
            id: "set_era1_E_stone_altar".to_string(),
            name: "장소 E - 돌제단".to_string(),
            description: "0-ref set for empty-state verification".to_string(),
            ground_y: 0.0,
            elements: Vec::new(),
            reference_images: Vec::new(),
        },
    )
    .expect("upsert set E");

    let blk = ShotBlocking::default_stage(Some("set_era1_F_noah_vineyard".to_string()));
    update_shot_blocking(&mut project, &mut history, 0, blk).expect("attach set F to shot 0");
    save_v4_workspace_pair(&ws, &project, &history).expect("save ws");

    // Create 3 distinct solid-color PNGs for 장소 F views
    let img_east_day = src.join("f_east_day.png");
    let img_north_dawn = src.join("f_north_dawn.png");
    let img_north_dusk = src.join("f_north_dusk.png");
    write_solid_png(&img_east_day, 160, 90, [215, 65, 55]); // distinct warm red
    write_solid_png(&img_north_dawn, 160, 90, [45, 195, 95]); // distinct green
    write_solid_png(&img_north_dusk, 160, 90, [55, 125, 235]); // distinct blue

    add_set_refs_in_workspace(
        &ws,
        &AddSetRefsRequest {
            set_id: "set_era1_F_noah_vineyard".to_string(),
            items: vec![
                SpatialSetRefInput {
                    id: Some("f_east_day".to_string()),
                    label: "F-동-낮".to_string(),
                    image: img_east_day,
                    notes: Some("맑은 낮".to_string()),
                },
                SpatialSetRefInput {
                    id: Some("f_north_dawn".to_string()),
                    label: "F-북-새벽".to_string(),
                    image: img_north_dawn,
                    notes: Some("새벽 안개".to_string()),
                },
                SpatialSetRefInput {
                    id: Some("f_north_dusk".to_string()),
                    label: "F-북-저녁".to_string(),
                    image: img_north_dusk,
                    notes: None,
                },
            ],
            replace: false,
        },
    )
    .expect("register 3 set F refs");

    let _ = fs::remove_dir_all(&src);
    ws
}

#[test]
fn blocking_tab_displays_spatial_set_2d_refs_switches_views_and_lightbox() {
    let _env_read = crate::common::env_read_guard();
    let ws = seed_gui_workspace("main_flow");
    let mut state = WorkbenchState::load_workspace_with_lang(Some(&ws), Some("ko"));
    state.use_null_audio_backend();
    state.apply_action(Action::SelectTab(WorkbenchTab::Blocking as usize));
    assert_eq!(state.active_tab, WorkbenchTab::Blocking);
    assert_eq!(
        state.active_blocking_spatial_set().map(|s| s.id.as_str()),
        Some("set_era1_F_noah_vineyard")
    );
    assert_eq!(state.blocking_ui.selected_set_ref_idx, 0);
    assert_eq!(
        state.blocking_ui.set_ref_thumb_cache.len(),
        1,
        "active view thumbnail should be lazily decoded once"
    );

    // 1. Render at 1280x720 (ko & en) and 700x460 (ko & en), verifying hit targets & pixels
    for (w, h) in [(1280usize, 720usize), (700usize, 460usize)] {
        for lang in ["ko", "en"] {
            state.i18n.set_language(lang);
            let (buf, controls) = render_and_validate_hits(&state, w, h);

            let open_hits: Vec<_> = controls
                .hits
                .iter()
                .filter(|hit| hit.action == Action::OpenBlockingSetRefLightbox(0))
                .collect();
            assert!(
                open_hits.len() >= 2,
                "expected both Zoom button and clickable image well for OpenBlockingSetRefLightbox(0) at {w}x{h} ({lang})"
            );
            assert!(
                controls
                    .hits
                    .iter()
                    .any(|hit| hit.action == Action::StepBlockingSetRef(-1)),
                "expected prev '<' button at {w}x{h} ({lang})"
            );
            assert!(
                controls
                    .hits
                    .iter()
                    .any(|hit| hit.action == Action::StepBlockingSetRef(1)),
                "expected next '>' button at {w}x{h} ({lang})"
            );
            assert!(
                controls
                    .hits
                    .iter()
                    .any(|hit| matches!(hit.action, Action::SelectBlockingSetRef(_))),
                "expected view selector chip hit target at {w}x{h} ({lang})"
            );

            // The largest OpenBlockingSetRefLightbox hit rect is the image preview well
            let img_well = open_hits
                .iter()
                .max_by(|a, b| {
                    let area_a = (a.rect[2] - a.rect[0]) * (a.rect[3] - a.rect[1]);
                    let area_b = (b.rect[2] - b.rect[0]) * (b.rect[3] - b.rect[1]);
                    area_a.total_cmp(&area_b)
                })
                .unwrap()
                .rect;
            assert!(
                rect_has_color_near(&buf, w, img_well, [215, 65, 55]),
                "expected F-동-낮 red reference image pixels inside well at {w}x{h} ({lang})"
            );
        }
    }

    // 2. Switch views via chip click (F-북-새벽) and next button (F-북-저녁)
    state.i18n.set_language("ko");
    state.apply_action(Action::SelectBlockingSetRef(1));
    assert_eq!(state.blocking_ui.selected_set_ref_idx, 1);
    assert!(
        state.status_line.contains("F-북-새벽"),
        "expected status line to show F-북-새벽, got: {}",
        state.status_line
    );
    let (buf_dawn, controls_dawn) = render_and_validate_hits(&state, 1280, 720);
    let dawn_well = controls_dawn
        .hits
        .iter()
        .filter(|h| h.action == Action::OpenBlockingSetRefLightbox(1))
        .max_by(|a, b| {
            let area_a = (a.rect[2] - a.rect[0]) * (a.rect[3] - a.rect[1]);
            let area_b = (b.rect[2] - b.rect[0]) * (b.rect[3] - b.rect[1]);
            area_a.total_cmp(&area_b)
        })
        .expect("dawn well")
        .rect;
    assert!(
        rect_has_color_near(&buf_dawn, 1280, dawn_well, [45, 195, 95]),
        "expected F-북-새벽 green pixels after switching view"
    );

    state.apply_action(Action::StepBlockingSetRef(1));
    assert_eq!(state.blocking_ui.selected_set_ref_idx, 2);
    assert!(state.status_line.contains("F-북-저녁"));

    // 3. Open lightbox zoom view, render at 1280x720 & 700x460, then close on Esc (CancelActive)
    state.apply_action(Action::OpenBlockingSetRefLightbox(2));
    assert_eq!(
        state.blocking_ui.set_ref_lightbox,
        Some(("set_era1_F_noah_vineyard".to_string(), 2))
    );
    assert!(state.blocking_ui.set_ref_lightbox_frame.is_some());

    for (w, h) in [(1280usize, 720usize), (700usize, 460usize)] {
        for lang in ["ko", "en"] {
            state.i18n.set_language(lang);
            let (lb_buf, lb_controls) = render_and_validate_hits(&state, w, h);
            assert!(
                lb_controls
                    .hits
                    .iter()
                    .any(|h| h.action == Action::CloseBlockingSetRefLightbox),
                "expected CloseBlockingSetRefLightbox hit target in lightbox at {w}x{h} ({lang})"
            );
            assert!(
                rect_has_color_near(&lb_buf, w, [0.0, 0.0, w as f32, h as f32], [55, 125, 235]),
                "expected F-북-저녁 blue pixels in zoomed lightbox at {w}x{h} ({lang})"
            );
        }
    }

    // Esc maps to Action::CancelActive and closes the lightbox cleanly
    state.apply_action(Action::CancelActive);
    assert_eq!(state.blocking_ui.set_ref_lightbox, None);
    assert!(state.blocking_ui.set_ref_lightbox_frame.is_none());

    // Opening again and closing via explicit click action works too
    state.apply_action(Action::OpenBlockingSetRefLightbox(0));
    assert!(state.blocking_ui.set_ref_lightbox.is_some());
    state.apply_action(Action::CloseBlockingSetRefLightbox);
    assert_eq!(state.blocking_ui.set_ref_lightbox, None);

    // 4. Switch to 0-ref SpatialSet (set_era1_E_stone_altar) -> clean empty state
    state.apply_action(Action::AssignBlockingSet(Some(
        "set_era1_E_stone_altar".to_string(),
    )));
    assert_eq!(
        state.active_blocking_spatial_set().map(|s| s.id.as_str()),
        Some("set_era1_E_stone_altar")
    );
    for (w, h) in [(1280usize, 720usize), (700usize, 460usize)] {
        for lang in ["ko", "en"] {
            state.i18n.set_language(lang);
            let (_, empty_controls) = render_and_validate_hits(&state, w, h);
            assert!(
                !empty_controls
                    .hits
                    .iter()
                    .any(|h| matches!(h.action, Action::OpenBlockingSetRefLightbox(_))),
                "0-ref set must not expose lightbox trigger at {w}x{h} ({lang})"
            );
        }
    }

    let _ = fs::remove_dir_all(&ws);
}

#[test]
fn missing_and_corrupt_set_reference_images_degrade_gracefully_with_negative_cache() {
    let _env_read = crate::common::env_read_guard();
    let ws = scratch_dir("corrupt_refs");
    let (mut project, mut history) =
        create_blank_v4_project(&ws, "Corrupt Ref Graceful Test").expect("create blank");

    let corrupt_rel = "assets/sets/set_broken/bad.png";
    let corrupt_abs = ws.join(corrupt_rel);
    fs::create_dir_all(corrupt_abs.parent().unwrap()).unwrap();
    fs::write(&corrupt_abs, b"NOT_A_VALID_PNG_STREAM").unwrap();

    upsert_spatial_set(
        &mut project,
        &mut history,
        SpatialSet {
            id: "set_broken".to_string(),
            name: "Broken Ref Set".to_string(),
            description: "Contains one missing and one corrupt ref".to_string(),
            ground_y: 0.0,
            elements: Vec::new(),
            reference_images: vec![
                SpatialSetReferenceImage {
                    id: "missing_ref".to_string(),
                    label: "Missing View".to_string(),
                    path: "assets/sets/set_broken/does_not_exist.png".to_string(),
                    sha256: "0000".to_string(),
                    notes: None,
                },
                SpatialSetReferenceImage {
                    id: "corrupt_ref".to_string(),
                    label: "Corrupt View".to_string(),
                    path: corrupt_rel.to_string(),
                    sha256: "1111".to_string(),
                    notes: None,
                },
            ],
        },
    )
    .expect("upsert broken set");

    let mut blk = ShotBlocking::default_stage(Some("set_broken".to_string()));
    blk.mode = GuidanceMode::None;
    update_shot_blocking(&mut project, &mut history, 0, blk).expect("attach set_broken");
    save_v4_workspace_pair(&ws, &project, &history).expect("save");

    let mut state = WorkbenchState::load_workspace_with_lang(Some(&ws), Some("en"));
    state.use_null_audio_backend();
    state.apply_action(Action::SelectTab(WorkbenchTab::Blocking as usize));

    // Missing image is negative-cached as None so repaints never re-read disk
    assert_eq!(state.blocking_ui.set_ref_thumb_cache.len(), 1);
    assert!(state.blocking_ui.set_ref_thumb_cache.values().all(Option::is_none));
    let _ = render_and_validate_hits(&state, 1280, 720);
    let _ = render_and_validate_hits(&state, 700, 460);

    // Switching to corrupt image also caches None and renders cleanly without panic
    state.apply_action(Action::SelectBlockingSetRef(1));
    assert_eq!(state.blocking_ui.set_ref_thumb_cache.len(), 2);
    assert!(state.blocking_ui.set_ref_thumb_cache.values().all(Option::is_none));
    state.apply_action(Action::OpenBlockingSetRefLightbox(1));
    let _ = render_and_validate_hits(&state, 1280, 720);
    let _ = render_and_validate_hits(&state, 700, 460);
    state.apply_action(Action::CancelActive);
    assert_eq!(state.blocking_ui.set_ref_lightbox, None);

    let _ = fs::remove_dir_all(&ws);
}
