use cosmic_text::{Color, FontSystem, SwashCache};
use vcue_gui_primitives::{
    controls::{wrap_cols, Action, Controls},
    meters::{draw_gpu_slot, draw_mem_meter, GpuSlotSpec, MemLevel, MemMeterSpec},
    pixels::{blend, blit_rgb_scaled, rect},
    prefs::UserPrefs,
    subtitle_paint::compute_cinema_subtitle_box,
    theme::{self, Choice, Mode},
    timeline_paint::{
        draw_splice_anchors, draw_timeline_ruler, draw_vad_waveform, format_frame_tc, SegmentBar,
        SpliceAnchor, SpliceAnchorKind, VadSample,
    },
    wide, ACCENT_BLUE, BACKGROUND, STATUS_LOOK, STATUS_PASS,
};

#[test]
fn theme_light_involution_and_scope_restoration() {
    for c in [BACKGROUND, ACCENT_BLUE, STATUS_PASS, 0x8033_6699, 0xFF12_3456] {
        let light = theme::tone_with(Mode::Light, c);
        assert_eq!(light & 0xFF00_0000, c & 0xFF00_0000, "alpha must be preserved");
        assert_eq!(
            theme::tone_with(Mode::Light, light),
            c,
            "light mode color mapping must be an exact involution"
        );
    }

    assert_eq!(theme::mode(), Mode::Dark);
    {
        let _guard = theme::scoped(Mode::Light);
        assert_eq!(theme::mode(), Mode::Light);
    }
    assert_eq!(theme::mode(), Mode::Dark);
    assert_eq!(Choice::Dark.next().next().next(), Choice::Dark);
    assert_eq!(theme::parse_system("'prefer-dark'", ""), Some(true));
    assert_eq!(theme::parse_system("'prefer-light'", ""), Some(false));
}

#[test]
fn pixels_clip_strictly_and_blend_alpha() {
    let mut buf = vec![BACKGROUND; 32 * 24];
    rect(&mut buf, 32, 24, -10, -5, 20, 12, ACCENT_BLUE);
    assert_eq!(buf[0], ACCENT_BLUE);
    assert_eq!(buf[23 * 32 + 31], BACKGROUND);

    let mut dst = 0xFF00_0000;
    blend(&mut dst, 200, 100, 50, 0);
    assert_eq!(dst, 0xFF00_0000);
    blend(&mut dst, 200, 100, 50, 255);
    assert_eq!(dst, 0xFFC8_6432);
}

#[test]
fn controls_cache_shaping_and_topmost_hit_testing() {
    let mut fs = FontSystem::new();
    let mut swash = SwashCache::new();
    let mut controls = Controls::default();
    let mut buf = vec![BACKGROUND; 320 * 120];

    controls.begin(1.0, 14.0);
    let ink = Color::rgb(240, 240, 240);
    controls.button(
        &mut fs,
        &mut swash,
        &mut buf,
        320,
        120,
        [10.0, 10.0, 120.0, 40.0],
        "Timeline",
        ACCENT_BLUE,
        ink,
        Action::SelectTab(0),
    );
    controls.button(
        &mut fs,
        &mut swash,
        &mut buf,
        320,
        120,
        [80.0, 10.0, 180.0, 40.0],
        "Timeline",
        STATUS_PASS,
        ink,
        Action::SelectTab(1),
    );
    // Repeated identical label text must reuse cached Buffer (1 shape total)
    assert_eq!(controls.shapes, 1);
    // Overlap at x=95 must resolve to topmost button (SelectTab(1))
    assert_eq!(controls.hit_at(95.0, 20.0), Some(Action::SelectTab(1)));
    assert_eq!(controls.hit_at(30.0, 20.0), Some(Action::SelectTab(0)));
    assert_eq!(controls.hit_at(5.0, 5.0), None);

    assert!(wide('한'));
    assert!(!wide('A'));
    assert!(wrap_cols("Audio-First One-Take Frame-Anchored Repair", 16).len() >= 2);
}

#[test]
fn timeline_vad_splice_and_mem_meter_render_cleanly() {
    let mut fs = FontSystem::new();
    let mut swash = SwashCache::new();
    let mut controls = Controls::default();
    let (w, h) = (640, 260);
    let mut buf = vec![BACKGROUND; w * h];
    controls.begin(1.0, 14.0);

    let segments = vec![
        SegmentBar {
            index: 0,
            id: "seg_01".into(),
            label: "SEG-01".into(),
            start_frame: 0,
            frames: 90,
            status_color: STATUS_PASS,
            selected: false,
            has_repair: false,
            must_review: false,
        },
        SegmentBar {
            index: 1,
            id: "seg_02".into(),
            label: "SEG-02".into(),
            start_frame: 90,
            frames: 107,
            status_color: STATUS_LOOK,
            selected: true,
            has_repair: true,
            must_review: true,
        },
    ];
    draw_timeline_ruler(
        &mut controls,
        &mut fs,
        &mut swash,
        &mut buf,
        w,
        h,
        [12.0, 12.0, 628.0, 96.0],
        197,
        24,
        &segments,
    );
    assert!(controls.hit_at(400.0, 60.0) == Some(Action::SelectSegment(1)));
    assert_eq!(format_frame_tc(197, 24), "00:08:05");

    let samples: Vec<VadSample> = (0..120)
        .map(|i| VadSample {
            amplitude: if (30..80).contains(&i) { 0.75 } else { 0.0 },
            speech: (30..75).contains(&i),
            fading: (75..80).contains(&i),
        })
        .collect();
    draw_vad_waveform(&mut buf, w, h, [12.0, 104.0, 628.0, 160.0], &samples);

    let anchors = vec![
        SpliceAnchor {
            frame: 84,
            end_frame: Some(100),
            kind: SpliceAnchorKind::OverlapBand,
            label: "16f Seam".into(),
        },
        SpliceAnchor {
            frame: 84,
            end_frame: None,
            kind: SpliceAnchorKind::PriorClean,
            label: "Prior".into(),
        },
        SpliceAnchor {
            frame: 120,
            end_frame: None,
            kind: SpliceAnchorKind::NextKeyframe,
            label: "NextKF".into(),
        },
        SpliceAnchor {
            frame: 96,
            end_frame: None,
            kind: SpliceAnchorKind::Playhead,
            label: "".into(),
        },
    ];
    draw_splice_anchors(
        &mut controls,
        &mut fs,
        &mut swash,
        &mut buf,
        w,
        h,
        [12.0, 104.0, 628.0, 160.0],
        197,
        &anchors,
    );

    let ok_spec = MemMeterSpec::from_mib(28.5, 80.0, 100.0);
    assert_eq!(ok_spec.level, MemLevel::Ok);
    assert_eq!(MemMeterSpec::from_mib(85.0, 80.0, 100.0).level, MemLevel::Orange);
    assert_eq!(MemMeterSpec::from_mib(102.0, 80.0, 100.0).level, MemLevel::Red);
    draw_mem_meter(
        &mut controls,
        &mut fs,
        &mut swash,
        &mut buf,
        w,
        h,
        [12.0, 170.0, 260.0, 204.0],
        ok_spec,
    );

    let gpu_slot = GpuSlotSpec {
        node_id: "reserved-llm".into(),
        gpu_label: "GPU 7".into(),
        role: "Reserved Local LLM".into(),
        allowed: false,
        locked_reason: Some("Reserved for Local LLM".into()),
        active_jobs: 0,
    };
    draw_gpu_slot(
        &mut controls,
        &mut fs,
        &mut swash,
        &mut buf,
        w,
        h,
        [270.0, 170.0, 628.0, 224.0],
        &gpu_slot,
    );

    let non_bg = buf.iter().filter(|&&px| px != BACKGROUND).count();
    assert!(non_bg > 10_000, "widgets must paint visible pixels");
}

#[test]
fn text_wrapped_wraps_within_max_width_and_clips_cleanly() {
    let mut fs = FontSystem::new();
    let mut swash = SwashCache::new();
    let mut controls = Controls::default();
    let (w, h) = (360, 200);
    let mut buf = vec![BACKGROUND; w * h];
    controls.begin(1.0, 14.0);

    let long_text = "BGM: Covenant Dawn (Daegeum & Low Strings) | Instruments: daegeum, cello, earth_drum | ACE-Step 1.5 Local Commercial";
    let max_w = 180.0;
    let x = 20.0;
    let y = 16.0;
    let max_y = 140.0;

    let (lines, measured_h) = controls.measure_wrapped(&mut fs, long_text, false, 88, max_w);
    assert!(
        lines >= 3,
        "expected long text to wrap into >= 3 lines within {max_w}px, got {lines}"
    );
    assert!(measured_h > 40.0);

    let shapes_after_measure = controls.shapes;
    let rendered_h = controls.text_wrapped(
        &mut fs,
        &mut swash,
        &mut buf,
        w,
        h,
        x,
        y,
        max_w,
        max_y,
        long_text,
        false,
        88,
        Color::rgb(238, 242, 247),
    );
    assert!((rendered_h - measured_h).abs() < 0.01);
    assert_eq!(
        controls.shapes, shapes_after_measure,
        "text_wrapped must reuse cached Buffer after measure_wrapped"
    );

    // Ensure pixels were drawn inside [x, x + max_w) and zero pixels leaked right of x + max_w
    let clip_right = (x + max_w).round() as usize;
    let mut inside_painted = 0usize;
    for row in 0..h {
        for col in 0..w {
            let px = buf[row * w + col];
            if px != BACKGROUND {
                assert!(
                    col < clip_right,
                    "pixel leaked past max_width at col={col} >= {clip_right}"
                );
                assert!(
                    row < max_y as usize,
                    "pixel leaked past max_y at row={row} >= {}",
                    max_y as usize
                );
                inside_painted += 1;
            }
        }
    }
    assert!(inside_painted > 100, "wrapped text must paint visible glyphs");

    // Skipping past max_y returns 0.0
    let skipped = controls.text_wrapped(
        &mut fs,
        &mut swash,
        &mut buf,
        w,
        h,
        x,
        max_y + 4.0,
        max_w,
        max_y,
        long_text,
        false,
        88,
        Color::rgb(238, 242, 247),
    );
    assert_eq!(skipped, 0.0);
}

#[test]
fn timeline_ruler_and_vad_scrub_zones_resolve_exact_frames() {
    let mut fs = FontSystem::new();
    let mut swash = SwashCache::new();
    let mut controls = Controls::default();
    let (w, h) = (640, 200);
    let mut buf = vec![BACKGROUND; w * h];
    controls.begin(1.0, 14.0);

    let segments = vec![SegmentBar {
        index: 0,
        id: "seg_01".into(),
        label: "SEG-01".into(),
        start_frame: 0,
        frames: 200,
        status_color: STATUS_PASS,
        selected: true,
        has_repair: false,
        must_review: false,
    }];
    let ruler = [12.0, 12.0, 628.0, 96.0];
    draw_timeline_ruler(
        &mut controls,
        &mut fs,
        &mut swash,
        &mut buf,
        w,
        h,
        ruler,
        200,
        24,
        &segments,
    );
    let vad = [12.0, 104.0, 628.0, 160.0];
    draw_splice_anchors(
        &mut controls,
        &mut fs,
        &mut swash,
        &mut buf,
        w,
        h,
        vad,
        200,
        &[],
    );

    // Top ruler strip scrubs to frame ~100 at horizontal midpoint
    let mid_x = (16.0 + 624.0) * 0.5;
    assert_eq!(controls.hit_at(mid_x, 20.0), Some(Action::ScrubFrame(100)));
    // Left edge scrubs to frame 0; right edge scrubs to frame 199
    assert_eq!(controls.hit_at(16.0, 130.0), Some(Action::ScrubFrame(0)));
    assert_eq!(controls.hit_at(624.0, 130.0), Some(Action::ScrubFrame(199)));
    // Segment bar click still selects segment
    assert_eq!(controls.hit_at(mid_x, 60.0), Some(Action::SelectSegment(0)));
}

#[test]
fn undo_and_cancel_actions_hit_test_cleanly() {
    let mut fs = FontSystem::new();
    let mut swash = SwashCache::new();
    let mut controls = Controls::default();
    let mut buf = vec![BACKGROUND; 360 * 120];
    let ink = Color::rgb(240, 240, 240);

    controls.begin(1.0, 14.0);
    controls.button(
        &mut fs,
        &mut swash,
        &mut buf,
        360,
        120,
        [10.0, 10.0, 80.0, 40.0],
        "Undo",
        ACCENT_BLUE,
        ink,
        Action::Undo,
    );
    controls.button(
        &mut fs,
        &mut swash,
        &mut buf,
        360,
        120,
        [90.0, 10.0, 180.0, 40.0],
        "Cancel",
        STATUS_LOOK,
        ink,
        Action::CancelRepair(2, 1),
    );
    controls.button(
        &mut fs,
        &mut swash,
        &mut buf,
        360,
        120,
        [190.0, 10.0, 280.0, 40.0],
        "Cancel Job",
        STATUS_LOOK,
        ink,
        Action::CancelJob(0),
    );
    controls.target([290.0, 10.0, 350.0, 40.0], Action::CancelActive);

    assert_eq!(controls.hit_at(40.0, 25.0), Some(Action::Undo));
    assert_eq!(controls.hit_at(130.0, 25.0), Some(Action::CancelRepair(2, 1)));
    assert_eq!(controls.hit_at(230.0, 25.0), Some(Action::CancelJob(0)));
    assert_eq!(controls.hit_at(320.0, 25.0), Some(Action::CancelActive));
}

#[test]
fn blit_rgb_scaled_letterboxes_clips_and_preserves_rgb() {
    let (dst_w, dst_h) = (40, 40);
    let mut buf = vec![BACKGROUND; dst_w * dst_h];

    // 4x2 source (2:1 aspect ratio) blitted into a 20x20 square rect [10, 10, 30, 30]
    // Expected letterboxed inner height = 10px centered vertically at rows 15..25
    let mut src = vec![0u8; 4 * 2 * 3];
    for px in src.chunks_exact_mut(3) {
        px[0] = 0x12;
        px[1] = 0xAB;
        px[2] = 0xCD;
    }
    blit_rgb_scaled(&mut buf, dst_w, dst_h, [10.0, 10.0, 30.0, 30.0], &src, 4, 2);

    // Outside dst_rect remains untouched BACKGROUND
    assert_eq!(buf[0], BACKGROUND);
    assert_eq!(buf[39 * dst_w + 39], BACKGROUND);
    // Center of letterboxed image has exact ARGB 0xFF12ABCD
    assert_eq!(buf[20 * dst_w + 20], 0xFF12_ABCD);
    // Top letterbox bar inside dst_rect (row 11, col 20) is dark matte (not source color, not BACKGROUND)
    assert_ne!(buf[11 * dst_w + 20], 0xFF12_ABCD);
    assert_ne!(buf[11 * dst_w + 20], BACKGROUND);

    // Negative / oversized bounds & undersized buffer must never panic
    blit_rgb_scaled(&mut buf, dst_w, dst_h, [-15.0, -10.0, 60.0, 55.0], &src, 4, 2);
    blit_rgb_scaled(&mut buf, dst_w, dst_h, [0.0, 0.0, 20.0, 20.0], &src[..3], 4, 2);
    blit_rgb_scaled(&mut buf, dst_w, dst_h, [0.0, 0.0, 20.0, 20.0], &[], 0, 0);
}

#[test]
fn v4_workflow_actions_hit_test_cleanly() {
    let mut fs = FontSystem::new();
    let mut swash = SwashCache::new();
    let mut controls = Controls::default();
    let mut buf = vec![BACKGROUND; 480 * 120];
    let ink = Color::rgb(240, 240, 240);

    controls.begin(1.0, 14.0);
    controls.button(
        &mut fs,
        &mut swash,
        &mut buf,
        480,
        120,
        [10.0, 10.0, 110.0, 40.0],
        "진단(D)",
        ACCENT_BLUE,
        ink,
        Action::ToggleDiagnostics,
    );
    controls.button(
        &mut fs,
        &mut swash,
        &mut buf,
        480,
        120,
        [120.0, 10.0, 240.0, 40.0],
        "앞 이음새 루프",
        STATUS_PASS,
        ink,
        Action::LoopSeamBefore,
    );
    controls.button(
        &mut fs,
        &mut swash,
        &mut buf,
        480,
        120,
        [250.0, 10.0, 370.0, 40.0],
        "선택 후보 채택",
        STATUS_LOOK,
        ink,
        Action::AdoptCandidate,
    );
    assert_eq!(controls.hit_at(50.0, 25.0), Some(Action::ToggleDiagnostics));
    assert_eq!(controls.hit_at(160.0, 25.0), Some(Action::LoopSeamBefore));
    assert_eq!(controls.hit_at(300.0, 25.0), Some(Action::AdoptCandidate));

    controls.begin(1.0, 14.0);
    controls.button(
        &mut fs,
        &mut swash,
        &mut buf,
        480,
        120,
        [10.0, 10.0, 110.0, 40.0],
        "하이라이트",
        ACCENT_BLUE,
        ink,
        Action::SetShotTier(0, 2),
    );
    controls.button(
        &mut fs,
        &mut swash,
        &mut buf,
        480,
        120,
        [120.0, 10.0, 240.0, 40.0],
        "전체 초안 생성",
        STATUS_PASS,
        ink,
        Action::RunBatchPhase(0),
    );
    controls.button(
        &mut fs,
        &mut swash,
        &mut buf,
        480,
        120,
        [250.0, 10.0, 380.0, 40.0],
        "수리 후보 생성",
        STATUS_LOOK,
        ink,
        Action::GenerateRepairCandidateMock,
    );
    controls.target([390.0, 10.0, 470.0, 40.0], Action::ToggleAudioOutput);
    assert_eq!(controls.hit_at(50.0, 25.0), Some(Action::SetShotTier(0, 2)));
    assert_eq!(controls.hit_at(170.0, 25.0), Some(Action::RunBatchPhase(0)));
    assert_eq!(
        controls.hit_at(310.0, 25.0),
        Some(Action::GenerateRepairCandidateMock)
    );
    assert_eq!(controls.hit_at(430.0, 25.0), Some(Action::ToggleAudioOutput));
}

#[test]
fn blit_rgb_scaled_exact_1to1_and_smooth_bilinear_interpolation() {
    // 1. Exact 1:1 copy preserves alternating pixels without blur.
    let (w, h) = (8usize, 4usize);
    let mut checker = vec![0u8; w * h * 3];
    for y in 0..h {
        for x in 0..w {
            let v = if (x + y) % 2 == 0 { 240u8 } else { 20u8 };
            let i = (y * w + x) * 3;
            checker[i] = v;
            checker[i + 1] = v;
            checker[i + 2] = v;
        }
    }
    let mut buf1 = vec![0u32; w * h];
    blit_rgb_scaled(&mut buf1, w, h, [0.0, 0.0, w as f32, h as f32], &checker, w as u32, h as u32);
    assert_eq!(buf1[0], 0xFFF0_F0F0);
    assert_eq!(buf1[1], 0xFF14_1414);

    // 2. Upscaling a 2x1 [0, 255] step to 8x4 produces smooth intermediate bilinear values
    //    (unlike nearest-neighbor which would emit only 0 or 255).
    let step_src: [u8; 6] = [0, 0, 0, 255, 255, 255];
    let mut buf2 = vec![0u32; 8 * 4];
    blit_rgb_scaled(&mut buf2, 8, 4, [0.0, 0.0, 8.0, 4.0], &step_src, 2, 1);
    let row0: Vec<u8> = (0..8).map(|x| ((buf2[x] >> 16) & 0xFF) as u8).collect();
    assert!(
        row0.iter().any(|&v| v > 20 && v < 235),
        "expected smooth bilinear intermediate values, got {row0:?}"
    );
    for pair in row0.windows(2) {
        assert!(pair[0] <= pair[1], "bilinear ramp must be monotonic: {row0:?}");
    }
}

#[test]
fn prefs_cinema_subtitle_default_roundtrip_and_backwards_compat() {
    let def = UserPrefs::default();
    assert!(!def.cinema_subtitle, "cinema_subtitle must default to false");

    let mut on = UserPrefs::default();
    on.cinema_subtitle = true;
    let json_on = on.to_json();
    assert!(json_on.contains("\"cinema_subtitle\": true"));
    assert!(UserPrefs::parse_json(&json_on).unwrap().cinema_subtitle);

    let json_off = def.to_json();
    assert!(json_off.contains("\"cinema_subtitle\": false"));
    assert!(!UserPrefs::parse_json(&json_off).unwrap().cinema_subtitle);

    // Omitted field from older prefs.json must default to false.
    let legacy = r#"{ "lang": "ko", "theme": "dark", "recent_projects": [], "recent_plans": [] }"#;
    let parsed_legacy = UserPrefs::parse_json(legacy).unwrap();
    assert!(!parsed_legacy.cinema_subtitle);
}

#[test]
fn compute_cinema_subtitle_box_centers_and_clamps_strictly() {
    let vp = [100.0, 50.0, 740.0, 410.0];
    let vp_cx = (vp[0] + vp[2]) * 0.5;

    for used_w in [20.0, 180.0, 420.0, 900.0] {
        for bottom_inset in [0.0, 10.0, 36.0, 500.0] {
            let b = compute_cinema_subtitle_box(vp, used_w, 26.0, bottom_inset);
            let b_cx = (b[0] + b[2]) * 0.5;
            assert!(
                (b_cx - vp_cx).abs() <= 1.0,
                "box center {b_cx} must match vp center {vp_cx} for used_w={used_w}"
            );
            assert!(b[0] >= vp[0] && b[2] <= vp[2], "box X out of vp bounds: {b:?}");
            assert!(b[1] >= vp[1] && b[3] <= vp[3], "box Y out of vp bounds: {b:?}");
        }
    }

    let b = compute_cinema_subtitle_box(vp, 200.0, 24.0, 12.0);
    assert!((b[3] - (vp[3] - 12.0)).abs() <= 0.5);

    // Tiny viewport stays strictly clamped.
    let tiny = [10.0, 10.0, 50.0, 32.0];
    let tb = compute_cinema_subtitle_box(tiny, 120.0, 40.0, 10.0);
    assert!(tb[0] >= tiny[0] && tb[2] <= tiny[2] && tb[1] >= tiny[1] && tb[3] <= tiny[3]);
}

#[test]
fn slide_toggle_and_draw_cinema_subtitle_render_and_cache() {
    let mut fs = FontSystem::new();
    let mut swash = SwashCache::new();
    let mut controls = Controls::default();
    let (w, h) = (640usize, 360usize);
    let mut buf = vec![BACKGROUND; w * h];
    controls.begin(1.0, 14.0);

    let tw = controls.slide_toggle(
        &mut fs,
        &mut swash,
        &mut buf,
        w,
        h,
        20.0,
        10.0,
        26.0,
        "영화 자막",
        false,
        Action::ToggleCinemaSubtitle,
    );
    assert!(tw > 50.0);
    assert_eq!(controls.hit_at(25.0, 20.0), Some(Action::ToggleCinemaSubtitle));
    assert_eq!(controls.hit_at(20.0 + tw - 5.0, 20.0), Some(Action::ToggleCinemaSubtitle));

    let vp = [0.0, 40.0, 640.0, 360.0];
    let b1 = controls
        .draw_cinema_subtitle(&mut fs, &mut swash, &mut buf, w, h, vp, "빛이 있으라", 132, 12.0, Some(ACCENT_BLUE))
        .expect("cinema box");
    let shapes_after_first = controls.shapes;
    let b2 = controls
        .draw_cinema_subtitle(&mut fs, &mut swash, &mut buf, w, h, vp, "빛이 있으라", 132, 12.0, Some(ACCENT_BLUE))
        .expect("cinema box");
    assert_eq!(b1, b2);
    assert_eq!(controls.shapes, shapes_after_first, "cinema subtitle must reuse wrapped cache");
    assert!((((b1[0] + b1[2]) * 0.5) - 320.0).abs() <= 1.0);
}
